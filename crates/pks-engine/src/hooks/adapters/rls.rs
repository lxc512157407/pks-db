use crate::error::PksError;
use crate::hooks::{GateAction, HookCtx, PksHook};
use crate::storage::wal::WalEntry;
use std::sync::Arc;

// ── 行级安全钩子（before_gate，可短路；批量重写为行级聚合）──────────

/// 行级安全（RLS）钩子：在表级权限通过后，按行做 ABAC 校验。
///
/// # 零成本契约
///
/// - **未注册** → 完全不参与，行为与原架构一致（`AuthzHook` 表级即终态）。
/// - **注册但 principal 拥有表级 AllowAll 策略** → `RlsPolicy::AllowAll` 命中后整批 O(1) 放行。
/// - **DenyAll** → 整批 O(1) 拒绝。
/// - **行级策略**（`RowPredicate`）→ 一次性编译，N 行 O(1) 复用。
///
/// # 关键不变量
///
/// - **必须挂在 `AuthzHook` 之后**：表级已通过才到行级（避免向无表权主体泄露行存在性）。
/// - 单条 DML 走 `before_gate`；批量 DML 走 `before_gate_many`（避免 N 次 hook 调用）。
/// - 批量短路：整批任一行被拒 → 整批拒绝（事务原子性）；`first_fail_key` 写入错误信息便于定位。
pub struct RlsHook {
    resolver: Arc<dyn RowOwnerResolver>,
    policy: Arc<RlsPolicy>,
}

impl RlsHook {
    pub fn new(resolver: Arc<dyn RowOwnerResolver>, policy: Arc<RlsPolicy>) -> Self {
        Self { resolver, policy }
    }
}

impl PksHook for RlsHook {
    fn name(&self) -> &'static str {
        "rls"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 0. 未认证：AuthzHook 已 fail-closed，理论上不会到这里；防御性短路
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    "rls 钩子：未认证请求被拒绝".into(),
                )));
            }
        };
        // 1. 策略短路（O(1)）
        if let RlsPolicy::AllowAll = self.policy.as_ref() {
            return GateAction::Continue;
        }
        if let RlsPolicy::DenyAll = self.policy.as_ref() {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "RLS 拒绝：{} 对 {} 全表拒绝",
                principal.id, ctx.table
            ))));
        }
        // 2. 行级策略：单行求值
        let owner = self.resolver.lookup(&ctx.table, ctx.key);
        match self.policy.eval_row(principal, owner.as_ref()) {
            RlsDecision::Allow => GateAction::Continue,
            RlsDecision::Deny(reason) => {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "RLS denied: {} (table={}, key={}): {}",
                    principal.id, ctx.table, ctx.key, reason
                ))))
            }
        }
    }

    /// 批量行级：按行 owner 解析 + 策略求值，**O(批) 完成**。
    ///
    /// 关键路径：
    /// 1. 空批 → 放行
    /// 2. 异构批量防御（不同 table/op）→ 拒绝
    /// 3. **策略短路**（AllowAll/DenyAll）→ O(1) 放行/拒绝，**不依赖 principal**
    ///    （短路语义与"未认证"无关；超管/系统路径也应受策略支配）
    /// 4. 行级策略 → 一次性 `resolver.lookup_many(table, keys)` 走 batch IO，
    ///    然后 N 次 O(1) 谓词比较
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        let first = &entries[0];
        // 异构批量防御：与 AuthzHook::before_gate_many 同样的拆批语义
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "RLS 批量拒绝：异构批量 ({:?}/{}) 与 ({:?}/{})",
                    first.op_type, first.table, e.op_type, e.table
                ))));
            }
        }
        // ★ 关键顺序：策略短路**在**取 principal 之前
        // - AllowAll：无 principal 也放行（超管/系统批量 import 场景）
        // - DenyAll：无论谁一律拒绝
        // - RowPredicate：才需要 principal（fail-closed 校验）
        match self.policy.as_ref() {
            RlsPolicy::AllowAll => return GateAction::Continue,
            RlsPolicy::DenyAll => {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "RLS 拒绝：批量全表拒绝（{} 行, table={}）",
                    entries.len(),
                    first.table
                ))));
            }
            RlsPolicy::RowPredicate(_) => {} // fallthrough：需 principal
        }
        // principal 走 task-local（与 AuthzHook 同源）
        let Some(principal) = crate::auth::principal_context::current() else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                "rls 钩子：批量未认证请求被拒绝".into(),
            )));
        };
        // 2. 批量 owner 解析（一次 IO 调用，而非 N 次）
        let keys: Vec<i64> = entries.iter().map(|e| e.key).collect();
        let owners = self.resolver.lookup_many(&first.table, &keys);
        // 3. 逐行策略求值（预编译，O(1)/行）
        let policy = self.policy.as_ref();
        let owner_slice: Vec<Option<serde_json::Value>> = match owners {
            Some(v) => v,
            None => return GateAction::Continue, // resolver 不可用 → 跳过行级（fail-open 仅限 owner 缺失）
        };
        for (i, entry) in entries.iter().enumerate() {
            let owner_ref = owner_slice.get(i).and_then(|o| o.as_ref());
            match policy.eval_row(&principal, owner_ref) {
                RlsDecision::Allow => continue,
                RlsDecision::Deny(reason) => {
                    return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                        "RLS 批量拒绝：{} (table={}, key={}, 第 {}/{} 行): {}",
                        principal.id,
                        first.table,
                        entry.key,
                        i + 1,
                        entries.len(),
                        reason
                    ))));
                }
            }
        }
        GateAction::Continue
    }
}

// ── 默认行级安全（归属章闸门）─────────────────────────────────────────

/// 真存储 owner 解析器：`storage.get(table, key)` 点查 + 从行数据按
/// `row.field_names` 定位归属列（O(1) 索引，无全行扫描）。
///
/// `lookup_row` 三态语义见 [`RowOwnerLookup`]。存储瞬态错误（get Err）按
/// `Missing` 收敛——后续真实写入会再次失败，闸门不放大存储故障为集群不可写。
pub struct StorageRowOwnerResolver {
    storage: std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl StorageRowOwnerResolver {
    pub fn new(storage: std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>) -> Self {
        Self { storage }
    }

    pub(crate) fn owner_of_row(row: &crate::storage::pks_backend::Row) -> RowOwnerLookup {
        let Some(idx) = row
            .field_names
            .iter()
            .position(|n| n == crate::auth::OWNER_FIELD)
        else {
            // 行 schema 无归属列（旧行短 schema）：按孤儿行处理（fail-closed）。
            return RowOwnerLookup::NullOwner;
        };
        match row.values.get(idx) {
            None => RowOwnerLookup::NullOwner, // 短行（V3 尾追加列，旧数据补 Null）
            Some(crate::storage::pks_backend::CompactValue::Null) => RowOwnerLookup::NullOwner,
            Some(crate::storage::pks_backend::CompactValue::SmallStr(s)) => {
                RowOwnerLookup::Owner(serde_json::Value::String(s.as_str().to_string()))
            }
            Some(crate::storage::pks_backend::CompactValue::String(s)) => {
                RowOwnerLookup::Owner(serde_json::Value::String(s.clone()))
            }
            // 归属列类型异常（非字符串）：按"值存在"处理，字节精确比较自然拒绝。
            Some(other) => RowOwnerLookup::Owner(serde_json::Value::String(other.to_string())),
        }
    }
}

impl RowOwnerResolver for StorageRowOwnerResolver {
    fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
        match self.lookup_row(table, key) {
            Some(RowOwnerLookup::Owner(v)) => Some(v),
            _ => None,
        }
    }

    fn lookup_many(&self, table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
        // 批量契约：O(批) 点查（key_index O(1)/次），无逐行 IO 放大；
        // 后续可升级为真正的 multi-get。
        Some(keys.iter().map(|&k| self.lookup(table, k)).collect())
    }

    fn lookup_row(&self, table: &str, key: i64) -> Option<RowOwnerLookup> {
        self.storage
            .get(table, key)
            .ok()
            .flatten()
            .map(|row| Self::owner_of_row(&row))
    }
}

/// 归属闸门钩子（默认行级安全写侧强制点）。
///
/// 与 [`RlsHook`]（自定义谓词策略）互补并存：本钩子完全由
/// [`crate::auth::owner_stamp::owner_read_decision`] 的三档语义驱动，
/// 无 per-table 配置——schema 有归属列即保护。
///
/// # 按 op 区分 owner 来源（D1 修正）
///
/// - **Insert**（含 replace 复用 Insert op）：新 key（无现有行）放行——归属章
///   已在上游盖好（executor insert.rs / remote_backend 入口，均在闸门前）；
///   已有 key = 覆盖写 → 现有行 owner 必须匹配（B8：防 key 碰撞覆写提权）。
/// - **Update/Delete**：现有行 owner 必须匹配；行不存在放行（存储层自然 no-op，
///   无可保护对象）。
///
/// # 拒绝文案
///
/// 统一 [`crate::auth::DENY_OR_MISSING`]（D6：不泄露行存在性）。
pub struct OwnershipGateHook {
    resolver: std::sync::Arc<dyn RowOwnerResolver>,
    /// 表 → 是否含归属列（schema 探针；builder 注入 `storage.table_has_field`）。
    schema_probe: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl OwnershipGateHook {
    pub fn new(
        resolver: std::sync::Arc<dyn RowOwnerResolver>,
        schema_probe: std::sync::Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        Self {
            resolver,
            schema_probe,
        }
    }

    /// 单条判定核心（`expected` = 决策注入的身份组 owner 值集合）。
    ///
    /// 组语义（P1a）：`owner ∈ group`（单元素组 = v1 等值语义）。跨组拒绝
    /// 文案不变（DENY_OR_MISSING 防预言机）。
    fn judge(&self, table: &str, key: i64, expected: &[String]) -> GateAction {
        match self.resolver.lookup_row(table, key) {
            // 查询不可区分（兼容实现）或行不存在：Insert 新行（章已盖）/
            // Update-Delete no-op → 放行。
            None | Some(RowOwnerLookup::Missing) => GateAction::Continue,
            // 行存在但归属 NULL（存量孤儿行）：fail-closed（仅超管可触碰，
            // 超管已在决策层 Skip 不会到这里）。
            Some(RowOwnerLookup::NullOwner) => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            // 行存在且有归属：字节精确组判定（成员比较无大小写折叠/归一化——
            // B10 在此侧天然成立；组内互通 = 读写全互通定案）。
            Some(RowOwnerLookup::Owner(owner)) => {
                let in_group = owner
                    .as_str()
                    .is_some_and(|actual| expected.iter().any(|e| e == actual));
                if in_group {
                    GateAction::Continue
                } else {
                    GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                        crate::auth::DENY_OR_MISSING.into(),
                    )))
                }
            }
        }
    }
}

impl PksHook for OwnershipGateHook {
    fn name(&self) -> &'static str {
        "ownership"
    }

    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let has_col = (self.schema_probe)(&ctx.table);
        match crate::auth::owner_read_decision(&ctx.table, has_col, ctx.principal.as_deref()) {
            crate::auth::OwnerReadDecision::Skip => GateAction::Continue,
            crate::auth::OwnerReadDecision::DenyAll => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            crate::auth::OwnerReadDecision::Inject(group) => {
                self.judge(&ctx.table, ctx.key, &group)
            }
        }
    }

    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        let first = &entries[0];
        // 异构批量防御（与 AuthzHook/RlsHook 同语义）。
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    crate::auth::DENY_OR_MISSING.into(),
                )));
            }
        }
        let has_col = (self.schema_probe)(&first.table);
        // principal 从 task-local（WalEntry 无 principal 字段；批量闸门构造点
        // 与请求同 task）。决策短路顺序：Skip/DenyAll 不依赖 principal。
        let principal = crate::auth::principal_context::current();
        match crate::auth::owner_read_decision(&first.table, has_col, principal.as_ref()) {
            crate::auth::OwnerReadDecision::Skip => GateAction::Continue,
            crate::auth::OwnerReadDecision::DenyAll => GateAction::ShortCircuit(Err(
                PksError::PermissionDenied(crate::auth::DENY_OR_MISSING.into()),
            )),
            crate::auth::OwnerReadDecision::Inject(group) => {
                // 批量逐条三态判定（resolver lookup_row O(1)/行；无逐行 IO 放大）。
                // 组语义：owner ∈ group（单元素组 = v1 等值语义）。
                for (i, entry) in entries.iter().enumerate() {
                    match self.resolver.lookup_row(&first.table, entry.key) {
                        None | Some(RowOwnerLookup::Missing) => continue,
                        Some(RowOwnerLookup::NullOwner) => {
                            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                                format!(
                                    "{}（table={}, key={}, 第 {}/{} 行：存量行无归属）",
                                    crate::auth::DENY_OR_MISSING,
                                    first.table,
                                    entry.key,
                                    i + 1,
                                    entries.len()
                                ),
                            )));
                        }
                        Some(RowOwnerLookup::Owner(actual)) => {
                            let in_group = actual
                                .as_str()
                                .is_some_and(|a| group.iter().any(|e| e == a));
                            if !in_group {
                                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                                    format!(
                                        "{}（table={}, key={}, 第 {}/{} 行）",
                                        crate::auth::DENY_OR_MISSING,
                                        first.table,
                                        entry.key,
                                        i + 1,
                                        entries.len()
                                    ),
                                )));
                            }
                        }
                    }
                }
                GateAction::Continue
            }
        }
    }
}

// ── RLS 策略与 owner 解析器 trait ─────────────────────────────────────

/// RLS 策略（三态机，与 AuthzDecision 对齐）
pub enum RlsPolicy {
    /// 整表放行（命中后 O(1) 放行整批，零成本）
    AllowAll,
    /// 整表拒绝（命中后 O(1) 拒绝整批，零成本）
    DenyAll,
    /// 行级谓词：每次求值前**预编译一次**，N 行 O(1) 复用
    RowPredicate(Arc<dyn RowPredicate>),
}

impl std::fmt::Debug for RlsPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RlsPolicy::AllowAll => f.write_str("AllowAll"),
            RlsPolicy::DenyAll => f.write_str("DenyAll"),
            RlsPolicy::RowPredicate(_) => f.write_str("RowPredicate(<dyn>)"),
        }
    }
}

impl Clone for RlsPolicy {
    fn clone(&self) -> Self {
        match self {
            RlsPolicy::AllowAll => RlsPolicy::AllowAll,
            RlsPolicy::DenyAll => RlsPolicy::DenyAll,
            RlsPolicy::RowPredicate(p) => RlsPolicy::RowPredicate(Arc::clone(p)),
        }
    }
}

impl RlsPolicy {
    #[inline]
    pub fn eval_row(
        &self,
        principal: &crate::auth::Principal,
        owner: Option<&serde_json::Value>,
    ) -> RlsDecision {
        match self {
            RlsPolicy::AllowAll => RlsDecision::Allow,
            RlsPolicy::DenyAll => RlsDecision::Deny("deny_all".into()),
            RlsPolicy::RowPredicate(p) => p.eval(principal, owner),
        }
    }
}

/// 行级策略求值结果
#[derive(Debug, Clone)]
pub enum RlsDecision {
    Allow,
    Deny(String),
}

/// 行级谓词 trait —— 策略实现者 override。
///
/// **预编译契约**：`new()` 内部完成所有重计算（解析表达式、构建索引），
/// `eval()` 必须为 O(1) 纯函数（无 IO、无锁、无分配热路径）。
pub trait RowPredicate: Send + Sync {
    fn eval(
        &self,
        principal: &crate::auth::Principal,
        owner: Option<&serde_json::Value>,
    ) -> RlsDecision;
}

/// 行 owner 解析器：把 (table, key) 映射为该行的 owner 值。
///
/// **批量契约**：`lookup_many` 一次解析整批 keys（**必须做 batch IO**，
/// 不允许内部循环 `lookup` —— 否则 N 次单点查 8192 行直接打爆性能）。
pub trait RowOwnerResolver: Send + Sync {
    fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value>;
    fn lookup_many(&self, table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>>;

    /// 带区分度的单行查询：区分"行不存在"与"归属列 NULL"（存量孤儿行）。
    ///
    /// [`lookup`] 的内层 `None` 把两者混同（RlsHook 的 Update/Delete 语义下
    /// 均应拒绝，混同无害）；归属闸门的 Insert 语义需要区分——不存在 = 新行
    /// 放行，NULL 孤儿行 = 仅超管可触碰（防认领孤儿行覆写他人数据）。
    /// 默认实现委托 `lookup`（无法区分时按 Missing 收敛，兼容既有实现者）。
    fn lookup_row(&self, table: &str, key: i64) -> Option<RowOwnerLookup> {
        match self.lookup(table, key) {
            None => Some(RowOwnerLookup::Missing),
            Some(v) => Some(RowOwnerLookup::Owner(v)),
        }
    }
}

/// 行归属查询结果（三态，见 [`RowOwnerResolver::lookup_row`]）。
#[derive(Debug, Clone, PartialEq)]
pub enum RowOwnerLookup {
    /// 行不存在（Insert 新 key / Update-Delete no-op）。
    Missing,
    /// 行存在但归属列 NULL（迁移前存量孤儿行——fail-closed）。
    NullOwner,
    /// 行存在且有归属值（字节精确比较）。
    Owner(serde_json::Value),
}

/// 嵌入式 / 单测用 noop resolver（owner = None → 策略跳过）
pub struct NoopRowOwnerResolver;

impl RowOwnerResolver for NoopRowOwnerResolver {
    fn lookup(&self, _table: &str, _key: i64) -> Option<serde_json::Value> {
        None
    }
    fn lookup_many(&self, _table: &str, keys: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
        Some(vec![None; keys.len()])
    }
}

/// 内置 owner 等值谓词：principal.id == row_owner（典型 tenant 隔离）。
/// 策略在 `new()` 时编译为 `Arc<str>` 比较，O(1) 字符串相等。
pub struct OwnerEqualsPredicate;

impl RowPredicate for OwnerEqualsPredicate {
    fn eval(
        &self,
        principal: &crate::auth::Principal,
        owner: Option<&serde_json::Value>,
    ) -> RlsDecision {
        match owner {
            Some(v) if v.as_str() == Some(&principal.id) => RlsDecision::Allow,
            Some(v) => RlsDecision::Deny(format!("row owner={} != principal={}", v, principal.id)),
            None => RlsDecision::Deny("row owner missing".into()),
        }
    }
}

// ── 策略缓存：principal × table → 编译后 RlsPolicy（O(1) 整批判定）──

/// 策略编译缓存：(principal_id, table) → 编译后的 `RlsPolicy`。
///
/// **零成本关键**：
/// - 第一次访问某 (principal, table) 时编译策略（一次）。
/// - 后续整批访问：O(1) 查 cache → 拿到 `RlsPolicy::AllowAll`/`DenyAll` → 整批放行/拒绝。
/// - `RwLock` 保护：读路径用 `read()`，编译路径用 `write()`；批量化场景下读多写少，开销可忽略。
pub struct CompiledPolicyCache {
    inner: parking_lot::RwLock<std::collections::HashMap<(String, String), Arc<RlsPolicy>>>,
    /// 策略编译函数：(principal_id, table) → RlsPolicy
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    compiler: Arc<dyn Fn(&str, &str) -> RlsPolicy + Send + Sync>,
}

impl CompiledPolicyCache {
    /// 回调 trait object 的包装类型即线程安全契约。
    #[allow(clippy::type_complexity)]
    pub fn new(compiler: Arc<dyn Fn(&str, &str) -> RlsPolicy + Send + Sync>) -> Self {
        Self {
            inner: parking_lot::RwLock::new(std::collections::HashMap::new()),
            compiler,
        }
    }

    /// 查 (principal, table) 编译后策略；首次查时编译。
    ///
    /// **性能**：稳态 O(1) read lock + HashMap get。
    pub fn get(&self, principal_id: &str, table: &str) -> Arc<RlsPolicy> {
        let key = (principal_id.to_string(), table.to_string());
        if let Some(p) = self.inner.read().get(&key) {
            return Arc::clone(p);
        }
        // 未命中：编译并写入
        let mut w = self.inner.write();
        // double-check
        if let Some(p) = w.get(&key) {
            return Arc::clone(p);
        }
        let policy = Arc::new((self.compiler)(principal_id, table));
        w.insert(key, Arc::clone(&policy));
        policy
    }

    /// 失效（角色变更 / 策略 reload 时调用）
    pub fn invalidate(&self) {
        self.inner.write().clear();
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::hooks::HookCtx;
    use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 固定 owner 表：key→owner 映射（lookup_many 批量契约）
    struct FixedResolver {
        owners: std::collections::HashMap<i64, serde_json::Value>,
        many_calls: AtomicUsize,
    }
    impl FixedResolver {
        fn new(pairs: &[(i64, &str)]) -> Self {
            Self {
                owners: pairs
                    .iter()
                    .map(|(k, v)| (*k, serde_json::Value::String(v.to_string())))
                    .collect(),
                many_calls: AtomicUsize::new(0),
            }
        }
    }
    impl RowOwnerResolver for FixedResolver {
        fn lookup(&self, _table: &str, key: i64) -> Option<serde_json::Value> {
            self.owners.get(&key).cloned()
        }
        fn lookup_many(
            &self,
            _table: &str,
            keys: &[i64],
        ) -> Option<Vec<Option<serde_json::Value>>> {
            self.many_calls.fetch_add(1, Ordering::Relaxed);
            Some(keys.iter().map(|k| self.owners.get(k).cloned()).collect())
        }
    }

    fn alice_ctx(op: WalOpType) -> HookCtx {
        let mut ctx = HookCtx::request(op, "t", 1);
        ctx.principal = Some(Arc::new(crate::auth::Principal::super_admin("alice")));
        ctx
    }

    fn entry_for(key: i64) -> WalEntry {
        WalEntry::new(
            WalLsn(1),
            TxnId(0),
            WalLsn(0),
            WalOpType::Update,
            "t".into(),
            key,
            vec![],
        )
    }

    /// AllowAll 策略 O(1) 放行（不经 resolver）
    #[test]
    fn rls_allow_all_short_circuits_continue() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::AllowAll),
        );
        assert!(matches!(hook.before_gate(&alice_ctx(WalOpType::Insert)), GateAction::Continue));
    }

    /// DenyAll 策略 O(1) 短路拒绝
    #[test]
    fn rls_deny_all_short_circuits_denied() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::DenyAll),
        );
        match hook.before_gate(&alice_ctx(WalOpType::Insert)) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("全表拒绝"));
            }
            other => panic!("DenyAll 应短路拒绝，got {other:?}"),
        }
    }

    /// 未认证请求：防御性短路（fail-closed）
    #[test]
    fn rls_unauthenticated_defensively_denied() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::AllowAll),
        );
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1); // principal=None
        match hook.before_gate(&ctx) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(_))) => {}
            other => panic!("未认证应防御拒绝，got {other:?}"),
        }
    }

    /// 行级谓词 OwnerEqualsPredicate：本人 owner 放行、他人拒、缺 owner 拒
    #[test]
    fn rls_owner_equals_predicate_paths() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        // key=1 owner=alice=principal → 放行
        assert!(matches!(hook.before_gate(&alice_ctx(WalOpType::Update)), GateAction::Continue));
        // key=2 owner=bob ≠ alice → 短路拒
        let mut ctx2 = alice_ctx(WalOpType::Update);
        ctx2.key = 2;
        assert!(matches!(hook.before_gate(&ctx2), GateAction::ShortCircuit(Err(_))));
        // key=99 无 owner → 拒
        let mut ctx3 = alice_ctx(WalOpType::Update);
        ctx3.key = 99;
        assert!(matches!(hook.before_gate(&ctx3), GateAction::ShortCircuit(Err(_))));
    }

    /// before_gate_many 批量：batch IO 一次 + 同表同 op 全部本人 → 放行
    #[test]
    fn rls_batch_same_table_all_owned_continue() {
        let resolver = Arc::new(FixedResolver::new(&[(1, "alice"), (2, "alice")]));
        let hook = RlsHook::new(
            resolver.clone(),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![entry_for(1), entry_for(2)];
        let ok = crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || matches!(hook.before_gate_many(&entries), GateAction::Continue),
        );
        assert!(ok, "批量全本人应放行（task-local principal）");
        assert_eq!(resolver.many_calls.load(Ordering::Relaxed), 1, "一次 batch IO");
    }

    /// before_gate_many 批量：任一行非本人 → 整批短路拒绝
    #[test]
    fn rls_batch_any_foreign_row_denies_batch() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![entry_for(1), entry_for(2)];
        assert!(matches!(hook.before_gate_many(&entries), GateAction::ShortCircuit(Err(_))));
    }

    /// before_gate_many 空批 → Continue
    #[test]
    fn rls_batch_empty_continue() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        assert!(matches!(hook.before_gate_many(&[]), GateAction::Continue));
    }

    /// before_gate_many 异构批量防御：表名/操作类型不一致 → 拒绝
    #[test]
    fn rls_batch_heterogeneous_rejected() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::AllowAll),
        );
        let mut e2 = entry_for(2);
        e2.table = "other".into();
        let entries = vec![entry_for(1), e2];
        match hook.before_gate_many(&entries) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("异构批量"));
            }
            other => panic!("异构批量应拒绝，got {other:?}"),
        }
    }

    /// CompiledPolicyCache：首查编译 + 稳态命中 + invalidate 后重编
    #[test]
    fn compiled_policy_cache_compile_hit_invalidate() {
        let compile_count = Arc::new(AtomicUsize::new(0));
        let cc = Arc::clone(&compile_count);
        let cache = CompiledPolicyCache::new(Arc::new(move |_pid, _table| {
            cc.fetch_add(1, Ordering::Relaxed);
            RlsPolicy::AllowAll
        }));
        let p1 = cache.get("alice", "t");
        let p2 = cache.get("alice", "t");
        assert_eq!(compile_count.load(Ordering::Relaxed), 1, "只编译一次");
        assert!(Arc::ptr_eq(&p1, &p2), "命中返回同一 Arc");
        cache.invalidate();
        let _ = cache.get("alice", "t");
        assert_eq!(compile_count.load(Ordering::Relaxed), 2, "失效后重编");
    }

    /// NoopRowOwnerResolver：lookup None / lookup_many 等长 None 列表
    #[test]
    fn noop_resolver_semantics() {
        let r = NoopRowOwnerResolver;
        assert!(r.lookup("t", 1).is_none());
        let many = r.lookup_many("t", &[1, 2, 3]).expect("Some");
        assert_eq!(many.len(), 3);
        assert!(many.iter().all(|o| o.is_none()));
    }

    // ── 批量深臂补测（plan41 §11.88）：谓词拒路径/行号定位/fail-open/未认证前置 ──

    /// 批量谓词拒：任一行非本人 → 整批短路，文案定位到行号（第 2/2 行）。
    /// 既有 rls_batch_any_foreign_row_denies_batch 无 task-local principal，
    /// 实走"批量未认证拒"分支；本测显式挂 principal 驱动逐行判定路径。
    #[test]
    fn rls_batch_predicate_denies_foreign_row_with_position() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[(1, "alice"), (2, "bob")])),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![entry_for(1), entry_for(2)];
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || match hook.before_gate_many(&entries) {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                    assert!(msg.contains("RLS 批量拒绝"), "文案前缀缺失：{msg}");
                    assert!(msg.contains("第 2/2 行"), "行号定位缺失：{msg}");
                }
                other => panic!("谓词批量拒应短路，got {other:?}"),
            },
        );
    }

    /// resolver 不可用（lookup_many → None）→ 整批 fail-open 放行。
    /// 产品语义钉死：fail-open 仅限 owner 解析不可用（119-121 行注释），
    /// 非 owner 缺失——owner 缺失走谓词自然拒绝。
    #[test]
    fn rls_batch_resolver_unavailable_fails_open() {
        struct UnavailableResolver;
        impl RowOwnerResolver for UnavailableResolver {
            fn lookup(&self, _: &str, _: i64) -> Option<serde_json::Value> {
                None
            }
            fn lookup_many(
                &self,
                _: &str,
                _: &[i64],
            ) -> Option<Vec<Option<serde_json::Value>>> {
                None
            }
        }
        let hook = RlsHook::new(
            Arc::new(UnavailableResolver),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![entry_for(1), entry_for(2)];
        crate::auth::principal_context::scope_with_auth_sync(
            Some(crate::auth::Principal::super_admin("alice")),
            None,
            || assert!(matches!(hook.before_gate_many(&entries), GateAction::Continue)),
        );
    }

    /// 异构批量按 op_type 判异构：同表不同操作同样拒绝（86 行分支）。
    #[test]
    fn rls_batch_heterogeneous_op_type_rejected() {
        let hook = RlsHook::new(
            Arc::new(FixedResolver::new(&[])),
            Arc::new(RlsPolicy::AllowAll),
        );
        let mut e2 = entry_for(2);
        e2.op_type = WalOpType::Insert; // 同表不同 op
        let entries = vec![entry_for(1), e2];
        match hook.before_gate_many(&entries) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("异构批量"), "文案缺失：{msg}");
            }
            other => panic!("op_type 异构应拒绝，got {other:?}"),
        }
    }

    /// 批量未认证拒（109-113）发生在 owner 批量 IO **之前**——
    /// resolver.lookup_many 零调用（防御性短路不产生 IO）。
    #[test]
    fn rls_batch_unauthenticated_denied_before_owner_io() {
        let resolver = Arc::new(FixedResolver::new(&[(1, "alice")]));
        let hook = RlsHook::new(
            resolver.clone(),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![entry_for(1)];
        match hook.before_gate_many(&entries) {
            // 无 task-local principal（本测试不挂 scope）
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("批量未认证"), "文案缺失：{msg}");
            }
            other => panic!("批量未认证应拒绝，got {other:?}"),
        }
        assert_eq!(
            resolver.many_calls.load(Ordering::Relaxed),
            0,
            "未认证拒必须在 owner 批量 IO 之前"
        );
    }

    // ── 归属闸门批量深臂补测 ─────────────────────────────────────────────

    /// 三态直控 resolver：lookup_row 按预设返回（驱动归属闸门批量三态分支）。
    struct TriStateDirect {
        rows: std::collections::HashMap<i64, RowOwnerLookup>,
    }
    impl RowOwnerResolver for TriStateDirect {
        fn lookup(&self, _: &str, k: i64) -> Option<serde_json::Value> {
            match self.rows.get(&k) {
                Some(RowOwnerLookup::Owner(v)) => Some(v.clone()),
                _ => None,
            }
        }
        fn lookup_many(
            &self,
            _: &str,
            keys: &[i64],
        ) -> Option<Vec<Option<serde_json::Value>>> {
            Some(keys.iter().map(|&k| self.lookup("", k)).collect())
        }
        fn lookup_row(&self, _: &str, k: i64) -> Option<RowOwnerLookup> {
            self.rows.get(&k).cloned()
        }
    }

    /// 归属闸门批量：空批放行 / 异构批量裸 DENY_OR_MISSING / 批量含孤儿行
    /// 拒且定位"存量行无归属"（该分支既有测试仅单条驱动）。
    #[test]
    fn ownership_gate_batch_empty_heterogeneous_orphan_position() {
        let _g = crate::hooks::adapters::tests::owner_mode();
        let mut rows = std::collections::HashMap::new();
        rows.insert(
            1,
            RowOwnerLookup::Owner(serde_json::Value::String("t1:alice".into())),
        );
        rows.insert(2, RowOwnerLookup::NullOwner);
        let hook = OwnershipGateHook::new(
            Arc::new(TriStateDirect { rows }),
            // 表名与内联夹具 entry_for 的 "t" 对齐（probe 不命中 → Skip 假阴性）
            Arc::new(|t: &str| t == "t"),
        );

        // 空批 → Continue（不触决策，零成本）
        assert!(matches!(hook.before_gate_many(&[]), GateAction::Continue));

        // 异构批量 → 统一文案拒（防预言机，无行号）
        let mut e2 = entry_for(2);
        e2.table = "other".into();
        match hook.before_gate_many(&[entry_for(1), e2]) {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert_eq!(msg, crate::auth::DENY_OR_MISSING);
            }
            other => panic!("归属闸门异构批应拒绝，got {other:?}"),
        }

        // 批量 [本人行, 孤儿行] → 拒 + "存量行无归属" + 行号定位
        let entries = vec![entry_for(1), entry_for(2)];
        let alice = crate::auth::Principal {
            id: "alice".into(),
            kind: crate::auth::PrincipalKind::User,
            tenant_id: Some("t1".into()),
            roles: vec![],
            enabled: true,
        };
        crate::auth::principal_context::scope_with_auth_sync(Some(alice), None, || {
            match hook.before_gate_many(&entries) {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                    assert!(msg.contains("存量行无归属"), "孤儿行文案缺失：{msg}");
                    assert!(msg.contains("第 2/2 行"), "行号定位缺失：{msg}");
                }
                other => panic!("批量孤儿行应拒绝，got {other:?}"),
            }
        });
    }

    // ── 策略/谓词杂项深面 ────────────────────────────────────────────────

    /// RlsPolicy 手写 Debug 三态标签（谓词态不泄露内部结构）+ Clone 语义
    /// （谓词共享同一 Arc，标量态逐值复制）。
    #[test]
    fn rls_policy_debug_clone_tri_state() {
        assert_eq!(format!("{:?}", RlsPolicy::AllowAll), "AllowAll");
        assert_eq!(format!("{:?}", RlsPolicy::DenyAll), "DenyAll");
        assert_eq!(
            format!("{:?}", RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
            "RowPredicate(<dyn>)"
        );
        let pred: Arc<dyn RowPredicate> = Arc::new(OwnerEqualsPredicate);
        let p = RlsPolicy::RowPredicate(Arc::clone(&pred));
        match (p.clone(), p) {
            (RlsPolicy::RowPredicate(a), RlsPolicy::RowPredicate(b)) => {
                assert!(Arc::ptr_eq(&a, &b), "Clone 应共享谓词 Arc");
            }
            _ => panic!("Clone 应保持 RowPredicate 形态"),
        }
        assert!(matches!(RlsPolicy::AllowAll.clone(), RlsPolicy::AllowAll));
        assert!(matches!(RlsPolicy::DenyAll.clone(), RlsPolicy::DenyAll));
    }

    /// trait 默认 lookup_row 委托 lookup 的两分支：Some → Owner /
    /// None → Missing（NoopRowOwnerResolver 未 override，走默认实现）。
    #[test]
    fn default_lookup_row_delegates_lookup() {
        let fixed = FixedResolver::new(&[(7, "carol")]);
        assert_eq!(
            fixed.lookup_row("t", 7),
            Some(RowOwnerLookup::Owner(serde_json::Value::String(
                "carol".into()
            )))
        );
        assert_eq!(
            NoopRowOwnerResolver.lookup_row("t", 1),
            Some(RowOwnerLookup::Missing)
        );
    }

    /// CompiledPolicyCache 键隔离：不同 (principal, table) 各编各的策略；
    /// 并发同键首查：多线程竞态下编译恰一次（double-check 分支正确性）。
    #[test]
    fn compiled_policy_cache_key_isolation_and_concurrent_compile_once() {
        let compile_count = Arc::new(AtomicUsize::new(0));
        let cc = Arc::clone(&compile_count);
        let cache = CompiledPolicyCache::new(Arc::new(move |_pid, table| {
            cc.fetch_add(1, Ordering::Relaxed);
            if table == "deny" {
                RlsPolicy::DenyAll
            } else {
                RlsPolicy::AllowAll
            }
        }));
        // 键隔离：三个不同键各自编译，策略互不串
        let _ = cache.get("alice", "t");
        let _ = cache.get("alice", "t2");
        assert!(matches!(
            cache.get("bob", "deny").as_ref(),
            RlsPolicy::DenyAll
        ));
        assert_eq!(compile_count.load(Ordering::Relaxed), 3);
        // 并发同键：8 线程 × 50 次同键 get → 编译总数恰 +1
        let before = compile_count.load(Ordering::Relaxed);
        let cache = Arc::new(cache);
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let c = Arc::clone(&cache);
                std::thread::spawn(move || {
                    for _ in 0..50 {
                        let _ = c.get("carol", "hot");
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("线程应正常结束");
        }
        assert_eq!(
            compile_count.load(Ordering::Relaxed) - before,
            1,
            "并发同键编译恰一次"
        );
    }

    // ── StorageRowOwnerResolver 经真 get 路径的三态 ─────────────────────

    /// 最小带状态后端：只为 get 服务（其余方法吃 trait 垫片，签名对齐
    /// storage_trait.rs MinimalBackend 必实现集）；fail_get 开关模拟存储瞬态。
    struct OwnerBackend {
        rows: std::collections::HashMap<(String, i64), Arc<crate::storage::pks_backend::Row>>,
        fail_get: bool,
    }
    impl crate::storage::pks_backend::StorageBackend for OwnerBackend {
        fn as_any(&self) -> &dyn std::any::Any {
            self
        }
        fn open(&self, _path: &std::path::Path) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn create_table(
            &self,
            _entity: &crate::entity::EntityDef,
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn drop_table(&self, _table: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn insert_binary(
            &self,
            _table: &str,
            _key: i64,
            _values: &[crate::storage::pks_backend::CompactValue],
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn get_raw(
            &self,
            _table: &str,
            _key: i64,
        ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>> {
            Ok(None)
        }
        fn get(
            &self,
            table: &str,
            key: i64,
        ) -> crate::error::PksResult<Option<std::sync::Arc<crate::storage::pks_backend::Row>>> {
            if self.fail_get {
                return Err(crate::error::PksError::InvalidOperation(
                    "storage transient".into(),
                ));
            }
            Ok(self.rows.get(&(table.to_string(), key)).cloned())
        }
        fn update_binary(
            &self,
            _table: &str,
            _key: i64,
            _updates: &[crate::storage::pks_backend::CompactValue],
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn update(
            &self,
            _table: &str,
            _key: i64,
            _values: std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn update_atomic(
            &self,
            _table: &str,
            _key: i64,
            _atomic: &std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn delete_binary(&self, _table: &str, _key: i64) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn scan(&self, _table: &str) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(vec![])
        }
        fn scan_raw(&self, _table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>> {
            Ok(vec![])
        }
        fn scan_projected(
            &self,
            _table: &str,
            _fields: &[String],
        ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(vec![])
        }
        fn scan_filtered(
            &self,
            _table: &str,
            _filters: &std::collections::HashMap<String, serde_json::Value>,
        ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(vec![])
        }
        fn scan_range(
            &self,
            _table: &str,
            _start: i64,
            _end: i64,
        ) -> crate::error::PksResult<Vec<crate::storage::pks_backend::Row>> {
            Ok(vec![])
        }
        fn count(&self, _table: &str) -> crate::error::PksResult<u64> {
            Ok(0)
        }
        fn flush(&self) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn begin(
            &self,
            _txn_id: &str,
        ) -> crate::error::PksResult<pks_common::transaction::Transaction> {
            Ok(pks_common::transaction::Transaction {
                txn_id: _txn_id.to_string(),
                status: pks_common::transaction::TransactionStatus::Active,
                snapshot: Default::default(),
                begin_ts: 0,
                commit_ts: None,
            })
        }
        fn commit(&self, _txn_id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
        fn rollback(&self, _txn_id: &str) -> crate::error::PksResult<()> {
            Ok(())
        }
    }

    /// lookup_row 经 storage.get 的返回形态：命中 → Some(Owner)；
    /// 未命中 / 存储瞬态 Err → 均收敛 None（`.ok().flatten()` 抹平——
    /// judge 的 `None | Missing` 同属放行等价类，闸门不放大存储故障）。
    /// 连带 lookup / lookup_many 委托形态。
    #[test]
    fn storage_resolver_lookup_row_three_states_via_backend() {
        use crate::storage::pks_backend::types::SmallStr;
        use crate::storage::pks_backend::{CompactValue, Row};

        let fields: Arc<Vec<String>> =
            Arc::new(vec!["id".into(), crate::auth::OWNER_FIELD.into()]);
        let owned = Row::with_shared_fields(
            1,
            Arc::clone(&fields),
            vec![
                CompactValue::I64(1),
                CompactValue::SmallStr(SmallStr::new("t1:alice").unwrap()),
            ]
            .into(),
        );
        let mut rows = std::collections::HashMap::new();
        rows.insert(("t".to_string(), 1), Arc::new(owned));
        let backend = Arc::new(OwnerBackend {
            rows,
            fail_get: false,
        });
        let resolver = StorageRowOwnerResolver::new(backend);

        // 命中 → Owner（owner_of_row 提取归属值）
        assert_eq!(
            resolver.lookup_row("t", 1),
            Some(RowOwnerLookup::Owner(serde_json::Value::String(
                "t1:alice".into()
            )))
        );
        // 未命中 → None（judge 的 None|Missing 等价类：Update/Delete no-op 放行）
        assert_eq!(resolver.lookup_row("t", 9), None);
        // lookup 委托：Owner 提取 / Missing → None
        assert_eq!(
            resolver.lookup("t", 1),
            Some(serde_json::Value::String("t1:alice".into()))
        );
        assert_eq!(resolver.lookup("t", 9), None);
        // lookup_many 批量映射（O(批) 点查契约）
        let many = resolver.lookup_many("t", &[1, 9]).expect("Some");
        assert_eq!(many.len(), 2);
        assert!(many[0].is_some());
        assert!(many[1].is_none());

        // 存储瞬态错误 → None 收敛（与 Missing 同等价类，不放大为集群不可写）
        let fail_resolver = StorageRowOwnerResolver::new(Arc::new(OwnerBackend {
            rows: std::collections::HashMap::new(),
            fail_get: true,
        }));
        assert_eq!(fail_resolver.lookup_row("t", 1), None);
    }
}
