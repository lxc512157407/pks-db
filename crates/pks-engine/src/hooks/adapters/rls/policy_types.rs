use super::*;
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

