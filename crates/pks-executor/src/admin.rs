//! DSQP 管理操作 — metrics 查询
//!
//! 职责：将 DsqpExecutor 实例级的 MonitoringSystem 快照序列化为 DsqpResponse。
//!
//! 设计说明：
//! - 仅读不写：metrics 由 execute() 埋点自动累积，此操作只导出快照
//! - 无副作用：可安全高频调用，不影响计数器
//! - Tier 2 范围：包含百分位延迟（P50/P95/P99）和缓存命中率

use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 执行 metrics 查询，返回实例级监控快照
    pub fn execute_metrics(&self, _req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let perf = self.metrics.performance_snapshot();
        let cache = self.cache_manager.result_stats();
        let total_cache = cache.total_hits + cache.entries as u64;
        let cache_hit_rate = if total_cache > 0 {
            cache.total_hits as f64 / total_cache as f64
        } else {
            0.0
        };

        let mut row: HashMap<String, Value> = HashMap::new();
        row.insert("query_count".into(), Value::from(perf.total_queries));
        row.insert("error_count".into(), Value::from(perf.total_errors));
        row.insert(
            "total_latency_us".into(),
            Value::from(perf.total_latency_us),
        );
        row.insert(
            "avg_latency_us".into(),
            Value::from(
                perf.total_latency_us
                    .checked_div(perf.total_queries)
                    .unwrap_or(0),
            ),
        );
        if let Some((_, p50)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.5) {
            row.insert("p50_latency_us".into(), Value::from(*p50));
        }
        if let Some((_, p95)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.95) {
            row.insert("p95_latency_us".into(), Value::from(*p95));
        }
        if let Some((_, p99)) = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.99) {
            row.insert("p99_latency_us".into(), Value::from(*p99));
        }
        row.insert("cache_entries".into(), Value::from(cache.entries));
        row.insert("cache_total_hits".into(), Value::from(cache.total_hits));
        row.insert("cache_hit_rate".into(), Value::from(cache_hit_rate));
        Ok(DsqpResponse {
            status: "ok".into(),
            data: vec![row],
            total: Some(1),
            operation: "metrics".into(),
            table: String::new(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
}

// ── S3 admin 双通道共享动作实现层 ───────────────────────────────────

// v1.6 S3：admin 双通道共享动作实现层（两入口一实现，D5）。
//
// 提供 MCP `tools_admin` 与 DSQP `DsqpOperation::Admin` 共用的动作校验 /
// 超管校验 / 审计收口一层。动作清单：
// - create_table（可选 `security_policy` 写入意图策略表）
// - list_tables / get_stats
// - get_intent_policy / set_intent_policy
// - add_intent_label / revoke_intent_label
// - backup / restore

/// Admin 动作名（DSQP `request.action` / MCP `args.action` 双入口统一）。
pub mod actions {
    pub const CREATE_TABLE: &str = "create_table";
    pub const LIST_TABLES: &str = "list_tables";
    pub const GET_STATS: &str = "get_stats";
    pub const GET_INTENT_POLICY: &str = "get_intent_policy";
    pub const SET_INTENT_POLICY: &str = "set_intent_policy";
    pub const ADD_INTENT_LABEL: &str = "add_intent_label";
    pub const REVOKE_INTENT_LABEL: &str = "revoke_intent_label";
    pub const BACKUP: &str = "backup";
    pub const RESTORE: &str = "restore";
    // v1.6 收尾：verify 档审批工单管理（StaticTicketVerifier 仓）
    pub const SET_APPROVAL_TICKET: &str = "set_approval_ticket";
    pub const REVOKE_APPROVAL_TICKET: &str = "revoke_approval_ticket";
    pub const LIST_APPROVAL_TICKETS: &str = "list_approval_tickets";

    pub const ALL: &[&str] = &[
        CREATE_TABLE,
        LIST_TABLES,
        GET_STATS,
        GET_INTENT_POLICY,
        SET_INTENT_POLICY,
        ADD_INTENT_LABEL,
        REVOKE_INTENT_LABEL,
        BACKUP,
        RESTORE,
        SET_APPROVAL_TICKET,
        REVOKE_APPROVAL_TICKET,
        LIST_APPROVAL_TICKETS,
    ];
}

/// Admin 动作分发入口（DSQP Admin + MCP admin 共用）。
///
/// 前置条件（调用方保证）：
/// - `admin_enabled == true`（DSQP 路由 / MCP call_dsqp 已闸门）
/// - `principal.is_super_admin()`（动作层超管校验）
///
/// 返回 `DsqpResponse`（DSQP 协议面）或 MCP 工具可自行包装为 JSON 字符串。
pub fn dispatch_admin_action(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    action: &str,
    args: &Value,
    entity_registrar: Option<&dyn Fn(&crate::entity::EntityDef)>,
) -> PksResult<DsqpResponse> {
    match action {
        actions::CREATE_TABLE => {
            execute_create_table(storage, args, entity_registrar)
        }
        actions::LIST_TABLES => execute_list_tables(storage),
        // "stats" 是 spec §2.10 的 action 名；get_stats 为历史名，双形态兼容
        "stats" | actions::GET_STATS => execute_get_stats(storage),
        actions::GET_INTENT_POLICY => execute_get_intent_policy(storage, args),
        actions::SET_INTENT_POLICY => execute_set_intent_policy(storage, args),
        actions::ADD_INTENT_LABEL => execute_add_intent_label(storage, args),
        actions::REVOKE_INTENT_LABEL => execute_revoke_intent_label(storage, args),
        actions::BACKUP => execute_backup(storage, args),
        actions::RESTORE => execute_restore(storage, args),
        actions::SET_APPROVAL_TICKET => Err(crate::error::PksError::ValidationError(
            "set_approval_ticket requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        actions::REVOKE_APPROVAL_TICKET => Err(crate::error::PksError::ValidationError(
            "revoke_approval_ticket requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        actions::LIST_APPROVAL_TICKETS => Err(crate::error::PksError::ValidationError(
            "list_approval_tickets requires the intent_gate ticket verifier; \
             use the executor-bound dispatch path"
                .into(),
        )),
        _ => Err(crate::error::PksError::ValidationError(format!(
            "unknown admin action: '{}' (expected: {})",
            action,
            actions::ALL.join("|")
        ))),
    }
}

// ── create_table ─────────────────────────────────────────────────────

fn execute_create_table(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
    entity_registrar: Option<&dyn Fn(&crate::entity::EntityDef)>,
) -> PksResult<DsqpResponse> {
    let table_name = args
        .get("table_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError("missing table_name".into())
        })?;

    let fields_arr = args
        .get("fields")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError("missing fields array".into())
        })?;

    let mut fields = Vec::with_capacity(fields_arr.len());
    for f in fields_arr {
        let name = f
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                crate::error::PksError::ValidationError("field missing name".into())
            })?;
        let ft_str = f
            .get("field_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                crate::error::PksError::ValidationError(
                    "field missing field_type".into(),
                )
            })?;
        let field_type = match ft_str.to_lowercase().as_str() {
            "i64" | "int64" | "int" => crate::entity::FieldType::I64,
            "f64" | "float64" | "float" => crate::entity::FieldType::F64,
            "string" | "str" => crate::entity::FieldType::String,
            "bool" | "boolean" => crate::entity::FieldType::Bool,
            "bytes" | "binary" => crate::entity::FieldType::Bytes,
            // spec §四/§8.3：object 类型 = 嵌套字段（select/filters 点号路径
            // 的 schema 判别依据，D6 连带补齐——此前建表无法声明 Json 字段）
            "json" | "object" => crate::entity::FieldType::Json,
            _ => {
                return Err(crate::error::PksError::ValidationError(format!(
                    "unknown field_type: {}",
                    ft_str
                )))
            }
        };
        fields.push(crate::entity::FieldDef {
            name: name.to_string(),
            field_type,
            primary_key: f
                .get("primary_key")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            nullable: f
                .get("nullable")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            sensitive: f
                .get("sensitive")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            hidden: f.get("hidden").and_then(|v| v.as_bool()).unwrap_or(false),
            indexed: f.get("indexed").and_then(|v| v.as_bool()).unwrap_or(false),
            zone_map: f.get("zone_map").and_then(|v| v.as_bool()).unwrap_or(false),
            embed: f.get("embed").and_then(|v| v.as_bool()).unwrap_or(false),
            ..Default::default()
        });
    }

    // 可选 relations（plan31 2.3）。
    let mut relations = std::collections::HashMap::new();
    if let Some(rel_arr) = args.get("relations").and_then(|v| v.as_array()) {
        let field_names: std::collections::HashSet<&str> =
            fields.iter().map(|f| f.name.as_str()).collect();
        for r in rel_arr {
            let target_table = r
                .get("target_table")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    crate::error::PksError::ValidationError(
                        "relation missing target_table".into(),
                    )
                })?;
            let key = r
                .get("key")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    crate::error::PksError::ValidationError(
                        "relation missing key (source field)".into(),
                    )
                })?;
            let target_key = r
                .get("target_key")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    crate::error::PksError::ValidationError(
                        "relation missing target_key".into(),
                    )
                })?;
            if !field_names.contains(key) {
                return Err(crate::error::PksError::ValidationError(format!(
                    "relation key '{}' is not a declared field of table '{}'",
                    key, table_name
                )));
            }
            let access = match r.get("access").and_then(|v| v.as_str()) {
                None | Some("auto") => crate::entity::relation::AccessLevel::Auto,
                Some("explicit") => crate::entity::relation::AccessLevel::Explicit,
                Some("private") => crate::entity::relation::AccessLevel::Private,
                Some(s) => {
                    return Err(crate::error::PksError::ValidationError(format!(
                        "unknown relation access '{}'. Expected one of: auto|explicit|private",
                        s
                    )))
                }
            };
            let name = r
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("rel_{}_{}", key, target_table));
            relations.insert(
                name,
                crate::entity::relation::RelationDef {
                    target_table: target_table.to_string(),
                    key: key.to_string(),
                    target_key: target_key.to_string(),
                    access,
                },
            );
        }
    }

    let entity = crate::entity::EntityDef {
        table_name: table_name.to_string(),
        fields,
        relations,
        ..Default::default()
    };

    // 双注册（DSQP 面建表）：storage 落表 + executor 实例 schema/JOIN 图注册。
    // 此前只落 storage——entity_graph/relation_graph 不可见，导致 admin 建的
    // 表在 verify_entity_table 与点号跨表推断整体断链。
    storage.create_table(&entity)?;
    if let Some(reg) = entity_registrar {
        reg(&entity);
    }

    // v1.6 S3：create_table 可带 `security_policy` → 写意图策略系统表。
    if let Some(policy_val) = args.get("security_policy") {
        let policy: crate::intent_gate::IntentPolicy =
            serde_json::from_value(policy_val.clone()).map_err(|e| {
                crate::error::PksError::ValidationError(format!(
                    "security_policy JSON 反序列化失败: {}",
                    e
                ))
            })?;
        // 标签晋升防蠕变：校验标签格式 + 上限。
        for label in &policy.intent_labels {
            if !crate::protocol::is_valid_why_label(label) {
                return Err(crate::error::PksError::ValidationError(format!(
                    "security_policy intent_labels 含非法标签 '{}'（需 ^[a-z][a-z0-9_]*$）",
                    label
                )));
            }
        }
        if policy.intent_labels.len() > policy.label_cap {
            return Err(crate::error::PksError::ValidationError(format!(
                "intent_labels 数量 {} 超过 label_cap {}",
                policy.intent_labels.len(),
                policy.label_cap
            )));
        }
        let store =
            crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
        store.set(table_name, &policy, "admin:create_table")?;
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::CREATE_TABLE.into(),
        data: vec![serde_json::from_value(json!({
            "table": table_name,
            "fields": fields_arr.len(),
        })).unwrap()],
        ..Default::default()
    })
}

// ── list_tables / get_stats ──────────────────────────────────────────

fn execute_list_tables(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> PksResult<DsqpResponse> {
    let tables = storage.list_tables()?;
    let table_info: Vec<Value> = tables.iter().map(|t| json!({ "name": t })).collect();
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::LIST_TABLES.into(),
        data: vec![serde_json::from_value(json!({ "tables": table_info })).unwrap()],
        ..Default::default()
    })
}

fn execute_get_stats(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> PksResult<DsqpResponse> {
    let tables = storage.list_tables()?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::GET_STATS.into(),
        data: vec![serde_json::from_value(json!({
            "table_count": tables.len(),
            "tables": tables,
        })).unwrap()],
        ..Default::default()
    })
}

// ── intent policy 四动作 ─────────────────────────────────────────────

fn execute_get_intent_policy(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError(
                "get_intent_policy 缺少 table".into(),
            )
        })?;
    let store =
        crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let policy = store.get(table)?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::GET_INTENT_POLICY.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "policy": policy,
        })).unwrap()],
        ..Default::default()
    })
}

fn execute_set_intent_policy(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError(
                "set_intent_policy 缺少 table".into(),
            )
        })?;
    let policy_val = args
        .get("policy")
        .ok_or_else(|| {
            crate::error::PksError::ValidationError(
                "set_intent_policy 缺少 policy".into(),
            )
        })?;
    let mut policy: crate::intent_gate::IntentPolicy =
        serde_json::from_value(policy_val.clone()).map_err(|e| {
            crate::error::PksError::ValidationError(format!(
                "security_policy JSON 反序列化失败: {}",
                e
            ))
        })?;
    // 标签晋升防蠕变：格式 + 上限校验。
    for label in &policy.intent_labels {
        if !crate::protocol::is_valid_why_label(label) {
            return Err(crate::error::PksError::ValidationError(format!(
                "intent_labels 含非法标签 '{}'（需 ^[a-z][a-z0-9_]*$）",
                label
            )));
        }
    }
    if policy.intent_labels.len() > policy.label_cap {
        return Err(crate::error::PksError::ValidationError(format!(
            "intent_labels 数量 {} 超过 label_cap {}",
            policy.intent_labels.len(),
            policy.label_cap
        )));
    }
    // 标签到期时间默认值：未设 TTL 时补 7 天（防蠕变）。
    if policy.label_expires.is_empty() && !policy.intent_labels.is_empty() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        policy.label_expires = policy
            .intent_labels
            .iter()
            .map(|l| (l.clone(), now + 7 * 24 * 3600))
            .collect();
    }
    let store =
        crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let old = store.get(table)?;
    store.set(table, &policy, "admin:set_intent_policy")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::SET_INTENT_POLICY.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "old_policy": old,
            "new_policy": policy,
        })).unwrap()],
        ..Default::default()
    })
}

fn execute_add_intent_label(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError(
                "add_intent_label 缺少 table".into(),
            )
        })?;
    // spec §2.10：label 双形态——字符串或 {label_id, description} 对象
    let label = match args.get("label") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Object(o)) => o
            .get("label_id")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| {
                crate::error::PksError::ValidationError(
                    "add_intent_label 的 label 对象需含 label_id".into(),
                )
            })?,
        _ => {
            return Err(crate::error::PksError::ValidationError(
                "add_intent_label 缺少 label".into(),
            ))
        }
    };
    let label = &label;
    if !crate::protocol::is_valid_why_label(label) {
        return Err(crate::error::PksError::ValidationError(format!(
            "非法标签 '{}'（需 ^[a-z][a-z0-9_]*$）",
            label
        )));
    }
    let ttl_secs = args
        .get("ttl_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(7 * 24 * 3600);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let expires = now + ttl_secs;

    let store =
        crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let mut policy = store.get(table)?.unwrap_or_default();
    if !policy.intent_labels.contains(&label.to_string()) {
        policy.intent_labels.push(label.to_string());
    }
    policy
        .label_expires
        .insert(label.to_string(), expires);
    if policy.intent_labels.len() > policy.label_cap {
        // spec §10.3.16：超限 fail-closed 返回 INTENT_MISMATCH（结构化响应，
        // 此前 Err 文本经 from_error 映射为 INVALID_REQUEST，语义失真）
        return Ok(DsqpResponse {
            status: "error".into(),
            operation: crate::admin::actions::ADD_INTENT_LABEL.into(),
            error: Some(format!(
                "intent_labels 数量 {} 超过 label_cap {}（标签晋升防蠕变）",
                policy.intent_labels.len(),
                policy.label_cap
            )),
            error_code: Some(crate::protocol::DsqpErrorCode::IntentMismatch),
            retryable: Some(false),
            ..Default::default()
        });
    }
    store.set(table, &policy, "admin:add_intent_label")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::ADD_INTENT_LABEL.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "label": label,
            "expires": expires,
        })).unwrap()],
        ..Default::default()
    })
}

fn execute_revoke_intent_label(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let table = args
        .get("table")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError(
                "revoke_intent_label 缺少 table".into(),
            )
        })?;
    // spec §2.10：label_id 形态（{"label_id":"bulk_migration"}）；label 为兼容
    let label = match args.get("label_id").and_then(|v| v.as_str()) {
        Some(l) => l.to_string(),
        None => args
            .get("label")
            .and_then(|v| v.as_str())
            .map(String::from)
            .ok_or_else(|| {
                crate::error::PksError::ValidationError(
                    "revoke_intent_label 缺少 label_id".into(),
                )
            })?,
    };

    let store =
        crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
    let mut policy = store.get(table)?.unwrap_or_default();
    policy.intent_labels.retain(|l| l != &label);
    policy.label_expires.remove(&label);
    store.set(table, &policy, "admin:revoke_intent_label")?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::REVOKE_INTENT_LABEL.into(),
        data: vec![serde_json::from_value(json!({
            "table": table,
            "label": label,
        })).unwrap()],
        ..Default::default()
    })
}

// ── backup / restore（复用 executor 现有路径） ──────────────────────

fn execute_backup(
    _storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError("backup missing path".into())
        })?;
    crate::protocol::validate::validate_backup_path(path)?;
    // TODO(S3 接线): 复用 DsqpExecutor::execute_backup 路径（需 extract 公法人）
    Err(crate::error::PksError::Internal(
        "admin backup 路径待 dispatch 接线（execute_backup_direct）".into(),
    ))
}

fn execute_restore(
    _storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
) -> PksResult<DsqpResponse> {
    let path = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            crate::error::PksError::ValidationError("restore missing path".into())
        })?;
    crate::protocol::validate::validate_backup_path(path)?;
    // TODO(S3 接线): 复用 DsqpExecutor::execute_restore 路径
    Err(crate::error::PksError::Internal(
        "admin restore 路径待 dispatch 接线（execute_restore_direct）".into(),
    ))
}

// ── DsqpExecutor 入口 ────────────────────────────────────────────────

impl DsqpExecutor {
    /// v1.6 S3：DSQP Admin 协议通道入口。
    ///
    /// 1. `admin_enabled` 闸门（false → `OPERATION_NOT_SUPPORTED`）
    /// 2. `action` 非空校验
    /// 3. 超管校验（`principal.is_super_admin()`）
    /// 4. 分派共享动作层 `dispatch_admin_action`
    pub fn execute_admin(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if !self.admin_enabled {
            return Ok(DsqpResponse {
                status: "error".into(),
                error_code: Some(crate::protocol::DsqpErrorCode::OperationNotSupported),
                error: Some(
                    "admin operations are disabled (set admin_enabled=true in config)".into(),
                ),
                operation: "admin".into(),
                ..Default::default()
            });
        }

        let action = req.action.as_deref().ok_or_else(|| {
            crate::error::PksError::ValidationError("admin action is required".into())
        })?;

        let principal = crate::auth::principal_context::current()
            .unwrap_or_else(crate::auth::Principal::anonymous);
        if !principal.is_super_admin() {
            return Ok(DsqpResponse {
                status: "error".into(),
                error_code: Some(crate::protocol::DsqpErrorCode::ActionNotAllowed),
                error: Some("admin actions require super_admin".into()),
                operation: "admin".into(),
                ..Default::default()
            });
        }

        // v1.6 收尾：工单管理动作在 executor 侧处理（需要 intent_gate 的
        // 工单仓——静态分发层无 executor 引用）。与其余动作共享超管闸门。
        // create_table 传 registrar：DSQP 面建表同步注册 entity_graph +
        // relation_graph（含 spec §3.3 反向边）+ schema 持久化，与
        // PksDb::create_table 直调路径同语义；缺这步 admin 建的表对
        // verify_entity_table / 点号跨表推断不可见。
        let entity_graph = &self.entity_graph;
        let relation_graph = &self.relation_graph;
        // D29 修复：持久实例上 admin 建表必须落盘 entity graph——此前恒传
        // None（executor 拿不到持久目录），重开后 verify_entity_table 报
        // TableNotFound（storage catalog 在、schema 图丢失）。auto_id 同步
        // 持久化，防重开后自增键漂移撞 PK。内存实例 None = 跳过落盘。
        let persist_dir_opt = self.persist_dir.clone();
        let registrar = move |entity: &crate::entity::EntityDef| {
            crate::entity::register_entity(
                entity_graph,
                relation_graph,
                entity.clone(),
            );
            if let Some(ref dir) = persist_dir_opt {
                if let Err(e) = crate::executor::entity_persist::save_entity_graph(
                    &persist_dir_opt,
                    entity_graph,
                ) {
                    tracing::error!(error = %e, table = %entity.table_name,
                        "admin create_table: entity graph 落盘失败（重开后 schema 丢失）");
                }
                if let Err(e) = crate::executor::save_auto_id_to_file(self, dir) {
                    tracing::warn!(error = %e, "admin create_table: auto_id 落盘失败");
                }
            }
        };
        let resp = match action {
            actions::SET_APPROVAL_TICKET => self.admin_set_approval_ticket(&req.data),
            actions::REVOKE_APPROVAL_TICKET => self.admin_revoke_approval_ticket(&req.data),
            actions::LIST_APPROVAL_TICKETS => self.admin_list_approval_tickets(),
            // F46 接线（spec §2.10）：admin backup/restore 委托独立
            // Backup/Restore 操作的完整实现（向量快照 + KV 刷盘 + 原子写）。
            // 此前为 TODO stub（"待 dispatch 接线"），spec 明文功能不可用。
            // 意图闸门已在 execute_admin 之前作为无条件危险集拦截（L2/L3），
            // 走到这里即已通过挑战-响应或放行判定。
            actions::BACKUP | actions::RESTORE => {
                let path = req
                    .data
                    .get("path")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        crate::error::PksError::ValidationError(format!(
                            "{action} 缺少 path"
                        ))
                    })?;
                crate::protocol::validate::validate_backup_path(path)?;
                let inner = DsqpRequest {
                    operation: if action == actions::BACKUP {
                        DsqpOperation::Backup
                    } else {
                        DsqpOperation::Restore
                    },
                    backup_path: Some(path.to_string()),
                    ..Default::default()
                };
                if action == actions::BACKUP {
                    self.execute_backup(&inner)
                } else {
                    self.execute_restore(&inner)
                }
            }
            _ => dispatch_admin_action(&self.storage, action, &req.data, Some(&registrar)),
        };
        // 策略写动作后失效 executor 侧缓存：IntentPolicyStore 按实例独立缓存，
        // admin 分发的临时 store 实例写的缓存对 self.intent_policy_store 不可见，
        // 其 miss 期缓存的 None 会压制新策略最多 5 秒 TTL（observe/enforce 判定
        // 在 set 后紧随的写操作上全走默认档）。
        if matches!(
            action,
            "set_intent_policy" | "add_intent_label" | "revoke_intent_label"
        )
            && resp.is_ok()
            && let Some(t) = req.data.get("table").and_then(|v| v.as_str())
        {
            self.intent_policy_store.invalidate_cache(t);
        }
        resp
    }

    /// admin `set_approval_ticket`：写 verify 档工单（upsert 语义）。
    fn admin_set_approval_ticket(&self, args: &Value) -> PksResult<DsqpResponse> {
        let t: crate::intent_gate::approval::ApprovalTicket = serde_json::from_value(args.clone())
            .map_err(|e| {
                crate::error::PksError::ValidationError(format!(
                    "approval ticket 反序列化失败（需 ticket_id/token/allowed_why/max_rows/subject）: {e}"
                ))
            })?;
        if t.ticket_id.is_empty() || t.token.is_empty() {
            return Err(crate::error::PksError::ValidationError(
                "ticket_id/token must not be empty".into(),
            ));
        }
        self.intent_gate.ticket_verifier().upsert(t.clone());
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::SET_APPROVAL_TICKET.into(),
            data: vec![serde_json::from_value(json!({
                "ticket_id": t.ticket_id,
                "subject": t.subject,
                "allowed_why": t.allowed_why,
                "max_rows": t.max_rows,
            }))
            .unwrap()],
            ..Default::default()
        })
    }

    /// admin `revoke_approval_ticket`：撤销工单（幂等；不存在返回 found=false）。
    fn admin_revoke_approval_ticket(&self, args: &Value) -> PksResult<DsqpResponse> {
        let ticket_id = args
            .get("ticket_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                crate::error::PksError::ValidationError("missing ticket_id".into())
            })?;
        let found = self.intent_gate.ticket_verifier().revoke(ticket_id);
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::REVOKE_APPROVAL_TICKET.into(),
            data: vec![serde_json::from_value(json!({
                "ticket_id": ticket_id,
                "found": found,
            }))
            .unwrap()],
            ..Default::default()
        })
    }

    /// admin `list_approval_tickets`：枚举在册工单（不回显 token——持有证明
    /// 不暴露管理面）。
    fn admin_list_approval_tickets(&self) -> PksResult<DsqpResponse> {
        let ids: Vec<Value> = self
            .intent_gate
            .ticket_verifier()
            .ticket_ids()
            .into_iter()
            .map(Value::String)
            .collect();
        Ok(DsqpResponse {
            status: "success".into(),
            operation: actions::LIST_APPROVAL_TICKETS.into(),
            data: vec![serde_json::from_value(json!({
                "ticket_ids": ids,
                "count": ids.len(),
            }))
            .unwrap()],
            ..Default::default()
        })
    }
}
