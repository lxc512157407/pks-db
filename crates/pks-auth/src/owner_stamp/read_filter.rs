use super::*;
use crate::principal_context;

pub(crate) fn strip_value(v: &mut Value) {
    match v {
        Value::Object(map) => {
            map.remove(OWNER_FIELD);
            for child in map.values_mut() {
                strip_value(child);
            }
        }
        Value::Array(items) => {
            for child in items.iter_mut() {
                strip_value(child);
            }
        }
        _ => {}
    }
}

/// 剥离 DSQP 过滤器里客户端对归属列的全部引用（顶层 + 递归嵌套）。
pub fn strip_owner_references(filters: &mut HashMap<String, Value>) {
    filters.remove(OWNER_FIELD);
    for v in filters.values_mut() {
        strip_value(v);
    }
}

/// 读侧决策：对给定表，当前主体应跳过 / 注入 owner 组 / 整表拒绝。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnerReadDecision {
    /// 不过滤（模式 off / 内部表 / 超管豁免 / owner 档存量表）。
    Skip,
    /// 注入 `_pks_owner ∈ values` 条件（身份组：用户身份 + 自身 + 名下 agent
    /// 对应的 owner 值集合；无映射 = 单元素组，v1 语义不变）。
    Inject(Vec<String>),
    /// fail-closed 拒绝（strict 档无列表 / 受保护表无 principal）。
    DenyAll,
}

/// 计算读侧决策。`has_col` = 表 schema 是否含归属列；`principal` 由调用方
/// 从 task-local 取（provider 路径允许构造期捕获的副本作兜底）。
///
/// 组语义（P1a）：`Inject` 携带 [`crate::identity_group`] 解析的身份组
/// （用户身份首位 + 自身；一层映射即止）。行侧 `_pks_owner` 仍是单值创建者
/// 归属——组只在读者侧扩展判定，不改行的归属语义。
pub fn owner_read_decision(
    table: &str,
    has_col: bool,
    principal: Option<&Principal>,
) -> OwnerReadDecision {
    if rls_mode() == RlsMode::Off || is_internal_table(table) {
        return OwnerReadDecision::Skip;
    }
    // 超管豁免（显式特权，审计可查）。
    if principal.is_some_and(|p| p.is_super_admin()) {
        return OwnerReadDecision::Skip;
    }
    if !has_col {
        return match rls_mode() {
            RlsMode::Strict => OwnerReadDecision::DenyAll,
            _ => OwnerReadDecision::Skip, // owner 档：存量表放行（启动 linter 告警）
        };
    }
    match principal {
        // fail-closed：受保护表在过滤模式下无 principal → 拒绝（🟠-18.102 同语义）。
        None => OwnerReadDecision::DenyAll,
        Some(p) => OwnerReadDecision::Inject(crate::identity_group::global_registry().owners_of(p)),
    }
}

/// 读侧过滤入口（filter 构造处调用）：strip-then-inject。
///
/// 返回 `Ok(true)` = 注入了 owner 条件；`Ok(false)` = 跳过；`Err` = fail-closed。
/// 与 [`crate::rls::apply_rls_filters`]（租户列过滤）互补且可叠加。
///
/// 组语义：注入形态从等值升级为 `$in` 数组（单元素组 = `{"$in": [me]}`，
/// 求值语义与等值一致；多元素 = 身份组内任一归属可见）。
pub fn apply_owner_read_filter(
    filters: &mut HashMap<String, Value>,
    table: &str,
    has_col: bool,
) -> pks_common::error::PksResult<bool> {
    apply_owner_read_filter_traced(filters, table, has_col, None)
}

/// [`apply_owner_read_filter`] 的带痕变体（plan38 S1：policy EXPLAIN）。
///
/// `trace` = Some 时记录决策细节（注入的组 / 剥离的客户端引用 / 拒绝原因）；
/// None = 与无痕版逐字节同路径（explain 关闭时零开销）。
pub fn apply_owner_read_filter_traced(
    filters: &mut HashMap<String, Value>,
    table: &str,
    has_col: bool,
    mut trace: Option<&mut OwnerDecisionTrace>,
) -> pks_common::error::PksResult<bool> {
    let principal = crate::principal_context::current();
    if let Some(t) = trace.as_deref_mut() {
        t.table = Some(table.to_string());
        t.has_owner_column = Some(has_col);
        t.principal_id = principal.as_ref().map(|p| p.id.clone());
    }
    match owner_read_decision(table, has_col, principal.as_ref()) {
        OwnerReadDecision::Skip => {
            if let Some(t) = trace {
                t.applied = false;
            }
            Ok(false)
        }
        OwnerReadDecision::DenyAll => {
            if let Some(t) = trace {
                t.applied = false;
                t.denied = true;
            }
            Err(pks_common::error::PksError::PermissionDenied(
                DENY_OR_MISSING.into(),
            ))
        }
        OwnerReadDecision::Inject(group) => {
            if let Some(t) = trace.as_deref_mut() {
                t.stripped_client_refs = client_owner_refs(filters);
            }
            strip_owner_references(filters);
            filters.insert(OWNER_FIELD.into(), serde_json::json!({ "$in": group.clone() }));
            if let Some(t) = trace {
                t.applied = true;
                t.injected_group = group;
            }
            Ok(true)
        }
    }
}

/// 收集 filters 顶层与嵌套值里对归属列的引用键路径（explain 用；
/// 判定语义与 strip_owner_references 一致——只报顶层键名，嵌套细节以
/// stripped 数量计）。
fn client_owner_refs(filters: &HashMap<String, Value>) -> Vec<String> {
    let mut refs = Vec::new();
    if filters.contains_key(OWNER_FIELD) {
        refs.push(OWNER_FIELD.to_string());
    }
    refs
}

/// plan38 S1：owner 过滤决策的可观测记录（policy EXPLAIN 的数据源）。
#[derive(Debug, Default, Clone, serde::Serialize)]
pub struct OwnerDecisionTrace {
    pub table: Option<String>,
    pub principal_id: Option<String>,
    pub has_owner_column: Option<bool>,
    /// 是否注入了 owner 谓词
    pub applied: bool,
    /// 注入的身份组（owners_of 产出）
    pub injected_group: Vec<String>,
    /// 被剥离的客户端归属引用（顶层）
    pub stripped_client_refs: Vec<String>,
    /// fail-closed 拒绝
    pub denied: bool,
}
