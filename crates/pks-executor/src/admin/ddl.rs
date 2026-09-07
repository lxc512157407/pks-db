//! Admin DDL 动作实现——`create_table` / `list_tables` / `get_stats`。
//!
//! 自 `admin.rs` 原位置平移（第十四拆），逻辑零改动。

use crate::error::PksResult;
use crate::protocol::DsqpResponse;
use serde_json::{Value, json};
pub(super) fn execute_create_table(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
    args: &Value,
    entity_registrar: Option<&dyn Fn(&crate::entity::EntityDef)>,
) -> PksResult<DsqpResponse> {
    let table_name = args
        .get("table_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| crate::error::PksError::ValidationError("missing table_name".into()))?;

    let fields_arr = args
        .get("fields")
        .and_then(|v| v.as_array())
        .ok_or_else(|| crate::error::PksError::ValidationError("missing fields array".into()))?;

    let mut fields = Vec::with_capacity(fields_arr.len());
    for f in fields_arr {
        let name = f
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| crate::error::PksError::ValidationError("field missing name".into()))?;
        let ft_str = f
            .get("field_type")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                crate::error::PksError::ValidationError("field missing field_type".into())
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
                )));
            }
        };
        fields.push(crate::entity::FieldDef {
            name: name.to_string(),
            field_type,
            primary_key: f
                .get("primary_key")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            nullable: f.get("nullable").and_then(|v| v.as_bool()).unwrap_or(false),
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
                    crate::error::PksError::ValidationError("relation missing target_table".into())
                })?;
            let key = r.get("key").and_then(|v| v.as_str()).ok_or_else(|| {
                crate::error::PksError::ValidationError(
                    "relation missing key (source field)".into(),
                )
            })?;
            let target_key = r
                .get("target_key")
                .and_then(|v| v.as_str())
                .ok_or_else(|| {
                    crate::error::PksError::ValidationError("relation missing target_key".into())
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
                    )));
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
        let policy: crate::intent_gate::IntentPolicy = serde_json::from_value(policy_val.clone())
            .map_err(|e| {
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
        let store = crate::intent_gate::IntentPolicyStore::new(std::sync::Arc::clone(storage));
        store.set(table_name, &policy, "admin:create_table")?;
    }

    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::CREATE_TABLE.into(),
        data: vec![
            serde_json::from_value(json!({
                "table": table_name,
                "fields": fields_arr.len(),
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

// ── list_tables / get_stats ──────────────────────────────────────────

pub(super) fn execute_list_tables(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> PksResult<DsqpResponse> {
    let tables = storage.list_tables()?;
    let table_info: Vec<Value> = tables.iter().map(|t| json!({ "name": t })).collect();
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::LIST_TABLES.into(),
        data: vec![serde_json::from_value(json!({ "tables": table_info })).map_err(crate::error::PksError::from)?],
        ..Default::default()
    })
}

pub(super) fn execute_get_stats(
    storage: &std::sync::Arc<dyn crate::storage::pks_backend::StorageBackend>,
) -> PksResult<DsqpResponse> {
    let tables = storage.list_tables()?;
    Ok(DsqpResponse {
        status: "success".into(),
        operation: crate::admin::actions::GET_STATS.into(),
        data: vec![
            serde_json::from_value(json!({
                "table_count": tables.len(),
                "tables": tables,
            }))
            .map_err(crate::error::PksError::from)?,
        ],
        ..Default::default()
    })
}

// ── intent policy 四动作 ─────────────────────────────────────────────
