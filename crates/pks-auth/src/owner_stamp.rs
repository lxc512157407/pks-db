//! 数据归属章（ownership stamp）—— `_pks_owner` 系统列的构造、剥离与盖章。
//!
//! # 模型（默认行级安全）
//!
//! "数据是谁的就是谁的"成为物理事实：
//! - **写侧盖章**：INSERT 时系统自动给行盖 `_pks_owner = "{tenant}:{id}"` 章
//!   （剥离客户端自带的值，防伪造）；UPDATE/整行替换**永不可改归属列**。
//! - **读侧过滤**：查询 filter 构造处自动注入 `_pks_owner = 当前主体` 等值条件
//!   （先递归剥离客户端对归属列的所有引用再注入——strip-then-inject，
//!   攻击者**根本无法表达**他人归属，而非"表达了被拒绝"）。
//! - **豁免显式**：超管（`is_super_admin()`）跳过读写过滤，可代写
//!   （INSERT 时显式指定归属值，归属保持原主人）。
//!
//! # 三档模式（rls_mode）
//!
//! | 模式 | 表有归属列 | 表无归属列（存量表） | 无 principal |
//! |:---|:---|:---|:---|
//! | `off` | 不过滤（数据仍盖章） | 不过滤 | 不过滤 |
//! | `owner` | 按 owner 过滤 | 放行（启动 linter 告警） | **fail-closed 拒绝** |
//! | `strict` | 按 owner 过滤 | 非超管不可见 | **fail-closed 拒绝** |
//!
//! 归属列为 NULL 的行（迁移前存量数据）：等值过滤天然排除——仅超管可见可写。
//!
//! # 为什么盖章不在钩子里
//!
//! 钩子契约是"观察 + 短路"（`HookCtx.values` 是副本，改了不回写）；数据变换
//! 沿 `_pks_uid` 注入 / `apply_rls_filters` 的 executor 层先例。**行级拒绝**
//! 仍由 `RlsHook` 插件在 before_gate 承担（插件优先范式不变）。
//!
//! # v1 已知边界（显式豁免，非遗漏）
//!
//! - **存量表迁移**：无 ALTER TABLE 基础设施（全库无 add_column 路径），
//!   `migrate_owner` 补列+回填 API 留 v2；当前 owner 档存量表放行（启动
//!   linter 告警），重建表即纳入保护。
//! - **CDC 订阅**：`engine.cdc_stream` 是进程内 API，无 HTTP/gRPC 外部订阅
//!   端点（远程拉取为骨架，cdc.rs 自证待实现）——行变更不含外部泄露面。
//! - **QueryView**：查询注册视图的物化结果 + ZSetView 表级基数——非实时行
//!   数据面（基数数字与 statistics 同级的计数侧信道残留，见 B6）。
//! - **ColumnarScan/Filter/Aggregate**（`columnar_store` 独立列存表）：无
//!   entity_graph schema、无归属列——按"无归属列表"三档语义处理
//!   （owner 档放行 / strict 档非管理员不可见）。纳入保护需 ColumnarSchema
//!   注入归属列，v2。
//! - **向量检索 / agent-memory 表**：行级归属 v2（SIGMOD'26 结论：向量场景
//!   需按角色预分区，非逐行过滤）。
//! - **委派（on-behalf）**：归属 = 操作主体 id（agent 代写的行归 agent）。
//!
//! # owner 值为什么是 `"{tenant}:{id}"`
//!
//! 裸 `principal.id` 在跨租户场景会碰撞（两个租户各有一个 `"alice"`）。
//! 复合格式（tenant 为 None 时用 `_` 占位——超管/单租户部署）保证全局唯一。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};

use serde_json::Value;

use super::Principal;
use pks_common::entity::field::{FieldDef, FieldType};

/// 归属系统列名（与 `_pks_uid` 同前缀惯例）。
pub const OWNER_FIELD: &str = "_pks_owner";

/// 行级拒绝统一文案（D6）：不区分"无权限"与"不存在"，防行存在性预言机。
pub const DENY_OR_MISSING: &str = "无权限或目标不存在";

// ── 三档模式 ────────────────────────────────────────────────────────────

/// 行级安全模式（见模块文档语义表）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RlsMode {
    /// 完全关闭（嵌入式默认；数据仍盖章，读不过滤）。
    Off = 0,
    /// 有归属列的表按 owner 过滤；存量无列表放行（C/S·分布式·云默认）。
    Owner = 1,
    /// 无归属列的表对非管理员也不可见（最严，全新部署用）。
    Strict = 2,
}

impl RlsMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "lenient" | "disabled" => Some(Self::Off),
            "owner" | "on" | "enabled" => Some(Self::Owner),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Owner => "owner",
            Self::Strict => "strict",
        }
    }
}

/// 进程级模式（builder 启动时设置一次；AtomicU8 读取为无锁 relaxed 级开销，
/// 且可测试重置——OnceLock 无法 reset，不支持多模式测试）。
static RLS_MODE: AtomicU8 = AtomicU8::new(0);

/// 设置全局行级安全模式（builder/配置加载时调用；后续调用覆盖先前值）。
pub fn set_rls_mode(mode: RlsMode) {
    RLS_MODE.store(mode as u8, Ordering::Release);
}

/// 读取全局行级安全模式（未设置 = Off，安全渐进上线）。
pub fn rls_mode() -> RlsMode {
    match RLS_MODE.load(Ordering::Acquire) {
        1 => RlsMode::Owner,
        2 => RlsMode::Strict,
        _ => RlsMode::Off,
    }
}

// ── 值构造与表判定 ──────────────────────────────────────────────────────

/// owner 值：`"{tenant_id}:{id}"`（tenant None 用 `_` 占位）。
pub fn owner_value(p: &Principal) -> String {
    format!("{}:{}", p.tenant_id.as_deref().unwrap_or("_"), p.id)
}

/// 内部表豁免：`__` 前缀（审计/CDC 等系统内部表）不注入归属列、不过滤。
pub fn is_internal_table(table: &str) -> bool {
    table.starts_with("__")
}

/// 表 schema 是否含归属列。
pub fn has_owner_field(fields: &[FieldDef]) -> bool {
    fields.iter().any(|f| f.name == OWNER_FIELD)
}

/// 归属列 FieldDef（建表注入用）：String、nullable、hidden（不回显）、
/// zone_map（PAX 块级 min/max 剪枝——归属过滤与存储聚类对齐）。
pub fn owner_field_def() -> FieldDef {
    FieldDef {
        name: OWNER_FIELD.into(),
        field_type: FieldType::String,
        primary_key: false,
        nullable: true,
        sensitive: false,
        hidden: true,
        default: None,
        indexed: false,
        zone_map: true,
        embed: false,
        max_length: None,
        auto_increment: false,
    }
}

// ── strip-then-inject（B4：递归剥离客户端归属引用）──────────────────────

/// 递归剥离 JSON 值内所有层级的 `_pks_owner` 键（含 $or/$and/$not/$nor
/// 嵌套数组、表对象嵌套）。剥离后残空的复合子句按"条件不成立"方向收敛，
/// 不会放大权限。
fn strip_value(v: &mut Value) {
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
        Some(p) => OwnerReadDecision::Inject(super::identity_group::global_registry().owners_of(p)),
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
    let principal = super::principal_context::current();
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

// ── 写侧盖章 ────────────────────────────────────────────────────────────

/// INSERT 盖章（单行）：剥离客户端归属值后盖当前主体的章。
///
/// 超管**显式**提供字符串归属值 = 代写（归属保持原主人，如代客录入）；
/// 非字符串的显式值 fail-loud 拒绝（防垃圾值静默落库）。
/// 普通用户/agent 提供的归属值一律覆盖为自己的（防伪造）。
pub fn stamp_insert_row(
    row: &mut HashMap<String, Value>,
    p: &Principal,
) -> pks_common::error::PksResult<()> {
    let explicit = row.remove(OWNER_FIELD);
    if p.is_super_admin()
        && let Some(v) = explicit
    {
        if let Some(s) = v.as_str() {
            row.insert(OWNER_FIELD.into(), Value::String(s.to_string()));
            return Ok(());
        }
        return Err(pks_common::error::PksError::ValidationError(format!(
            "代写指定的 {OWNER_FIELD} 必须为字符串（实际类型不匹配）"
        )));
    }
    row.insert(OWNER_FIELD.into(), Value::String(owner_value(p)));
    Ok(())
}

/// INSERT 盖章（批量）。
pub fn stamp_insert_rows(
    rows: &mut [(i64, HashMap<String, Value>)],
    p: &Principal,
) -> pks_common::error::PksResult<()> {
    for (_, row) in rows.iter_mut() {
        stamp_insert_row(row, p)?;
    }
    Ok(())
}

/// UPDATE/整行替换防偷渡（B7）：归属列**永不可变更**——updates 里出现的
/// `_pks_owner` 一律剥离（含超管：归属转移是 v2 显式委派语义，不隐式发生）。
/// put_mode 整行替换的调用方负责从原行携带归属值（盖章=强制覆写为原行 owner）。
pub fn strip_owner_from_update(updates: &mut HashMap<String, Value>) {
    updates.remove(OWNER_FIELD);
}

// ── 启动 linter（P5）─────────────────────────────────────────────────────

/// 行级安全配置体检（builder 尾部调用，仅记日志不阻断启动）。
///
/// - `owner`/`strict` 档：扫全表，无归属列的用户表告警（owner 档=存量表被
///   放行未过滤；strict 档=该表对非管理员已不可见，可能非预期）。
/// - `off` 档 + 多用户形态（C/S·分布式）：info 提示建议 owner 档——off 是
///   嵌入式单用户的零开销默认，不该出现在多用户部署。
/// - `off` 档 + 嵌入式：静默（零认知成本承诺，不产生任何日志噪音）。
///
/// zone_map 不单独告警：归属列由 [`owner_field_def`] 归一化注入（恒
/// zone_map=true），客户端无法手工声明该列（建表归一化 + B9 表名校验双兜底）。
pub fn lint_rls_storage(storage: &dyn pks_common::storage_backend::StorageBackend, multi_user: bool) {
    let mode = rls_mode();
    if mode == RlsMode::Off {
        if multi_user {
            tracing::info!(
                "rls_mode=off 且多用户形态：数据仅盖章不过滤，建议 pks.toml [security].rls_mode = \"owner\""
            );
        }
        return;
    }
    let tables = storage.list_tables().unwrap_or_default();
    let unprotected: Vec<String> = tables
        .into_iter()
        .filter(|t| !is_internal_table(t))
        .filter(|t| !storage.table_has_field(t, OWNER_FIELD))
        .collect();
    match (mode, unprotected.is_empty()) {
        (RlsMode::Owner, false) => tracing::warn!(
            tables = ?unprotected,
            "rls_mode=owner：以下存量表无归属列，读放行（未按 owner 过滤）。\
             重建表或等待迁移 API 补列后自动纳入保护"
        ),
        (RlsMode::Strict, false) => tracing::warn!(
            tables = ?unprotected,
            "rls_mode=strict：以下表无归属列，对非管理员不可见（fail-closed）。\
             若非预期，请补归属列或改用 owner 档"
        ),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PrincipalKind, principal_context};

    fn user(id: &str, tenant: Option<&str>) -> Principal {
        Principal {
            id: id.into(),
            kind: PrincipalKind::User,
            tenant_id: tenant.map(Into::into),
            roles: vec![],
            enabled: true,
        }
    }

    /// 归属值必须带租户前缀（D3：跨租户同 id 不得碰撞）。
    #[test]
    fn owner_value_is_tenant_qualified() {
        let a = user("alice", Some("t1"));
        let b = user("alice", Some("t2"));
        assert_ne!(owner_value(&a), owner_value(&b));
        assert_eq!(owner_value(&a), "t1:alice");
        assert_eq!(owner_value(&Principal::super_admin("root")), "_:root");
    }

    /// B4：嵌套 $or/$in 里的归属引用也要被剥离（strip-then-inject）。
    #[test]
    fn strips_nested_owner_references() {
        let mut filters: HashMap<String, Value> = HashMap::new();
        filters.insert("status".into(), Value::String("open".into()));
        filters.insert(
            "$or".into(),
            serde_json::json!([
                {"_pks_owner": "t1:victim"},
                {"orders": {"_pks_owner": {"$eq": "t1:victim"}, "amount": 5}}
            ]),
        );
        strip_owner_references(&mut filters);
        assert!(!filters.contains_key(OWNER_FIELD));
        let or = filters.get("$or").unwrap();
        let arr = or.as_array().unwrap();
        assert!(arr[0].as_object().unwrap().is_empty());
        let inner = arr[1].as_object().unwrap();
        assert!(
            inner
                .get("orders")
                .unwrap()
                .as_object()
                .unwrap()
                .get(OWNER_FIELD)
                .is_none()
        );
        assert!(
            inner
                .get("orders")
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("amount")
        );
    }

    /// 盖章：普通用户的伪造值被覆盖；超管显式值保留（代写）；超管垃圾值拒绝。
    #[test]
    fn stamp_overrides_forgeries() {
        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
        stamp_insert_row(&mut row, &user("mallory", Some("t1"))).unwrap();
        assert_eq!(row.get(OWNER_FIELD).unwrap(), "t1:mallory");

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert(OWNER_FIELD.into(), Value::String("t1:bob".into()));
        stamp_insert_row(&mut row, &Principal::super_admin("ops")).unwrap();
        assert_eq!(
            row.get(OWNER_FIELD).unwrap(),
            "t1:bob",
            "超管代写保留显式归属"
        );

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert(OWNER_FIELD.into(), Value::Number(123.into()));
        let err = stamp_insert_row(&mut row, &Principal::super_admin("ops")).unwrap_err();
        assert!(matches!(err, pks_common::error::PksError::ValidationError(_)));
    }

    /// 三档决策矩阵（模式全局态：每用例独立设置）。
    #[tokio::test]
    async fn read_decision_matrix() {
        let u = user("u1", Some("t1"));

        set_rls_mode(RlsMode::Off);
        assert_eq!(
            owner_read_decision("orders", true, Some(&u)),
            OwnerReadDecision::Skip
        );

        set_rls_mode(RlsMode::Owner);
        // 无身份组映射 → 单元素组（v1 语义不变）。
        assert_eq!(
            owner_read_decision("orders", true, Some(&u)),
            OwnerReadDecision::Inject(vec!["t1:u1".into()])
        );
        assert_eq!(
            owner_read_decision("legacy", false, Some(&u)),
            OwnerReadDecision::Skip
        );
        assert_eq!(
            owner_read_decision("orders", true, None),
            OwnerReadDecision::DenyAll
        );

        set_rls_mode(RlsMode::Strict);
        assert_eq!(
            owner_read_decision("legacy", false, Some(&u)),
            OwnerReadDecision::DenyAll
        );
        assert_eq!(
            owner_read_decision("legacy", false, Some(&Principal::super_admin("root"))),
            OwnerReadDecision::Skip
        );
        // 内部表永不过滤。
        set_rls_mode(RlsMode::Strict);
        assert_eq!(
            owner_read_decision("__audit_log", true, Some(&u)),
            OwnerReadDecision::Skip
        );
        set_rls_mode(RlsMode::Off); // 复位，避免污染其它测试
    }

    /// 读侧入口的 strip-then-inject + fail-closed（在 scope 内验证 principal 传播）。
    #[tokio::test]
    async fn apply_filter_strips_then_injects() {
        set_rls_mode(RlsMode::Owner);
        let u = user("u1", Some("t1"));
        let mut filters: HashMap<String, Value> = HashMap::new();
        filters.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
        let applied = principal_context::scope(Some(u), async {
            apply_owner_read_filter(&mut filters, "orders", true)
        })
        .await
        .unwrap();
        assert!(applied);
        // 组形态：$in 数组（单元素组 = 无映射的 v1 语义）。
        assert_eq!(
            filters.get(OWNER_FIELD).unwrap(),
            &serde_json::json!({"$in": ["t1:u1"]})
        );

        // 无 principal + 受保护表 = fail-closed。
        let mut filters: HashMap<String, Value> = HashMap::new();
        let err = apply_owner_read_filter(&mut filters, "orders", true).unwrap_err();
        assert!(matches!(err, pks_common::error::PksError::PermissionDenied(_)));
        set_rls_mode(RlsMode::Off);
    }

    /// UPDATE 归属偷渡剥离（B7）。
    #[test]
    fn update_strips_owner() {
        let mut updates: HashMap<String, Value> = HashMap::new();
        updates.insert("amount".into(), Value::Number(9.into()));
        updates.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
        strip_owner_from_update(&mut updates);
        assert!(!updates.contains_key(OWNER_FIELD));
        assert!(updates.contains_key("amount"));
    }

    /// 表名前缀豁免判定。
    #[test]
    fn internal_table_detection() {
        assert!(is_internal_table("__audit_log"));
        assert!(is_internal_table("__pks_cdc"));
        assert!(!is_internal_table("orders"));
        assert!(!is_internal_table("_pks_owner_itself"));
    }
}

#[cfg(test)]
mod rls_mode_and_decision_tests {
    use super::*;

    /// RAII 还原全局 RLS 模式（进程级静态，测完复位防串扰其他测试）
    struct ModeGuard(RlsMode);
    impl ModeGuard {
        fn set(mode: RlsMode) -> Self {
            set_rls_mode(mode);
            ModeGuard(rls_mode())
        }
    }
    impl Drop for ModeGuard {
        fn drop(&mut self) {
            set_rls_mode(self.0);
        }
    }

    // === RlsMode 解析矩阵 ===

    #[test]
    fn rls_mode_parse_all_aliases() {
        assert_eq!(RlsMode::parse("off"), Some(RlsMode::Off));
        assert_eq!(RlsMode::parse("lenient"), Some(RlsMode::Off));
        assert_eq!(RlsMode::parse("disabled"), Some(RlsMode::Off));
        assert_eq!(RlsMode::parse("owner"), Some(RlsMode::Owner));
        assert_eq!(RlsMode::parse("on"), Some(RlsMode::Owner));
        assert_eq!(RlsMode::parse("enabled"), Some(RlsMode::Owner));
        assert_eq!(RlsMode::parse("strict"), Some(RlsMode::Strict));
        // 大小写不敏感 + trim
        assert_eq!(RlsMode::parse(" STRICT "), Some(RlsMode::Strict));
        assert_eq!(RlsMode::parse("garbage"), None);
        assert_eq!(RlsMode::parse(""), None);
    }

    #[test]
    fn rls_mode_as_str_roundtrip() {
        for m in [RlsMode::Off, RlsMode::Owner, RlsMode::Strict] {
            assert_eq!(RlsMode::parse(m.as_str()), Some(m), "{m:?} as_str 可回解析");
        }
    }

    // === 全局模式切换 ===

    #[test]
    fn global_mode_set_and_read() {
        let _g = ModeGuard::set(RlsMode::Off);
        assert_eq!(rls_mode(), RlsMode::Off);
        set_rls_mode(RlsMode::Strict);
        assert_eq!(rls_mode(), RlsMode::Strict);
        set_rls_mode(RlsMode::Owner);
        assert_eq!(rls_mode(), RlsMode::Owner);
    }

    // === owner_read_decision 矩阵 ===

    fn user(id: &str) -> Principal {
        let mut p = Principal::anonymous();
        p.id = id.into();
        p
    }

    #[test]
    fn decision_off_mode_always_skip() {
        let _g = ModeGuard::set(RlsMode::Off);
        assert!(matches!(
            owner_read_decision("t", true, Some(&user("u"))),
            OwnerReadDecision::Skip
        ));
        assert!(matches!(
            owner_read_decision("t", false, None),
            OwnerReadDecision::Skip
        ));
    }

    #[test]
    fn decision_internal_table_always_skip() {
        let _g = ModeGuard::set(RlsMode::Strict);
        assert!(
            matches!(
                owner_read_decision("__audit_log", true, None),
                OwnerReadDecision::Skip
            ),
            "内部表豁免，Strict 也不拦"
        );
    }

    #[test]
    fn decision_super_admin_exempt() {
        let _g = ModeGuard::set(RlsMode::Strict);
        assert!(
            matches!(
                owner_read_decision("t", false, Some(&Principal::super_admin("root"))),
                OwnerReadDecision::Skip
            ),
            "超管显式豁免"
        );
    }

    #[test]
    fn decision_no_column_strict_denies_owner_mode_skips() {
        let u = user("u");
        let _g = ModeGuard::set(RlsMode::Strict);
        assert!(
            matches!(
                owner_read_decision("t", false, Some(&u)),
                OwnerReadDecision::DenyAll
            ),
            "Strict：无归属列表对非管理员也不可见"
        );

        let _g2 = ModeGuard::set(RlsMode::Owner);
        assert!(
            matches!(
                owner_read_decision("t", false, Some(&u)),
                OwnerReadDecision::Skip
            ),
            "Owner 档：存量表放行（linter 告警）"
        );
    }

    #[test]
    fn decision_protected_table_no_principal_fails_closed() {
        let _g = ModeGuard::set(RlsMode::Owner);
        assert!(
            matches!(
                owner_read_decision("t", true, None),
                OwnerReadDecision::DenyAll
            ),
            "18.102：有归属列无 principal 即 fail-closed"
        );
    }

    #[test]
    fn decision_with_column_injects_owner_group() {
        let _g = ModeGuard::set(RlsMode::Owner);
        let u = user("alice");
        match owner_read_decision("t", true, Some(&u)) {
            OwnerReadDecision::Inject(group) => {
                assert!(!group.is_empty(), "注入组非空");
                assert!(group.iter().any(|v| v.contains("alice")), "组含自身：{group:?}");
            }
            other => panic!("应 Inject，实际 {other:?}"),
        }
    }

    // === schema 辅助 ===

    #[test]
    fn has_owner_field_and_def_shape() {
        let defs = vec![owner_field_def()];
        assert!(has_owner_field(&defs));
        assert!(!has_owner_field(&[]));
        let d = owner_field_def();
        // 源码语义：nullable=true（内部写路径后填 owner，插入时值未定）+
        // hidden=true（不回显客户端）+ zone_map=true（PAX 块级剪枝对齐归属过滤）
        assert!(d.nullable, "归属列 nullable（写路径后填）");
        assert!(d.hidden, "归属列不回显");
        assert!(d.zone_map, "归属列带 PAX zone_map 剪枝");
        assert!(!d.primary_key && !d.sensitive && !d.embed);
    }

    #[test]
    fn owner_value_tenant_placeholder() {
        let mut p = user("bob");
        assert_eq!(owner_value(&p), "_:bob", "无租户用 _ 占位");
        p.tenant_id = Some("acme".into());
        assert_eq!(owner_value(&p), "acme:bob");
    }
}
