//! 统一 `PksHook` 适配器：把横切能力（权限/新鲜度/审计/复制/热区/访问记录）
//! 直接实现为 `PksHook`，挂到 `HookRegistry` 的挂载点。
//!
//! 旧钩子体系（`HookManager` + `LeaderDmlBeforeHook`/`LeaderDmlAfterHook`/
//! `ApplyBeforeHook`/`ApplyAfterHook` 四 trait + `DmlContext`/`ApplyContext`/
//! `BeforeAction`）已删除。本文件直接持有底层依赖（`Authorizer`/`WriteLogger`），
//! 在挂载点方法里内联等价逻辑，不再委托旧 impl。
//!
//! 保留 `WriteLogger`/`LogContext`（审计 logger 插件 trait，被本文件的审计适配器持有）。
//! `WalReplicationHook`（Raft 复制核心）仍在 `distributed/wal_hook.rs`，被 `RaftFlowHook` 包装。

use super::{GateAction, HookCtx, PksHook};
use crate::auth::leader_dml_hooks::{LogContext, WriteLogger};
use crate::auth::rbac::{AuthorizationContext, Authorizer};
use crate::auth::{map_wal_op_to_sensitivity, session};
use crate::distributed::types::AckLevel;
use crate::distributed::wal_hook::WalReplicationHook;
use crate::error::{PksError, PksResult};
use crate::storage::wal::WalEntry;

use std::collections::HashMap;
use std::sync::Arc;

use crate::auth::ColumnSecurity;

// ── 辅助函数（原 leader_dml_hooks.rs，随旧 impl 一并内联至此）──────────

/// 取当前 Unix 秒（FreshnessHook 专用，避免直接依赖 sm9_auth::now_secs）。
///
/// crypto-gm 关闭时 sm9_auth 模块整体不编译，此处用纯系统时钟兜底。
#[cfg(feature = "crypto-gm")]
fn freshness_now_secs() -> u64 {
    crate::auth::sm9_auth::now_secs()
}
#[cfg(not(feature = "crypto-gm"))]
fn freshness_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// WalOpType → DsqpOperation 映射（授权检查需要 DsqpOperation）。
///
/// CreateTable 映射 ColumnarCreate（DSQP 层的建表写操作）——原先返回 None 会让
/// AuthzHook 对建表 fail-closed 拒绝（未知操作类型），导致 DDL 闸门（P0 修复）
/// 无法对建表做表级授权。
fn map_wal_op_to_dsqp(
    op: &crate::storage::wal::WalOpType,
) -> Option<crate::protocol::DsqpOperation> {
    use crate::protocol::DsqpOperation;
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => Some(DsqpOperation::Insert),
        WalOpType::Update => Some(DsqpOperation::Update),
        WalOpType::Delete => Some(DsqpOperation::Delete),
        WalOpType::DropTable => Some(DsqpOperation::DropTable),
        WalOpType::CreateTable => Some(DsqpOperation::ColumnarCreate),
        _ => None,
    }
}

/// WalOpType → 审计操作字符串映射（只映射用户可见的 DML/DDL）。
fn wal_op_to_audit_str(op: &crate::storage::wal::WalOpType) -> &'static str {
    use crate::storage::wal::WalOpType;
    match op {
        WalOpType::Insert => "insert",
        WalOpType::Update => "update",
        WalOpType::Delete => "delete",
        WalOpType::CreateTable => "create_table",
        WalOpType::DropTable => "drop_table",
        _ => "",
    }
}

// ── 权限前置钩子（before_gate，可短路）──────────────────────────────

/// 权限前置钩子：检查 Principal 对 (op, table) 是否有写权限。
///
/// - Principal = None（未认证）→ ShortCircuit(PermissionDenied)（网络部署 fail-closed）
/// - 权限不足 → ShortCircuit(PermissionDenied)
/// - 通过 → Continue
///
/// **谁会因 Principal=None 被拒**（注释与行为对齐，扫描 #5 修正）：
/// - 嵌入式（无 auth）：不注入本钩子，自然放行。
/// - SM9 用户会话：sm9_auth_middleware scope 注入 Principal，正常过闸门。
/// - **API Key 直连（非 SM9）**：check_auth 只验 Key 不构造 Principal，task-local
///   为 None → 本钩子 fail-closed 拒绝一切写。**这是当前真实行为**——API Key
///   单 Key 模型无法区分用户身份，写操作须走 SM9 或集群内部转发
///   （via_principal 还原，见 http_dsqp::extract_via_principal）。
///   嵌入式宿主如需 API Key 写权限，须自行 principal_context::scope 注入身份。
pub struct AuthzHook {
    authorizer: Arc<dyn Authorizer>,
}

impl AuthzHook {
    pub fn new(authorizer: Arc<dyn Authorizer>) -> Self {
        Self { authorizer }
    }
}

impl PksHook for AuthzHook {
    fn name(&self) -> &'static str {
        "authz"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        let principal = match &ctx.principal {
            Some(p) => p,
            None => {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    "leader_dml 权限钩子：未认证请求被拒绝（fail-closed）".into(),
                )));
            }
        };
        let Some(op) = map_wal_op_to_dsqp(&ctx.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "leader_dml 权限钩子：未知操作类型 {:?}",
                ctx.op_type
            ))));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: ctx.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "权限拒绝：{} 无权对 {} 执行 {:?}",
                principal.id, ctx.table, ctx.op_type
            )))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }

    /// 批量表级：所有 entry 共享 (principal, table) 维度，**只调一次 authorize**。
    /// 真正的零成本：8192 行批量只跑 1 次 RBAC 查表，不是 8192 次。
    ///
    /// principal 来源：与 `HookCtx::request` 一致，从 task-local `current_auth()` 取
    /// （批量路径无 `HookCtx` 透传 principal；统一从同一源取保证不变量一致）。
    fn before_gate_many(&self, entries: &[WalEntry]) -> GateAction {
        if entries.is_empty() {
            return GateAction::Continue;
        }
        // 表级同构校验：批量路径上所有 entry 必属同一 table（insert_many_with_txn 一次性进同一张表）
        let first = &entries[0];
        for e in entries.iter().skip(1) {
            if e.table != first.table || e.op_type != first.op_type {
                return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "批量闸门拒绝：异构批量 ({:?}/{}) 与 ({:?}/{})，请上层拆批",
                    first.op_type, first.table, e.op_type, e.table
                ))));
            }
        }
        // principal 走 task-local（与 HookCtx::request 同源）
        let Some(principal) = crate::auth::principal_context::current() else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                "leader_dml 权限钩子：批量未认证请求被拒绝（fail-closed）".into(),
            )));
        };
        let Some(op) = map_wal_op_to_dsqp(&first.op_type) else {
            return GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "leader_dml 权限钩子：批量未知操作类型 {:?}",
                first.op_type
            ))));
        };
        let authz_ctx = AuthorizationContext {
            operation: op,
            table: first.table.clone(),
            ..Default::default()
        };
        match self.authorizer.authorize(&principal, &authz_ctx) {
            Ok(decision) if decision.is_allow() => GateAction::Continue,
            Ok(_) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                "权限拒绝：{} 无权对 {} 执行批量 {:?}（{} 行）",
                principal.id, first.table, first.op_type, entries.len()
            )))),
            Err(e) => GateAction::ShortCircuit(Err(e)),
        }
    }
}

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
            RlsDecision::Deny(reason) => GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                format!("RLS denied: {} (table={}, key={}): {}", principal.id, ctx.table, ctx.key, reason),
            ))),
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
                    entries.len(), first.table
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
                        principal.id, first.table, entry.key, i + 1, entries.len(), reason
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

    fn owner_of_row(
        row: &crate::storage::pks_backend::Row,
    ) -> RowOwnerLookup {
        let Some(idx) = row.field_names.iter().position(|n| n == crate::auth::OWNER_FIELD) else {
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
        Self { resolver, schema_probe }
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
            Some(RowOwnerLookup::NullOwner) => {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    crate::auth::DENY_OR_MISSING.into(),
                )))
            }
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
        match crate::auth::owner_read_decision(
            &ctx.table,
            has_col,
            ctx.principal.as_deref(),
        ) {
            crate::auth::OwnerReadDecision::Skip => GateAction::Continue,
            crate::auth::OwnerReadDecision::DenyAll => {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    crate::auth::DENY_OR_MISSING.into(),
                )))
            }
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
            crate::auth::OwnerReadDecision::DenyAll => {
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(
                    crate::auth::DENY_OR_MISSING.into(),
                )))
            }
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
                            let in_group = actual.as_str().is_some_and(|a| group.iter().any(|e| e == a));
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
    pub fn eval_row(&self, principal: &crate::auth::Principal, owner: Option<&serde_json::Value>) -> RlsDecision {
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
    fn eval(&self, principal: &crate::auth::Principal, owner: Option<&serde_json::Value>) -> RlsDecision;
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
    fn eval(&self, principal: &crate::auth::Principal, owner: Option<&serde_json::Value>) -> RlsDecision {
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
    inner: std::sync::RwLock<std::collections::HashMap<(String, String), Arc<RlsPolicy>>>,
    /// 策略编译函数：(principal_id, table) → RlsPolicy
    compiler: Arc<dyn Fn(&str, &str) -> RlsPolicy + Send + Sync>,
}

impl CompiledPolicyCache {
    pub fn new(compiler: Arc<dyn Fn(&str, &str) -> RlsPolicy + Send + Sync>) -> Self {
        Self {
            inner: std::sync::RwLock::new(std::collections::HashMap::new()),
            compiler,
        }
    }

    /// 查 (principal, table) 编译后策略；首次查时编译。
    ///
    /// **性能**：稳态 O(1) read lock + HashMap get。
    pub fn get(&self, principal_id: &str, table: &str) -> Arc<RlsPolicy> {
        let key = (principal_id.to_string(), table.to_string());
        if let Some(p) = self.inner.read().unwrap().get(&key) {
            return Arc::clone(p);
        }
        // 未命中：编译并写入
        let mut w = self.inner.write().unwrap();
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
        self.inner.write().unwrap().clear();
    }
}

// ── 会话新鲜度前置钩子（before_gate，须挂在 AuthzHook 后）──────────────

/// 会话新鲜度前置钩子：SM9 会话的"距上次完整验签多久"是否在敏感度窗口内。
///
/// # 行为（非破坏）
///
/// - **无 task-local `AuthSnapshot`**（API Key / 嵌入式无 auth）→ `Continue`。
///   新鲜度是 SM9 会话的专属约束，非 SM9 路径不强制。
/// - **操作不在分级表**（`map_wal_op_to_sensitivity` 返回 `None`）→ `Continue`。
/// - **`Fresh`**（在窗口内）→ `Continue`。
/// - **`Stale`**（超窗口）→ `ShortCircuit(PermissionDenied)`，提示客户端重签。
///
/// # 挂载顺序
///
/// 必须挂在 [`AuthzHook`] **之后**（先验权限，再验新鲜度）——权限拒绝
/// 比新鲜度陈旧更优先短路，避免向未授权主体泄露新鲜度状态。
pub struct FreshnessHook;

impl FreshnessHook {
    pub fn new() -> Self {
        Self
    }
}

impl Default for FreshnessHook {
    fn default() -> Self {
        Self::new()
    }
}

impl PksHook for FreshnessHook {
    fn name(&self) -> &'static str {
        "freshness"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 1. SM9 路径才有新鲜度快照；API Key/嵌入式无 task-local → 放行
        let Some(snapshot) = crate::auth::principal_context::current_auth() else {
            return GateAction::Continue;
        };
        // 2. 操作敏感度分级；非用户写（Checkpoint/事务控制）不约束
        let Some(sensitivity) = map_wal_op_to_sensitivity(&ctx.op_type) else {
            return GateAction::Continue;
        };
        // 3. 纯本地窗口计算（不查 SessionStore，读 task-local 快照）
        let now = freshness_now_secs();
        match snapshot.check(sensitivity, now) {
            session::FreshnessResult::Fresh => GateAction::Continue,
            session::FreshnessResult::Expired => {
                // 理论不可达：会话 TTL 在 issue/get 时已校验；防御性短路
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "会话已过期，请重新 SM9 认证（session={}）",
                    snapshot.session_id
                ))))
            }
            session::FreshnessResult::Stale { since_auth, window } => {
                tracing::info!(
                    principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
                    op = ?ctx.op_type,
                    sensitivity = ?sensitivity,
                    since_auth,
                    window,
                    session = %snapshot.session_id,
                    "新鲜度门：敏感操作距上次验签超窗，要求重签"
                );
                GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
                    "操作 {:?} 需更近的 SM9 验签（距上次 {}s > 窗口 {}s），请重签刷新会话",
                    ctx.op_type, since_auth, window
                ))))
            }
        }
    }
}

// ── 意图防线钩子（before_gate，v1.6 plan37 S5）────────────────────────

/// 意图防线钩子：enforce 档表的写操作必须携带「意图放行戳」（task-local，
/// 由 dispatch 侧意图闸门通过后盖章），缺戳即拦——防 SQL 直写路径绕过
/// DSQP 意图闸门对 enforce 表的治理。
///
/// # 行为
///
/// - **非写操作**（`is_write_wal_op` = false）→ `Continue`（只读零约束）。
/// - **表无策略 / observe 档** → `Continue`（防线只针对 enforce 档）。
/// - **enforce 档 + 持戳**（`intent_gate_passed`）→ `Continue`（主闸门已放行）。
/// - **enforce 档 + 缺戳** → `ShortCircuit(PermissionDenied)`（fail-closed）。
///
/// # 挂载顺序
///
/// 挂在 [`AuthzHook`]/[`FreshnessHook`] 之后：先过权限/新鲜度，再验意图戳。
/// 顺序不敏感（各查各的），但放后面能让权限拒绝优先于意图拒绝暴露。
pub struct IntentDefenseHook {
    /// 策略仓（与 executor 侧 IntentPolicyStore 同源——读 `__pks_intent_policy`）。
    policy_store: pks_executor::intent_gate::IntentPolicyStore,
}

impl IntentDefenseHook {
    pub fn new(storage: Arc<dyn crate::storage::pks_backend::StorageBackend>) -> Self {
        Self {
            policy_store: pks_executor::intent_gate::IntentPolicyStore::new(storage),
        }
    }
}

/// 写操作判定（HookCtx.op_type 维度；与 AuthzHook 的写集对齐）。
fn is_write_wal_op(op: &crate::storage::wal::WalOpType) -> bool {
    use crate::storage::wal::WalOpType;
    matches!(
        op,
        WalOpType::Insert
            | WalOpType::Update
            | WalOpType::Delete
            | WalOpType::CreateTable
            | WalOpType::DropTable
    )
}

impl PksHook for IntentDefenseHook {
    fn name(&self) -> &'static str {
        "intent_defense"
    }
    fn before_gate(&self, ctx: &HookCtx) -> GateAction {
        // 1. 只看写操作
        if !is_write_wal_op(&ctx.op_type) {
            return GateAction::Continue;
        }
        // 2. 查表策略（无策略/observe = 不归本防线管）
        let policy = match self.policy_store.get(&ctx.table) {
            Ok(Some(p)) => p,
            _ => return GateAction::Continue,
        };
        if policy.governance_mode != pks_executor::intent_gate::GovernanceMode::Enforce {
            return GateAction::Continue;
        }
        // 3. enforce 档：验放行戳（主闸门通过后同栈盖章）
        if pks_executor::intent_gate::intent_gate_passed() {
            return GateAction::Continue;
        }
        // 4. 缺戳拦截（fail-closed）——SQL 直写/内部写入绕过 dispatch 闸的场景
        tracing::warn!(
            table = %ctx.table,
            op = ?ctx.op_type,
            principal = ?ctx.principal.as_ref().map(|p| p.id.as_str()),
            "意图防线：enforce 表写入缺意图放行戳（绕过 DSQP 意图闸门），已拦截"
        );
        GateAction::ShortCircuit(Err(PksError::PermissionDenied(format!(
            "intent defense: table '{}' is under enforce-mode intent governance; \
             writes must go through the DSQP intent gate (declare meta.why and \
             confirm), direct writes are denied",
            ctx.table
        ))))
    }
}

// ── 请求层审计后置钩子（after_gate）──────────────────────────────────

/// 请求层审计钩子：在 `after_gate`（闸门已通过、WAL 前）记 DML 操作尝试。
///
/// 映射到 `after_gate`：闸门已通过、WAL 前的"放行了什么"观测点。
/// 当前 `after_gate` 不传最终结果，按"操作已尝试"保守记 success——
/// 真正的最终结果审计在 `after_node`（[`AuditNodeHook`]），那时有 apply 结果。
pub struct AuditLeaderHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditLeaderHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl PksHook for AuditLeaderHook {
    fn name(&self) -> &'static str {
        "audit_leader"
    }
    fn after_gate(&self, ctx: &HookCtx) {
        // 仅 Insert/Update/Delete 走请求层审计（DDL/Follower 回放由状态机层覆盖）
        let op_str = match ctx.op_type {
            crate::storage::wal::WalOpType::Insert => "insert",
            crate::storage::wal::WalOpType::Update => "update",
            crate::storage::wal::WalOpType::Delete => "delete",
            _ => return,
        };
        let log_ctx = LogContext {
            agent_id: ctx
                .principal
                .as_ref()
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "system".into()),
            operation: op_str.into(),
            table: ctx.table.clone(),
            filters: HashMap::new(),
            // after_gate 不传最终结果，保守记 success；最终结果审计在 after_node。
            result: "success".into(),
            rows_affected: 1,
            trace_id: None,
            ip: None,
            // P2 提前落地（身份组追责链）：agent 操作时记"代表哪个用户身份"
            // （on_behalf_of）——行的归属列是创建者（出身），身份组内互通写
            // 不改归属，事后追责靠审计里的 actor（agent_id）+ 本值（所属用户）。
            extend: on_behalf_of_extend(ctx.principal.as_ref()),
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
}

/// 审计 extend 槽的 on_behalf_of 值：principal 是**有身份组映射的 agent** 时
/// 返回 `{"on_behalf_of": "<user_id>"}`，否则 None（普通用户/系统操作无代写语义）。
///
/// 信任根是服务端 `__pks_identity_links` 注册表（超管管理），非客户端声明。
fn on_behalf_of_extend(
    p: Option<&std::sync::Arc<crate::auth::Principal>>,
) -> Option<serde_json::Value> {
    let p = p?;
    let user = crate::auth::identity_group::global_registry().linked_user(&p.id)?;
    if user == p.id {
        return None;
    }
    Some(serde_json::json!({ "on_behalf_of": user }))
}

// ── 状态机层审计后置钩子（after_node）────────────────────────────────

/// 状态机层审计钩子（apply 后）：记录写操作的最终结果。
///
/// 注意去重：同一 lsn 在 Leader 和每个 Follower 各 apply 一次，状态机层
/// 审计钩子需按 lsn 去重（Leader 记一次即可，或幂等写入审计表）。
pub struct AuditNodeHook {
    loggers: Vec<Arc<dyn WriteLogger>>,
}

impl AuditNodeHook {
    pub fn new(loggers: Vec<Arc<dyn WriteLogger>>) -> Self {
        Self { loggers }
    }
}

impl PksHook for AuditNodeHook {
    fn name(&self) -> &'static str {
        "audit_node"
    }
    fn after_node(&self, ctx: &HookCtx, result: &PksResult<()>) {
        let op_str = wal_op_to_audit_str(&ctx.op_type);
        if op_str.is_empty() {
            return;
        }
        let log_ctx = LogContext {
            agent_id: "system".into(),
            operation: op_str.into(),
            table: ctx.table.clone(),
            filters: HashMap::new(),
            result: if result.is_ok() { "success" } else { "error" }.into(),
            rows_affected: 0,
            trace_id: None,
            ip: None,
            extend: None,
        };
        for logger in &self.loggers {
            logger.log_write(&log_ctx);
        }
    }
}

// ── Raft 复制钩子适配器 ───────────────────────────────────────────────

/// `WalReplicationHook` → `PksHook`（override `on_batch` + `is_leader`/`leader_addr`）。
///
/// `on_batch` = Raft flow（攒成批量后发 AppendEntries，可失败）。
/// `is_leader`/`leader_addr` 是 Raft 路由查询，保留为 trait 方法（非事件钩子）。
pub struct RaftFlowHook {
    inner: Arc<dyn WalReplicationHook>,
}

impl RaftFlowHook {
    pub fn new(inner: Arc<dyn WalReplicationHook>) -> Self {
        Self { inner }
    }
}

impl PksHook for RaftFlowHook {
    fn name(&self) -> &'static str {
        "raft_flow"
    }
    fn on_batch(&self, entries: &[WalEntry], ack: AckLevel) -> PksResult<()> {
        self.inner.on_batch_flushed(entries, ack)
    }
    fn is_leader(&self) -> bool {
        self.inner.is_leader()
    }
    fn leader_addr(&self) -> Option<std::net::SocketAddr> {
        self.inner.leader_addr()
    }
}

// ── 热区注册钩子（架构目标：热区注册提到 after_wal）──────────────────

/// 热区注册钩子：在 `after_wal` 把刚写入的 (table, key) 注册进热区。
///
/// 架构目标（architecture.md）：热区注册从 PaxBackend 深处（每个 insert/update/delete
/// 内部）提至 `after_wal` 钩子——写入瞬间（WAL 落盘后）即注册，读路径直接命中热区
/// 不必穿透到 PaxBackend。
///
/// **幂等性**：PaxBackend 深处的 `register` 调用保留（register 只刷新 ref/TTL，
/// 重复调用无害）；本钩子是叠加触发，两条路径都注册保证热区不漏。
pub struct HotRegionHook {
    hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>,
}

impl HotRegionHook {
    pub fn new(hot_region: Arc<crate::storage::pax_backend::hot_region::HotRegionManager>) -> Self {
        Self { hot_region }
    }
}

impl PksHook for HotRegionHook {
    fn name(&self) -> &'static str {
        "hot_region"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        // 仅对用户数据写（Insert/Update/Delete）注册；DDL/Checkpoint/事务控制等跳过。
        use crate::storage::wal::WalOpType;
        match ctx.op_type {
            WalOpType::Insert | WalOpType::Update | WalOpType::Delete => {
                self.hot_region.register(&ctx.table, ctx.key);
            }
            _ => {}
        }
    }
}

// ── 审计取值钩子（架构目标：Old/New Value 在 after_wal 同步取值）────────

/// 审计取值钩子：在 `after_wal` 同步读 Old Value + 组 New Value → 扔异步审计队列。
///
/// 架构目标（architecture.md §"审计日志"）：审计要记 Old/New Value，但"读旧值"
/// 必须在数据被覆盖**之前**完成——`after_wal` 正是这个时机（WAL 刚落盘、数据
/// 还没被 apply 覆盖）。此钩子解决"begin_ts 旧值 ≠ 实际被覆盖值"的并发难题。
///
/// **与现有路径的关系**：executor 的 dispatch_post 已捕获 Old/New Value（经
/// DsqpResponse.old_values/new_values）；本钩子是 `after_wal` 时机的叠加触发，
/// 用于分布式 apply 路径（Follower 回放时 executor dispatch 不走，但 after_wal 钩子走）。
pub struct AuditValueHook {
    audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
    storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl AuditValueHook {
    pub fn new(
        audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
        storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
    ) -> Self {
        Self {
            audit_manager,
            storage,
        }
    }
}

impl PksHook for AuditValueHook {
    fn name(&self) -> &'static str {
        "audit_value"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        use crate::storage::wal::WalOpType;
        // 仅 Insert/Update/Delete 有数据变更；DDL/事务控制跳过。
        let op = match ctx.op_type {
            WalOpType::Insert => "insert",
            WalOpType::Update => "update",
            WalOpType::Delete => "delete",
            _ => return,
        };
        // D9：Old/New Value 捕获抽成公共 helper（CdcHook 共享，避免重复造轮子）。
        let (old_value, new_value) = capture_old_new(ctx, &self.storage);
        // 扔异步审计队列（audit_manager 内部 channel → writer 线程 → __audit_log 表 + SM3 链）。
        let principal_id = ctx
            .principal
            .as_ref()
            .map(|p| p.id.as_str())
            .unwrap_or("system");
        let mut filters = std::collections::HashMap::new();
        filters.insert("key".to_string(), serde_json::json!(ctx.key));
        // P2 提前落地（身份组追责链）：agent 操作时 extend 记 on_behalf_of
        // （所属用户身份）——与 AuditLeaderHook 同语义，表内审计同样可追责。
        let extend = on_behalf_of_extend(ctx.principal.as_ref());
        let input = crate::protocol::audit_log::AuditInput {
            operation: op,
            table: &ctx.table,
            filters: &filters,
            result: "success",
            rows_affected: 1,
            trace_id: None,
            ip: None,
            extend: extend.as_ref(),
            old_value: old_value.as_ref(),
            new_value: new_value.as_ref(),
        };
        // 🟡-1 修复：审计落盘失败不阻塞主路径，但需可观测，避免合规证据悄悄丢失。
        if let Err(e) = self.audit_manager.audit(principal_id, input) {
            tracing::error!(
                error = %e,
                "AuditValueHook 审计写入失败（after_wal，合规证据丢失）"
            );
        }
    }
}

/// D9：Old/New Value 公共捕获函数——审计钩子与 CDC 钩子共享，避免重复造轮子。
///
/// 在 `after_wal` 时机调用（WAL 已落盘、数据尚未被 apply 覆盖）：
/// - **Old Value**：从存储同步读（此刻旧值还在，时机天然正确）。读失败记 None（fail-open）。
/// - **New Value**：从 `ctx.values`（leader_dml 已传入）。Delete 无新值。
///
/// 返回 `(Option<old>, Option<new>)`，调用方按需使用。
pub(crate) fn capture_old_new(
    ctx: &HookCtx,
    storage: &Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> (Option<serde_json::Value>, Option<serde_json::Value>) {
    use crate::storage::wal::WalOpType;
    // Old Value：此刻数据还没被 apply 覆盖，get 拿到的是即将被覆盖的旧值。
    let old_value = match storage.get(&ctx.table, ctx.key) {
        Ok(Some(row)) => Some(row_to_json_value(&row)),
        _ => None,
    };
    // New Value：Insert/Update 有新值（从 ctx.values）；Delete 无新值。
    let new_value = if ctx.op_type == WalOpType::Delete {
        None
    } else {
        ctx.values.as_ref().map(|v| values_to_json_value(v))
    };
    (old_value, new_value)
}

/// Row → serde_json::Value（Object，字段名→值）。
fn row_to_json_value(row: &crate::storage::pks_backend::Row) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, name) in row.field_names.iter().enumerate() {
        if let Some(val) = row.values.get(i) {
            map.insert(name.clone(), val.to_json_value());
        }
    }
    serde_json::Value::Object(map)
}

/// &[CompactValue] → serde_json::Value（按 entity_graph 字段名映射；无 schema 时用 index_0, index_1...）。
fn values_to_json_value(
    values: &[crate::storage::pks_backend::types::CompactValue],
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    for (i, val) in values.iter().enumerate() {
        map.insert(format!("col_{}", i), val.to_json_value());
    }
    serde_json::Value::Object(map)
}

// ── 访问记录钩子（②认证之前，凡到即记）──────────────────────────────

/// 访问记录钩子：在 `on_access` 把到达请求记进审计表（合规追溯）。
///
/// 架构目标（architecture.md §"三日志线"）：访问记录挂在认证**之前**——凡到达的请求
/// 都记，包括认证失败、权限被拒的；与 WAL（只记被接受的写）和审计日志（记值变更）
/// 是三条不同的线。本钩子记"谁/何时/调了什么/结果如何"，运维排查 + 合规追溯用。
///
/// **关键**：访问记录本质是"有人来访问了，还没验证"——`on_access` 在认证前触发，
/// 调用方在各阶段（attempt→auth_failed/rate_limited/success）重复触发本钩子。
pub struct AccessLogHook {
    audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>,
}

impl AccessLogHook {
    pub fn new(audit_manager: Arc<crate::protocol::audit_log::AuditLogManager>) -> Self {
        Self { audit_manager }
    }
}

impl PksHook for AccessLogHook {
    fn name(&self) -> &'static str {
        "access_log"
    }
    fn on_access(&self, ctx: &super::AccessCtx, result: super::AccessResult) {
        // 主体优先用已验证的 principal_id（success 时有），否则用未验签的 agent_id（追溯用）。
        let who = ctx.principal_id.as_deref().unwrap_or(&ctx.agent_id);
        let _ = self.audit_manager.record_access(
            &ctx.method,
            &ctx.path,
            who,
            result.as_str(),
            None,
            ctx.ip.as_deref(),
        );
    }
}

// ── 告警 webhook 钩子（on_access，plan31 3.2）───────────────────────────

/// 告警 webhook 配置。
///
/// - `url`：HTTP POST 目标（HTTPS 需 `remote-embed` feature，与 actuate webhook 同策略）。
/// - `threshold`：窗口内失败事件数达到即触发（≥1）。
/// - `window_secs`：滑动计数窗口。
/// - `cooldown_secs`：两次告警间最小间隔（防风暴；窗口内继续计数但不重发）。
#[derive(Debug, Clone)]
pub struct AlertWebhookConfig {
    pub url: String,
    pub threshold: u32,
    pub window_secs: u64,
    pub cooldown_secs: u64,
}

impl Default for AlertWebhookConfig {
    fn default() -> Self {
        Self {
            url: String::new(),
            threshold: 10,
            window_secs: 60,
            cooldown_secs: 300,
        }
    }
}

/// 告警事件（计数维度：auth_failed / rate_limited / denied 合并为 failure 一类；
/// success 不告警——访问记录语义是"凡到即记"，成功流量不是告警对象）。
#[derive(Debug, Clone, serde::Serialize)]
struct AlertEvent {
    /// 告警类型（固定 "access_failure"）
    alert_type: &'static str,
    /// 触发时刻（Unix 毫秒）
    triggered_at_ms: u64,
    /// 窗口内累计失败数
    failure_count: u32,
    /// 窗口长度（秒）
    window_secs: u64,
    /// 最近一次失败的请求路径（样本，帮助定位）
    last_path: String,
    /// 最近一次失败的主体标识（未验签，追溯口径与访问记录一致）
    last_agent: String,
}

/// 告警 webhook 钩子（plan31 3.2）：认证失败/限流/权限拒绝的窗口计数告警。
///
/// **插件范式**：只 override `on_access`（②认证前挂载点，凡到即记——三类失败
/// 事件在这里天然可观测），主路径零改动。不短路、不落库、不阻塞请求：
/// 计数是原子操作（纳秒级），HTTP 投递在独立后台线程（channel 队列满即丢——
/// 告警可丢不可阻塞业务）。
///
/// **防风暴**：cooldown_secs 内多次达到阈值只发一条（携带最新计数）。
/// **SSRF**：URL 复用 `net_guard::resolve_and_validate`（DNS 解析复检 + IP pinning），
/// 与 actuate webhook 同一防护面。
pub struct AlertWebhookHook {
    cfg: AlertWebhookConfig,
    /// 窗口内失败时间戳（Unix 毫秒）——滑动窗口实现：push 时弹出过期项。
    failures: std::sync::Mutex<Vec<u64>>,
    last_path: std::sync::Mutex<String>,
    last_agent: std::sync::Mutex<String>,
    last_alert_ms: std::sync::atomic::AtomicU64,
    /// 后台投递队列（容量 8——积压即丢，告警不追赶）。
    tx: std::sync::mpsc::SyncSender<AlertEvent>,
}

impl AlertWebhookHook {
    /// 创建并启动后台投递线程。URL 为空 = 安装但不触发（禁用态，便于热配）。
    pub fn new(cfg: AlertWebhookConfig) -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel(8);
        let url = cfg.url.clone();
        std::thread::Builder::new()
            .name("alert-webhook".into())
            .spawn(move || {
                for event in rx {
                    // 投递失败只记日志：告警系统自身故障不应反噬业务进程。
                    if let Err(e) = deliver_webhook(&url, &event) {
                        tracing::warn!(error = %e, "alert webhook delivery failed");
                    }
                }
            })
            .expect("alert webhook thread spawn");
        Self {
            cfg,
            failures: std::sync::Mutex::new(Vec::new()),
            last_path: std::sync::Mutex::new(String::new()),
            last_agent: std::sync::Mutex::new(String::new()),
            last_alert_ms: std::sync::atomic::AtomicU64::new(0),
            tx,
        }
    }

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    /// 记一次失败并判定是否触发告警（返回触发的累计数；0 = 未触发）。
    fn record_failure(&self, now_ms: u64) -> u32 {
        let window_ms = self.cfg.window_secs.saturating_mul(1000);
        let mut failures = self.failures.lock().unwrap();
        failures.push(now_ms);
        failures.retain(|t| now_ms.saturating_sub(*t) < window_ms);
        if failures.len() < self.cfg.threshold as usize {
            return 0;
        }
        // cooldown 判定在达到阈值之后：窗口内持续失败也不重发。
        let last = self.last_alert_ms.load(std::sync::atomic::Ordering::Relaxed);
        if now_ms.saturating_sub(last) < self.cfg.cooldown_secs.saturating_mul(1000) {
            return 0;
        }
        self.last_alert_ms
            .store(now_ms, std::sync::atomic::Ordering::Relaxed);
        failures.len() as u32
    }
}

/// HTTP POST 投递（阻塞，后台线程上下文）。HTTPS 需 remote-embed feature
/// （与 actuate webhook 同策略：默认构建只支持 http:// 目标）。
fn deliver_webhook(url: &str, event: &AlertEvent) -> PksResult<()> {
    use std::io::{Read, Write};
    if url.is_empty() {
        return Ok(()); // 禁用态：队列里的残留事件直接吞掉
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(PksError::ValidationError(format!(
            "invalid alert webhook URL: {}",
            url
        )));
    }
    #[cfg(not(feature = "remote-embed"))]
    if url.starts_with("https://") {
        return Err(PksError::Internal(
            "HTTPS alert webhook requires the remote-embed feature (reqwest)".into(),
        ));
    }
    #[cfg(feature = "remote-embed")]
    if url.starts_with("https://") {
        // 与 actuate webhook 同款：禁跟随重定向（堵 redirect SSRF）。
        let client = reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| PksError::Internal(format!("alert webhook client: {}", e)))?;
        client
            .post(url)
            .json(event)
            .send()
            .map_err(|e| PksError::Internal(format!("alert webhook send: {}", e)))?;
        return Ok(());
    }
    // HTTP 分支：std TcpStream 直发（actuate webhook 同款手工请求，零依赖）。
    let safe_addrs = crate::net_guard::resolve_and_validate(url)?;
    let parsed = url
        .strip_prefix("http://")
        .and_then(|rest| {
            let (hostport, path) = rest.split_once('/')?;
            let (host, port) = match hostport.split_once(':') {
                Some((h, p)) => (h.to_string(), p.parse::<u16>().ok()?),
                None => (hostport.to_string(), 80),
            };
            Some((host, port, format!("/{}", path)))
        })
        .ok_or_else(|| PksError::ValidationError(format!("failed to parse URL: {}", url)))?;
    let (host, port, path) = parsed;
    let body = serde_json::to_string(event)
        .map_err(|e| PksError::JsonError(format!("alert payload serialization: {}", e)))?;
    let connect_target = safe_addrs
        .first()
        .map(|a| std::net::SocketAddr::new(a.ip(), port))
        .unwrap_or_else(|| {
            std::net::SocketAddr::new(
                host.parse()
                    .unwrap_or_else(|_| std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)),
                port,
            )
        });
    let mut stream = std::net::TcpStream::connect_timeout(
        &connect_target,
        std::time::Duration::from_secs(5),
    )
    .map_err(|e| PksError::Internal(format!("alert webhook connect: {}", e)))?;
    stream
        .set_write_timeout(Some(std::time::Duration::from_secs(10)))
        .map_err(|e| PksError::Internal(format!("alert webhook timeout set: {}", e)))?;
    let req = format!(
        "POST {} HTTP/1.1\r\nHost: {}:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nUser-Agent: pks-db/alert\r\n\r\n{}",
        path, host, port, body.len(), body
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| PksError::Internal(format!("alert webhook write: {}", e)))?;
    let mut sink = String::new();
    let _ = stream.read_to_string(&mut sink); // 响应内容不关心，只要 drain 掉
    Ok(())
}

impl PksHook for AlertWebhookHook {
    fn name(&self) -> &'static str {
        "alert_webhook"
    }
    fn on_access(
        &self,
        ctx: &super::AccessCtx,
        result: super::AccessResult,
    ) {
        if self.cfg.url.is_empty() {
            return; // 禁用态短路
        }
        let is_failure = matches!(
            result,
            super::AccessResult::AuthFailed
                | super::AccessResult::RateLimited
                | super::AccessResult::Denied
        );
        if !is_failure {
            return;
        }
        *self.last_path.lock().unwrap() = ctx.path.clone();
        *self.last_agent.lock().unwrap() = ctx
            .principal_id
            .clone()
            .unwrap_or_else(|| ctx.agent_id.clone());
        let now = Self::now_ms();
        let count = self.record_failure(now);
        if count == 0 {
            return;
        }
        let event = AlertEvent {
            alert_type: "access_failure",
            triggered_at_ms: now,
            failure_count: count,
            window_secs: self.cfg.window_secs,
            last_path: self.last_path.lock().unwrap().clone(),
            last_agent: self.last_agent.lock().unwrap().clone(),
        };
        // 队列满即丢（try_send）：告警积压说明接收端故障，追赶无意义。
        let _ = self.tx.try_send(event);
    }
}

// ── CDC 钩子（after_wal，D9 跨节点变更事件流）──────────────────────────

/// CDC 钩子：在 `after_wal` 把数据变更（含真实 New Value 载荷）投递到 CDC 管理器。
///
/// **为何用钩子而非独立的 WAL 转换路径**：原 CDC 管道（`runtime.rs` cdc_cb）从
/// `WalEntry` 转换事件，但 WAL 不存完整行——`CdcEvent.after` 恒空。`after_wal` 钩子
/// 挂载点在数据被 apply 覆盖前，通过 `ctx.values` 拿到真实新值。这与
/// `AuditValueHook` 是同一时机、同一捕获逻辑——故共享 `capture_old_new` helper。
///
/// **统一入库**：CDC 变更走与审计相同的 PksHook 管道，不另起旁路，符合插件优先范式。
/// 管理器经 builder 注入；未注入时本钩子 no-op（cdc_enabled=false 场景）。
pub struct CdcHook {
    cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
    /// Old Value 捕获用的存储后端（与 AuditValueHook 同源）。
    storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
}

impl CdcHook {
    pub fn new(
        cdc_manager: Arc<crate::distributed::cdc::DistributedCdcManager>,
        storage: Arc<dyn crate::storage::pks_backend::StorageBackend>,
    ) -> Self {
        Self {
            cdc_manager,
            storage,
        }
    }
}

impl PksHook for CdcHook {
    fn name(&self) -> &'static str {
        "cdc"
    }
    fn after_wal(&self, ctx: &HookCtx) {
        use crate::protocol::event::{ChangeEvent, ChangeEventType};
        use crate::storage::wal::WalOpType;
        // 仅 Insert/Update/Delete 产生变更事件；DDL/事务控制跳过。
        let change_type = match ctx.op_type {
            WalOpType::Insert => ChangeEventType::Insert,
            WalOpType::Update => ChangeEventType::Update,
            WalOpType::Delete => ChangeEventType::Delete,
            _ => return,
        };
        // D9：复用公共捕获——拿真实 New Value 作 after 载荷（WAL 路径拿不到的）。
        // Delete 的 after 用 Old Value（被删行），便于消费者知道删了什么。
        let (old_value, new_value) = capture_old_new(ctx, &self.storage);
        let data: std::collections::HashMap<String, serde_json::Value> = new_value
            .or(old_value)
            .map(|v| match v {
                serde_json::Value::Object(map) => map.into_iter().collect(),
                other => {
                    let mut m = std::collections::HashMap::new();
                    m.insert("value".to_string(), other);
                    m
                }
            })
            .unwrap_or_default();
        let event = ChangeEvent {
            event_type: change_type,
            table: ctx.table.clone(),
            id: ctx.key,
            data,
            timestamp: ctx.lsn.unwrap_or_else(|| {
                use std::time::{SystemTime, UNIX_EPOCH};
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0)
            }),
        };
        // 投递到本地 observer（供本节点 CdcStream 消费者拉取）。
        self.cdc_manager.dispatch_local(event);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Principal;
    use crate::hooks::HookRegistry;
    use crate::storage::wal::WalOpType;

    #[test]
    fn authz_hook_allows_super_admin_through_deny_all() {
        // DenyAllAuthorizer 是 fail-closed 占位：非超管一律拒绝，但超管总可通过
        //（防止锁死后无人能操作）。无认证场景由下一条测试覆盖。
        let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
        let mut ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        ctx.principal = Some(Arc::new(Principal::super_admin("admin")));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
    }

    #[test]
    fn authz_hook_denies_when_no_principal() {
        // 无 principal（None）→ fail-closed 短路
        let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        assert!(matches!(
            hook.before_gate(&ctx),
            GateAction::ShortCircuit(_)
        ));
    }

    #[test]
    fn freshness_hook_passes_without_snapshot() {
        let hook = FreshnessHook::new();
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        let action = hook.before_gate(&ctx);
        assert!(matches!(action, GateAction::Continue));
    }

    /// D-session-gate: FreshnessHook 放行窗口内的 Write，拦截超窗 Stale Write，
    /// 且不影响 Read（Read 窗口=None 永远 Fresh）。
    ///
    /// AuthSnapshot 经 `scope_with_auth` 注入 task-local，FreshnessHook.before_gate
    /// 通过 `current_auth()` 同步读取。
    #[tokio::test]
    async fn freshness_hook_blocks_stale_write() {
        use crate::auth::session::{OpSensitivity, SessionPolicy};
        use crate::auth::{AuthSnapshot, scope_with_auth};

        let hook = FreshnessHook::new();

        // ─── 场景 1：Write 在 30min 窗口内 → Fresh → 放行 ───
        let now = freshness_now_secs();
        let fresh_snapshot = AuthSnapshot {
            session_id: "sess-fresh".into(),
            last_auth: now,                   // 刚验签
            policy: SessionPolicy::default(), // Write 窗口 = 30min
        };
        let ctx_write = HookCtx::request(WalOpType::Insert, "t", 1);
        let action = scope_with_auth(None, Some(fresh_snapshot), async {
            hook.before_gate(&ctx_write)
        })
        .await;
        assert!(
            matches!(action, GateAction::Continue),
            "窗口内的 Write 应放行"
        );

        // ─── 场景 2：Write 超过 30min 窗口 → Stale → 短路 ───
        let stale_snapshot = AuthSnapshot {
            session_id: "sess-stale".into(),
            last_auth: now.saturating_sub(31 * 60), // 31 分钟前验签
            policy: SessionPolicy::default(),
        };
        let ctx_write2 = HookCtx::request(WalOpType::Update, "t", 2);
        let action = scope_with_auth(None, Some(stale_snapshot), async {
            hook.before_gate(&ctx_write2)
        })
        .await;
        match action {
            GateAction::ShortCircuit(Err(crate::error::PksError::PermissionDenied(msg))) => {
                assert!(
                    msg.contains("重签") || msg.contains("新鲜"),
                    "拒绝信息应提示重签/新鲜度，实际: {}",
                    msg
                );
            }
            other => panic!(
                "超窗 Write 应 ShortCircuit(PermissionDenied)，实际: {:?}",
                other
            ),
        }

        // ─── 场景 3：Read 不受新鲜度约束（read_window_secs=None → 永远 Fresh） ───
        //    用超窗的同一 snapshot，但通过 map_wal_op_to_sensitivity：
        //    WalOpType 中没有 Read（Read 走查询路径不经 leader_dml），此处验证
        //    非用户写操作（如 Checkpoint → sensitivity=None → 放行）不受影响。
        let stale_snapshot2 = AuthSnapshot {
            session_id: "sess-stale2".into(),
            last_auth: now.saturating_sub(31 * 60),
            policy: SessionPolicy::default(),
        };
        let ctx_checkpoint = HookCtx::request(WalOpType::Checkpoint, "t", 3);
        let action = scope_with_auth(None, Some(stale_snapshot2), async {
            hook.before_gate(&ctx_checkpoint)
        })
        .await;
        assert!(
            matches!(action, GateAction::Continue),
            "非用户写（Checkpoint）不受新鲜度约束，应放行"
        );

        // 编译期确认 OpSensitivity 可用（防止 dead import warning）
        let _ = OpSensitivity::Write;
    }

    #[test]
    fn raft_flow_hook_delegates_on_batch_and_routing() {
        use crate::distributed::wal_hook::NoopReplicationHook;
        let hook = RaftFlowHook::new(Arc::new(NoopReplicationHook));
        // Noop：on_batch Ok，is_leader 默认 true（适配器默认），leader_addr None
        assert!(hook.on_batch(&[], AckLevel::LeaderOnly).is_ok());
        assert!(hook.is_leader());
        assert!(hook.leader_addr().is_none());
    }

    #[test]
    fn registry_runs_adapted_hooks() {
        // 端到端：把适配器注册进 registry，跑一遍 run_before_gate。
        let reg = HookRegistry::new().with(Arc::new(FreshnessHook::new()));
        let ctx = HookCtx::request(WalOpType::Insert, "t", 1);
        assert!(reg.run_before_gate(&ctx).is_none()); // 放行
    }

    /// D9：CdcHook 接线验证——cdc_manager.set_local_observer + dispatch_local
    /// 使 create_stream 读到非空流（修复原"observer 从未注入→空流"的死代码）。
    #[test]
    fn cdc_manager_dispatch_local_feeds_stream() {
        use crate::distributed::cdc::DistributedCdcManager;
        use crate::distributed::types::NodeId;
        use crate::protocol::event::{ChangeEvent, ChangeEventType};
        use crate::storage::observer::ObserverSystem;

        let mgr = Arc::new(DistributedCdcManager::new(NodeId::new(1)));
        let obs = Arc::new(ObserverSystem::new());
        mgr.set_local_observer(Arc::clone(&obs));

        // dispatch_local 把事件写入 observer event_buffer
        mgr.dispatch_local(ChangeEvent {
            event_type: ChangeEventType::Insert,
            table: "users".into(),
            id: 42,
            data: std::collections::HashMap::new(),
            timestamp: 100,
        });

        // create_stream 应读到刚投递的事件（slot 注入生效，不再回退空流）
        let stream = mgr.create_stream("test-consumer");
        let _ = stream; // 验证 create_stream 不 panic
        // 事件已被 dispatch 到 local_observer（pull_events 按 timestamp > since 过滤）
        let buffered = obs.pull_events("users", 0, 10);
        assert_eq!(buffered.len(), 1, "应投递 1 条变更事件");
        assert_eq!(buffered[0].id, 42);
    }

    // ── RLS 单元测试 ──────────────────────────────────────────────────
    // 覆盖：单条放行/拒绝、批量整批短路、AllowAll/DenyAll 性能契约、异构批量拒绝

    /// 构造一个 WalEntry（测试用）
    fn make_entry(table: &str, key: i64) -> WalEntry {
        use crate::storage::wal::{TxnId, WalLsn};
        WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            table.to_string(),
            key,
            vec![],
        )
    }

    /// 内存版 row owner resolver（测试用：table → key → owner 字符串）
    #[derive(Default)]
    struct InMemoryResolver {
        map: std::sync::Mutex<std::collections::HashMap<(String, i64), serde_json::Value>>,
    }
    impl InMemoryResolver {
        fn insert(&self, table: &str, key: i64, owner: &str) {
            self.map
                .lock()
                .unwrap()
                .insert((table.to_string(), key), serde_json::Value::String(owner.to_string()));
        }
    }
    impl super::RowOwnerResolver for InMemoryResolver {
        fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
            self.map.lock().unwrap().get(&(table.to_string(), key)).cloned()
        }
        fn lookup_many(
            &self,
            table: &str,
            keys: &[i64],
        ) -> Option<Vec<Option<serde_json::Value>>> {
            let m = self.map.lock().unwrap();
            Some(keys.iter().map(|k| m.get(&(table.to_string(), *k)).cloned()).collect())
        }
    }

    #[test]
    fn rls_allow_all_short_circuits_batch() {
        // AllowAll → 整批放行，**不调 resolver**（验证零成本契约）
        struct CountingResolver(std::sync::atomic::AtomicUsize);
        impl super::RowOwnerResolver for CountingResolver {
            fn lookup(&self, _: &str, _: i64) -> Option<serde_json::Value> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                None
            }
            fn lookup_many(&self, _: &str, _: &[i64]) -> Option<Vec<Option<serde_json::Value>>> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(vec![])
            }
        }
        let counter = std::sync::Arc::new(CountingResolver(std::sync::atomic::AtomicUsize::new(0)));
        let hook = RlsHook::new(counter.clone(), Arc::new(RlsPolicy::AllowAll));
        let entries: Vec<WalEntry> = (0..8192).map(|i| make_entry("orders", i)).collect();
        let result = hook.before_gate_many(&entries);
        assert!(matches!(result, GateAction::Continue));
        // 关键断言：AllowAll 路径**不应调 resolver**（O(1) 短路）
        assert_eq!(
            counter.0.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "AllowAll 整批短路：lookup_many 必须 0 次调用"
        );
    }

    #[test]
    fn rls_deny_all_short_circuits_batch() {
        let hook = RlsHook::new(
            Arc::new(NoopRowOwnerResolver),
            Arc::new(RlsPolicy::DenyAll),
        );
        let entries: Vec<WalEntry> = (0..100).map(|i| make_entry("t", i)).collect();
        let result = hook.before_gate_many(&entries);
        assert!(matches!(result, GateAction::ShortCircuit(_)));
    }

    #[test]
    fn rls_row_predicate_blocks_other_users_row() {
        // A 写 key=1（owner=B 的行）→ 拒绝
        // A 写 key=2（owner=A 的行）→ 放行
        let resolver = Arc::new(InMemoryResolver::default());
        resolver.insert("orders", 1, "user_B");
        resolver.insert("orders", 2, "user_A");
        let hook = RlsHook::new(
            resolver,
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        // super_admin id 设为 user_A，模拟主体 A
        let mut ctx_a = HookCtx::request(WalOpType::Update, "orders", 1);
        ctx_a.principal = Some(Arc::new(Principal::super_admin("user_A")));
        assert!(matches!(
            hook.before_gate(&ctx_a),
            GateAction::ShortCircuit(_)
        ), "A 改 B 的行必须被拒");
        let mut ctx_a2 = HookCtx::request(WalOpType::Update, "orders", 2);
        ctx_a2.principal = Some(Arc::new(Principal::super_admin("user_A")));
        assert!(matches!(
            hook.before_gate(&ctx_a2),
            GateAction::Continue
        ), "A 改自己的行必须放行");
    }

    #[test]
    fn rls_batch_rejects_mixed_owners_at_predicate_level() {
        // 验证 OwnerEqualsPredicate 纯函数语义：逐行求值时 owner 不匹配 → Deny
        let pred = OwnerEqualsPredicate;
        let owner_a = serde_json::Value::String("user_A".into());
        let owner_b = serde_json::Value::String("user_B".into());
        let p = Principal::super_admin("user_A");
        assert!(matches!(pred.eval(&p, Some(&owner_a)), RlsDecision::Allow));
        assert!(matches!(pred.eval(&p, Some(&owner_b)), RlsDecision::Deny(_)));
        // owner 缺失：策略默认拒绝（fail-closed 行级）
        assert!(matches!(pred.eval(&p, None), RlsDecision::Deny(_)));
    }

    #[test]
    fn rls_batch_rejects_heterogeneous_table() {
        // 异构批量：entry[0] = orders, entry[1] = users → 拒绝
        // （before_gate_many 走异构校验短路，**不依赖 task-local**）
        let hook = RlsHook::new(
            Arc::new(NoopRowOwnerResolver),
            Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPredicate))),
        );
        let entries = vec![make_entry("orders", 1), make_entry("users", 2)];
        let result = hook.before_gate_many(&entries);
        assert!(matches!(result, GateAction::ShortCircuit(_)));
    }

    #[test]
    fn compiled_policy_cache_returns_cached_on_second_call() {
        // 验证 (principal, table) → 编译后策略的缓存语义
        let compile_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let cc = compile_count.clone();
        let cache = CompiledPolicyCache::new(Arc::new(move |_p, _t| {
            cc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            RlsPolicy::AllowAll
        }));
        // 第一次：编译
        let p1 = cache.get("user_A", "orders");
        assert!(matches!(p1.as_ref(), RlsPolicy::AllowAll));
        assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 1);
        // 第二次同 key：命中 cache，**不调 compiler**
        let p2 = cache.get("user_A", "orders");
        assert!(matches!(p2.as_ref(), RlsPolicy::AllowAll));
        assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 1, "二次调用应命中缓存");
        // 异 key：再次编译
        let _ = cache.get("user_B", "orders");
        assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 2);
        // invalidate → 下次回到编译路径
        cache.invalidate();
        let _ = cache.get("user_A", "orders");
        assert_eq!(compile_count.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn authz_batch_rejects_heterogeneous_batch() {
        // 异构批量（不同 table）→ ShortCircuit（防御性）
        let hook = AuthzHook::new(Arc::new(crate::auth::DenyAllAuthorizer));
        let entries = vec![make_entry("t1", 1), make_entry("t2", 2)];
        assert!(matches!(
            hook.before_gate_many(&entries),
            GateAction::ShortCircuit(_)
        ));
    }

    // ═══ 归属闸门（OwnershipGateHook）攻击测试 ═════════════════════════

    use crate::auth::{RlsMode, set_rls_mode};
    use crate::hooks::GateAction;

    /// 三态内存 resolver（区别于上面的二态 InMemoryResolver）：
    /// 可显式构造 Missing / NullOwner / Owner 任意组合。
    #[derive(Default)]
    struct TriStateResolver {
        map: std::sync::Mutex<std::collections::HashMap<(String, i64), super::RowOwnerLookup>>,
    }
    impl TriStateResolver {
        fn owner(&self, table: &str, key: i64, owner: &str) {
            self.map.lock().unwrap().insert(
                (table.to_string(), key),
                super::RowOwnerLookup::Owner(serde_json::Value::String(owner.to_string())),
            );
        }
        fn orphan(&self, table: &str, key: i64) {
            self.map
                .lock()
                .unwrap()
                .insert((table.to_string(), key), super::RowOwnerLookup::NullOwner);
        }
    }
    impl super::RowOwnerResolver for TriStateResolver {
        fn lookup(&self, table: &str, key: i64) -> Option<serde_json::Value> {
            match self.lookup_row(table, key) {
                Some(super::RowOwnerLookup::Owner(v)) => Some(v),
                _ => None,
            }
        }
        fn lookup_many(
            &self,
            table: &str,
            keys: &[i64],
        ) -> Option<Vec<Option<serde_json::Value>>> {
            Some(keys.iter().map(|k| self.lookup(table, *k)).collect())
        }
        fn lookup_row(&self, table: &str, key: i64) -> Option<super::RowOwnerLookup> {
            self.map.lock().unwrap().get(&(table.to_string(), key)).cloned()
        }
    }

    fn user(id: &str, tenant: Option<&str>) -> Arc<Principal> {
        Arc::new(Principal {
            id: id.into(),
            kind: crate::auth::PrincipalKind::User,
            tenant_id: tenant.map(Into::into),
            roles: vec![],
            enabled: true,
        })
    }

    fn ownership_hook(resolver: Arc<TriStateResolver>) -> OwnershipGateHook {
        OwnershipGateHook::new(
            resolver,
            Arc::new(|table: &str| table == "orders"), // schema 探针：orders 有归属列
        )
    }

    /// RLS 模式复位 guard（全局态测试隔离：离开作用域恢复 off）。
    /// 同时持有全局互斥锁——RLS_MODE 是进程级全局，并行测试下（--test-threads>1）
    /// 须序列化所有触模式的测试，否则跨线程模式竞态（间歇性 FAILED）。
    struct RlsModeGuard(parking_lot::MutexGuard<'static, ()>);
    impl Drop for RlsModeGuard {
        fn drop(&mut self) {
            set_rls_mode(RlsMode::Off);
        }
    }

    /// 进程级序列化锁（惰性初始化）。
    static RLS_TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn owner_mode() -> RlsModeGuard {
        let guard = RLS_TEST_LOCK.lock();
        set_rls_mode(RlsMode::Owner);
        RlsModeGuard(guard)
    }

    /// off 档 + 全局锁（测试内需要显式 off 语义时用，避免裸 set 竞态）。
    fn owner_off_locked() -> RlsModeGuard {
        let guard = RLS_TEST_LOCK.lock();
        set_rls_mode(RlsMode::Off);
        RlsModeGuard(guard)
    }

    /// B8：Insert 到他人已有 key（覆写写）→ 现有行 owner 不匹配 → 拒。
    /// D1：Insert 到新 key（无现有行）→ 放行（章已在上游盖好）。
    #[test]
    fn ownership_gate_insert_overwrite_vs_fresh_key() {
        let _g = owner_mode();
        let resolver = Arc::new(TriStateResolver::default());
        resolver.owner("orders", 1, "t1:alice");
        let hook = ownership_hook(resolver);

        // 新 key=2（Missing）→ 放行。
        let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 2);
        ctx.principal = Some(user("alice", Some("t1")));
        assert!(
            matches!(hook.before_gate(&ctx), GateAction::Continue),
            "D1：Insert 新 key 应放行（章已盖，闸门不误杀）"
        );

        // 已有 key=1 属 alice，bob 覆写 → 拒（B8）。
        let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
        ctx.principal = Some(user("bob", Some("t1")));
        assert!(
            matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
            "B8：Insert 覆盖他人 key 应拒绝"
        );

        // 本人覆写 → 放行。
        let mut ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
        ctx.principal = Some(user("alice", Some("t1")));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
    }

    /// B8/D6：跨租户同 id 不可互覆（owner 值租户限定）+ 拒绝文案统一。
    #[test]
    fn ownership_gate_tenant_qualified_and_unified_deny() {
        let _g = owner_mode();
        let resolver = Arc::new(TriStateResolver::default());
        resolver.owner("orders", 1, "t1:alice");
        let hook = ownership_hook(resolver);

        // t2 租户的 alice（同 id 不同租户）→ owner 值不同 → 拒。
        let mut ctx = HookCtx::request(WalOpType::Update, "orders", 1);
        ctx.principal = Some(user("alice", Some("t2")));
        let action = hook.before_gate(&ctx);
        match action {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(
                    msg.contains(crate::auth::DENY_OR_MISSING),
                    "D6：拒绝文案应统一为 DENY_OR_MISSING（实际 {msg}）"
                );
            }
            other => panic!("跨租户覆写应拒绝，实际 {other:?}"),
        }
    }

    /// 存量孤儿行（NullOwner）fail-closed；Update/Delete owner 不匹配拒；
    /// 行不存在（no-op）放行。
    #[test]
    fn ownership_gate_orphan_and_update_delete_matrix() {
        let _g = owner_mode();
        let resolver = Arc::new(TriStateResolver::default());
        resolver.owner("orders", 1, "t1:alice");
        resolver.orphan("orders", 2); // 迁移前存量行（归属 NULL）
        let hook = ownership_hook(Arc::clone(&resolver));

        let alice = user("alice", Some("t1"));
        let bob = user("bob", Some("t1"));

        // 孤儿行：任何人（含"即将认领"的写者）都拒——仅超管可触碰。
        let mut ctx = HookCtx::request(WalOpType::Update, "orders", 2);
        ctx.principal = Some(Arc::clone(&bob));
        assert!(matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)));

        // 他人行 Update/Delete → 拒。
        for op in [WalOpType::Update, WalOpType::Delete] {
            let mut ctx = HookCtx::request(op, "orders", 1);
            ctx.principal = Some(Arc::clone(&bob));
            assert!(
                matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
                "{op:?} 他人行应拒绝"
            );
        }

        // 本人行 Update/Delete → 放行。
        for op in [WalOpType::Update, WalOpType::Delete] {
            let mut ctx = HookCtx::request(op, "orders", 1);
            ctx.principal = Some(Arc::clone(&alice));
            assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
        }

        // 行不存在（no-op）→ 放行（无可保护对象）。
        let mut ctx = HookCtx::request(WalOpType::Delete, "orders", 999);
        ctx.principal = Some(bob);
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

        // 超管豁免（孤儿行也可触碰——迁移整理场景）。
        let mut ctx = HookCtx::request(WalOpType::Update, "orders", 2);
        ctx.principal = Some(Arc::new(Principal::super_admin("root")));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
    }

    /// B10：owner 比较字节精确——大小写/前后缀仿冒均不匹配。
    #[test]
    fn ownership_gate_byte_exact_comparison() {
        let _g = owner_mode();
        let resolver = Arc::new(TriStateResolver::default());
        resolver.owner("orders", 1, "t1:alice");
        let hook = ownership_hook(resolver);

        // 仿冒变体（若比较做过归一化/前缀匹配会误放行）。
        for fake_id in ["Alice", "ALICE", "alice_", "t1:alice:", ":alice", "t1:alice "] {
            let mut ctx = HookCtx::request(WalOpType::Update, "orders", 1);
            ctx.principal = Some(user(fake_id, Some("t1")));
            assert!(
                matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
                "B10：owner 比较应字节精确，'{fake_id}' 不得匹配 't1:alice'"
            );
        }
    }

    /// off 档零开销：决策 Skip，不触 resolver；受保护表无 principal 在
    /// owner 档 fail-closed（before_gate_many 同语义）。
    #[tokio::test]
    async fn ownership_gate_mode_and_fail_closed_matrix() {
        let resolver = Arc::new(TriStateResolver::default());
        let hook = ownership_hook(Arc::clone(&resolver));

        // off 档：Skip（无 principal 也放行——嵌入式默认零开销）。
        // （先拿全局锁再切模式——与其它 RLS 测试互斥。）
        let _off_g = owner_off_locked();
        let ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));
        drop(_off_g);

        // owner 档 + 受保护表 + 无 principal → DenyAll（fail-closed）。
        let _g = owner_mode();
        let ctx = HookCtx::request(WalOpType::Insert, "orders", 1);
        assert!(
            matches!(hook.before_gate(&ctx), GateAction::ShortCircuit(_)),
            "受保护表无 principal 应 fail-closed"
        );

        // 无归属列表（legacy）owner 档放行（存量表语义）。
        let mut ctx = HookCtx::request(WalOpType::Insert, "legacy", 1);
        ctx.principal = Some(user("u", None));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

        // 内部表永不过滤。
        let mut ctx = HookCtx::request(WalOpType::Insert, "__audit_log", 1);
        ctx.principal = Some(user("u", None));
        assert!(matches!(hook.before_gate(&ctx), GateAction::Continue));

        // 批量：owner 不匹配的行混入 → 整批拒（第 1/2 行定位信息）。
        // before_gate_many 的 principal 走 task-local（与生产构造点同 task），
        // 测试需在 scope 内执行。
        resolver.owner("orders", 1, "t1:alice");
        resolver.owner("orders", 2, "t1:bob");
        let entries = vec![make_entry("orders", 1), make_entry("orders", 2)];
        let action = crate::auth::principal_context::scope(
            Some(Principal {
                id: "alice".into(),
                kind: crate::auth::PrincipalKind::User,
                tenant_id: Some("t1".into()),
                roles: vec![],
                enabled: true,
            }),
            async { hook.before_gate_many(&entries) },
        )
        .await;
        match action {
            GateAction::ShortCircuit(Err(PksError::PermissionDenied(msg))) => {
                assert!(msg.contains("第 2/2 行"), "批量拒绝应定位到不匹配行（实际 {msg}）");
            }
            other => panic!("owner 混批应整批拒绝，实际 {other:?}"),
        }
    }

    /// StorageRowOwnerResolver::owner_of_row 三态：短行（V3 旧行尾追加列）
    /// 与 Null 值 → NullOwner；字符串 → Owner；无归属列 schema → NullOwner。
    #[test]
    fn storage_resolver_owner_of_row_tri_state() {
        use crate::storage::pks_backend::{CompactValue, Row, SmallStr};

        let fields: Arc<Vec<String>> =
            Arc::new(vec!["id".into(), "name".into(), crate::auth::OWNER_FIELD.into()]);

        // 正常字符串归属（SmallStr 短串表示）。
        let row = Row::with_shared_fields(
            1,
            Arc::clone(&fields),
            smallvec::SmallVec::from_vec(vec![
                CompactValue::I64(1),
                CompactValue::Null,
                CompactValue::SmallStr(SmallStr::new("t1:alice").unwrap()),
            ]),
        );
        assert_eq!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::Owner(serde_json::Value::String("t1:alice".into()))
        );

        // 长字符串（> SmallStr 内联长度）→ String 变体同样识别。
        let long_owner = format!("t1:{}", "a".repeat(40));
        let row = Row::with_shared_fields(
            5,
            Arc::clone(&fields),
            smallvec::SmallVec::from_vec(vec![
                CompactValue::I64(5),
                CompactValue::Null,
                CompactValue::String(long_owner.clone()),
            ]),
        );
        assert_eq!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::Owner(serde_json::Value::String(long_owner))
        );

        // Null 归属（V3 bitmap 位 0 自动补 Null）→ 孤儿行。
        let row = Row::with_shared_fields(
            2,
            Arc::clone(&fields),
            smallvec::smallvec![CompactValue::I64(2), CompactValue::Null, CompactValue::Null],
        );
        assert_eq!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::NullOwner
        );

        // 短行（V3 旧数据尾追加列前：values 只有两列）→ 孤儿行。
        let row = Row::with_shared_fields(
            3,
            Arc::clone(&fields),
            smallvec::smallvec![CompactValue::I64(3), CompactValue::Null],
        );
        assert_eq!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::NullOwner
        );

        // schema 无归属列（旧 schema 行）→ 孤儿行（fail-closed 收敛）。
        let old_fields: Arc<Vec<String>> = Arc::new(vec!["id".into(), "name".into()]);
        let row = Row::with_shared_fields(
            4,
            old_fields,
            smallvec::smallvec![CompactValue::I64(4), CompactValue::Null],
        );
        assert_eq!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::NullOwner
        );

        // 类型异常（非字符串归属值）：按"值存在"处理——字节比较自然拒绝。
        let row = Row::with_shared_fields(
            6,
            Arc::clone(&fields),
            smallvec::smallvec![CompactValue::I64(6), CompactValue::Null, CompactValue::I64(42)],
        );
        assert!(matches!(
            super::StorageRowOwnerResolver::owner_of_row(&row),
            super::RowOwnerLookup::Owner(_)
        ));
    }

    /// on_behalf_of_extend 四象限：None / 未映射主体 / 映射到自身的 user / 真实 agent。
    /// 全局注册表用一次性 agent id，测试后 unlink 清理（不泄入其它测试判定）。
    #[test]
    fn on_behalf_of_extend_four_quadrants() {
        use crate::auth::identity_group::global_registry;

        // ① 无 principal（系统操作）→ None
        assert!(super::on_behalf_of_extend(None).is_none());

        // ② 未映射主体（普通用户/孤立 agent）→ None
        let plain = Arc::new(Principal::super_admin("plain-user-onbehalf"));
        assert!(super::on_behalf_of_extend(Some(&plain)).is_none());

        // ③ 映射到自身的 user 语义（agent 链接到自己）→ None（无代写语义）
        let reg = global_registry();
        reg.link("self-loop-onbehalf", "self-loop-onbehalf");
        let self_loop = Arc::new(Principal::super_admin("self-loop-onbehalf"));
        assert!(super::on_behalf_of_extend(Some(&self_loop)).is_none());

        // ④ 真实 agent 映射 → {"on_behalf_of": "<user>"}
        reg.link("agent-ob-test", "xiaowang-onbehalf");
        let agent = Arc::new(Principal::super_admin("agent-ob-test"));
        assert_eq!(
            super::on_behalf_of_extend(Some(&agent)),
            Some(serde_json::json!({ "on_behalf_of": "xiaowang-onbehalf" }))
        );

        // 清理：不污染全局注册表（lib 测试同进程并行）。
        reg.unlink("agent-ob-test");
        reg.unlink("self-loop-onbehalf");
        assert!(super::on_behalf_of_extend(Some(&agent)).is_none());
    }

    // ── AlertWebhookHook（plan31 3.2）────────────────────────────────

    fn alert_ctx(path: &str, agent: &str) -> crate::hooks::AccessCtx {
        crate::hooks::AccessCtx {
            method: "POST".into(),
            path: path.into(),
            agent_id: agent.into(),
            ip: None,
            principal_id: None,
            credential: String::new(),
        }
    }

    #[test]
    fn alert_hook_triggers_at_threshold_and_cooldowns() {
        // 阈值 3、窗口 60s、冷却 300s。URL 非空启用计数（投递目标不可达也不影响——
        // 后台线程吞掉投递失败，只记 warn）。
        let hook = AlertWebhookHook::new(AlertWebhookConfig {
            url: "http://127.0.0.1:1/nonexistent".into(), // 端口 1 不可达，投递失败即弃
            threshold: 3,
            window_secs: 60,
            cooldown_secs: 300,
        });
        // 两次失败：未达阈值，不告警
        hook.on_access(&alert_ctx("/dsqp", "a"), crate::hooks::AccessResult::AuthFailed);
        hook.on_access(&alert_ctx("/dsqp", "a"), crate::hooks::AccessResult::RateLimited);
        // 第三次：达到阈值 → 触发（投递失败由后台线程消化）
        hook.on_access(&alert_ctx("/dsqp", "a"), crate::hooks::AccessResult::Denied);
        // 冷却期内第四、五次：计数继续但不重发（无法直接观测"没发"——用窗口计数
        // 语义验证：第六次仍在冷却期内，record 逻辑不再改 last_alert_ms）
        hook.on_access(&alert_ctx("/dsqp", "b"), crate::hooks::AccessResult::AuthFailed);
        // success 不计数
        hook.on_access(&alert_ctx("/dsqp", "ok"), crate::hooks::AccessResult::Success);
        let failures = hook.failures.lock().unwrap();
        assert_eq!(failures.len(), 4, "3 trigger + 1 after, success not counted");
    }

    #[test]
    fn alert_hook_window_evicts_expired() {
        let hook = AlertWebhookHook::new(AlertWebhookConfig {
            url: "http://127.0.0.1:1/x".into(),
            threshold: 100, // 永不触发，纯验证窗口滑动
            window_secs: 1,
            cooldown_secs: 0,
        });
        let t0 = AlertWebhookHook::now_ms();
        // 直接驱动 record_failure（绕过 on_access 的 now 取值）：
        // 5 次"当前时刻"失败 → 窗口内 5 条
        for _ in 0..5 {
            hook.record_failure(t0);
        }
        assert_eq!(hook.failures.lock().unwrap().len(), 5);
        // 窗口外（+2s > window 1s）：旧条目被弹出，只剩新 1 条
        hook.record_failure(t0 + 2000);
        assert_eq!(hook.failures.lock().unwrap().len(), 1);
    }

    #[test]
    fn alert_hook_disabled_when_url_empty() {
        let hook = AlertWebhookHook::new(AlertWebhookConfig {
            url: String::new(),
            ..Default::default()
        });
        hook.on_access(&alert_ctx("/dsqp", "a"), crate::hooks::AccessResult::AuthFailed);
        assert!(
            hook.failures.lock().unwrap().is_empty(),
            "disabled hook must not count"
        );
    }
}

// ── JWT/OAuth 认证钩子（plan24 P0b，auth-oauth 门控）────────────────────

/// JWT/OAuth 外部身份认证钩子（plan24 P0b，feature `auth-oauth` 门控）。
///
/// # 挂载点语义
///
/// override **② on_access**（认证之前，凡到即记）——这是认证类横切能力的
/// 合法挂载位：请求到达时，凭证（`AccessCtx.credential`，未验签的
/// Authorization 原值）在此可见。两种结果：
///
/// - **Attempt 阶段 + Bearer 凭证**：执行验签 → 映射表查询 → 目录权威化，
///   成功则把 Principal 经 [`authenticate_credential`] 返回给调用方由其
///   scope 进 task-local（与 SM9 中间件 scope 语义一致）；失败返回错误类别，
///   调用方按需回 401。
/// - 其余阶段/无 Bearer：零操作（on_access 本职=记录，本钩子的记录职责是
///   oauth 面认证事件 warn 日志）。
///
/// # 为什么做成插件
///
/// AGENTS.md 核心范式「插件优先」：JWT 认证是与 SM9/APIKey 并列的第三条
/// 认证路径。主路径（http_security）不 import 任何 JWT 类型——安装即生效
/// （`with(Arc::new(JwtAuthHook))` 挂上 registry），不安装即不存在。
/// HTTP 边界经 `db.hook_registry()` 通用面调用 [`authenticate_credential`]，
/// 无注册实例时返回 None = oauth 面关闭（回落既有 APIKey/SM9 链）。
#[cfg(feature = "auth-oauth")]
pub struct JwtAuthHook;

#[cfg(feature = "auth-oauth")]
impl JwtAuthHook {
    pub fn new() -> Self {
        Self
    }

    /// 提取 Authorization 头的 Bearer 部分（RFC 6750 scheme 大小写不敏感）。
    fn bearer_of(credential: &str) -> Option<&str> {
        if credential.len() >= 7 && credential[..7].eq_ignore_ascii_case("Bearer ") {
            Some(&credential[7..])
        } else {
            None
        }
    }

    /// Bearer JWT → 已验证本地 Principal（oauth 面；其余链放行用）。
    ///
    /// - 未配置 JWKS / credential 非 Bearer / 非 JWT 形态 → Ok(None)：
    ///   oauth 面对此凭证沉默，调用方继续走 APIKey/SM9 既有链。
    /// - JWT 形态（三段式点分）但验证失败 → Err(原因)：fail-closed，
    ///   **不得**回落全局 Key 兜底（否则无效 token 以 super_admin 通过——
    ///   token-identity-map §4 攻击矩阵"无效 token 提权"项）。
    pub fn authenticate_credential(
        &self,
        credential: &str,
    ) -> Option<Result<pks_auth::Principal, pks_auth::JwtAuthError>> {
        let token = Self::bearer_of(credential)?;
        // 不像 JWT 的凭证（无点分结构）不是 oauth 面的事——沉默放行既有链
        if token.matches('.').count() != 2 {
            return None;
        }
        match pks_auth::authenticate_bearer(token) {
            Ok(p) => Some(Ok(p)),
            Err(pks_auth::JwtAuthError::NotConfigured) => None, // oauth 面未配置=不存在
            Err(e) => {
                tracing::warn!(error = %e, "jwt_oauth: Bearer authentication rejected");
                Some(Err(e))
            }
        }
    }
}

#[cfg(feature = "auth-oauth")]
impl Default for JwtAuthHook {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "auth-oauth")]
impl PksHook for JwtAuthHook {
    fn name(&self) -> &'static str {
        "jwt_oauth"
    }

    /// ② 访问记录：记录 oauth 认证事件（成功/失败各一条安全日志）。
    ///
    /// 实际的身份注入不由本方法做——on_access 返回 ()，无法把 Principal
    /// 交给调用方 scope。身份入口是 [`Self::authenticate_credential`]（HTTP
    /// 边界在 Attempt 前显式调一次），本方法只补"凡到即记"的审计侧。
    fn on_access(&self, ctx: &crate::hooks::AccessCtx, result: crate::hooks::AccessResult) {
        // 只对携带 Bearer 凭证的请求有意义；SM9/APIKey 形态静默（各有专司）。
        if Self::bearer_of(&ctx.credential).is_none() {
            return;
        }
        match result {
            crate::hooks::AccessResult::Success => tracing::debug!(
                target = "security",
                path = %ctx.path,
                principal = ctx.principal_id.as_deref().unwrap_or(""),
                "jwt_oauth: authenticated access"
            ),
            crate::hooks::AccessResult::AuthFailed => tracing::warn!(
                target = "security",
                path = %ctx.path,
                "jwt_oauth: Bearer authentication failed (auth_failed)"
            ),
            _ => {}
        }
    }
}

// ── plan40 P0 读路径示例插件 ──────────────────────────────────────────

/// 查询审计钩子（`on_query`）：SELECT 执行前记审计日志（谁/查了哪张表）。
///
/// P0 示例：只记不拦（限流/防火墙短路是后续插件的活）。每查询一次调用
/// （非每 batch）。
pub struct QueryAuditHook;

impl PksHook for QueryAuditHook {
    fn name(&self) -> &'static str {
        "query_audit"
    }

    fn on_query(&self, ctx: &super::QueryCtx) -> super::QueryAction {
        tracing::info!(
            target: "audit",
            principal = ctx.principal_id.as_deref().unwrap_or("<anonymous>"),
            tables = ?ctx.tables,
            "query_audit: SELECT executed"
        );
        super::QueryAction::Allow
    }
}

/// 出口脱敏钩子（`on_result`）：结果返回前对配置列做掩码替换。
///
/// P0 示例：`masked_columns` 指定的列值替换为 `"***"`。同步阻塞语义——
/// 每次结果集过一次（O(行×配置列)）；本插件无状态、不持锁，天然满足
/// batch 粒度局部状态约束。
pub struct MaskingHook {
    /// 需要脱敏的列名集合（表无关——命中列名即脱敏）。
    pub masked_columns: std::collections::HashSet<String>,
}

impl PksHook for MaskingHook {
    fn name(&self) -> &'static str {
        "masking"
    }

    fn on_result(
        &self,
        ctx: &super::QueryCtx,
        rows: &mut [HashMap<String, serde_json::Value>],
    ) {
        if self.masked_columns.is_empty() || rows.is_empty() {
            return;
        }
        for row in rows.iter_mut() {
            for col in &self.masked_columns {
                if let Some(v) = row.get_mut(col) {
                    *v = serde_json::Value::String("***".into());
                }
            }
        }
        tracing::debug!(
            target: "security",
            rows = rows.len(),
            tables = ?ctx.tables,
            "masking: result rewritten"
        );
    }
}

/// 列级安全钩子（`on_result`）：按主体角色移除不可见列（等保/GDPR）。
///
/// plan40 P0 迁移项：原 executor 主路径 `column_security.filter_response`
/// 的插件化——**纯搬运**（复用 `ColumnSecurity::filter_row`，语义/顺序
/// 与原调用点完全一致：结果组装完、返回前）。空策略（permissive）=
/// 零移除，与原"零开销 retain"等价。无状态（策略在 `ColumnSecurity`
/// 内只读），禁持锁约束天然满足。
pub struct ColumnSecurityHook {
    security: ColumnSecurity,
}

impl ColumnSecurityHook {
    pub fn new(security: ColumnSecurity) -> Self {
        Self { security }
    }
}

impl PksHook for ColumnSecurityHook {
    fn name(&self) -> &'static str {
        "column_security"
    }

    fn on_result(
        &self,
        ctx: &super::QueryCtx,
        rows: &mut [HashMap<String, serde_json::Value>],
    ) {
        // 未认证路径（嵌入式无 auth）不过滤——与原调用点
        // `if let Some(principal) = current()` 语义一致。
        let Some(principal) = crate::auth::principal_context::current() else {
            return;
        };
        let table = ctx.tables.first().map(String::as_str).unwrap_or("");
        for row in rows.iter_mut() {
            self.security.filter_row(row, table, &principal);
        }
    }
}
