//! Admin DDL 动作实现——`create_table` / `list_tables` / `get_stats`。
//!
//! 自 `admin.rs` 原位置平移（第十四拆），逻辑零改动。

use crate::error::PksResult;
use crate::protocol::DsqpResponse;
use serde_json::{Value, json};
/// 单字段 JSON → FieldDef 解析（create_table 的 fields[] 元素与 alter_add_column
/// 的 field 参数共享同一解析器——两入口字段契约零漂移）。
pub(super) fn parse_field_def(f: &Value) -> PksResult<crate::entity::FieldDef> {
    let name = f
        .get("name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| crate::error::PksError::ValidationError("field missing name".into()))?;
    let ft_str = f
        .get("field_type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| crate::error::PksError::ValidationError("field missing field_type".into()))?;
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
    Ok(crate::entity::FieldDef {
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
    })
}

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
        fields.push(parse_field_def(f)?);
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
            crate::error::PksError::ValidationError(pks_common::i18n::msg(
                "security_policy JSON deserialization failed: {0}",
                &[&e.to_string()],
            ))
        })?;
        // 标签晋升防蠕变：校验标签格式 + 上限。
        for label in &policy.intent_labels {
            if !crate::protocol::is_valid_why_label(label) {
                return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
                    "security_policy intent_labels contains invalid label '{0}' (expected ^[a-z][a-z0-9_]*$)",
                    &[&label.as_str()],
                )));
            }
        }
        if policy.intent_labels.len() > policy.label_cap {
            return Err(crate::error::PksError::ValidationError(pks_common::i18n::msg(
                "intent_labels count {0} exceeds label_cap {1}",
                &[
                    &policy.intent_labels.len().to_string(),
                    &policy.label_cap.to_string(),
                ],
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

#[cfg(test)]
mod ddl_action_tests {
    use super::*;
    use std::sync::Arc;

    fn storage() -> Arc<dyn crate::storage::pks_backend::StorageBackend> {
        Arc::new(
            pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
        )
    }

    #[test]
    fn create_table_minimal_and_registered() {
        let s = storage();
        let registered = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reg_sink = Arc::clone(&registered);
        let registrar = move |_e: &crate::entity::EntityDef| {
            reg_sink.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        };
        let resp = execute_create_table(
            &s,
            &json!({
                "table_name": "ddl_t",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "name", "field_type": "string"}
                ]
            }),
            Some(&registrar),
        )
        .unwrap();
        assert_eq!(resp.status, "success");
        assert!(
            s.list_tables().unwrap().contains(&"ddl_t".to_string()),
            "storage 建表"
        );
        assert_eq!(registered.load(std::sync::atomic::Ordering::SeqCst), 1, "registrar 恰调一次");
    }

    #[test]
    fn create_table_type_alias_matrix() {
        let s = storage();
        // 全别名矩阵：i64/int64/int、f64/float64/float、str、bool/boolean、bytes、json/object
        for (i, ft) in [
            "i64", "int64", "int", "f64", "float64", "float", "string", "str",
            "bool", "boolean", "bytes", "binary", "json", "object",
        ]
        .iter()
        .enumerate()
        {
            let resp = execute_create_table(
                &s,
                &json!({
                    "table_name": format!("alias_t{}", i),
                    "fields": [{"name": "v", "field_type": ft}]
                }),
                None,
            );
            assert!(resp.is_ok(), "别名 {ft} 应接受");
        }
        // 大小写不敏感
        let r = execute_create_table(
            &s,
            &json!({"table_name": "alias_up", "fields": [{"name": "v", "field_type": "I64"}]}),
            None,
        );
        assert!(r.is_ok(), "大写类型名接受");
    }

    #[test]
    fn create_table_unknown_type_rejected() {
        let s = storage();
        let err = execute_create_table(
            &s,
            &json!({"table_name": "bad_t", "fields": [{"name": "v", "field_type": "uuid"}]}),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown field_type"), "{err}");
    }

    #[test]
    fn create_table_missing_parts_rejected() {
        let s = storage();
        // 缺 table_name / 缺 fields / 字段缺 name / 缺 field_type
        for args in [
            json!({"fields": []}),
            json!({"table_name": "x"}),
            json!({"table_name": "x", "fields": [{"field_type": "i64"}]}),
            json!({"table_name": "x", "fields": [{"name": "v"}]}),
        ] {
            assert!(execute_create_table(&s, &args, None).is_err(), "{args} 应拒");
        }
    }

    #[test]
    fn create_table_with_relation_roundtrip() {
        let s = storage();
        // 先建 target 表，再建带 relation 的源表（key 必须是已声明字段）
        let _ = execute_create_table(
            &s,
            &json!({"table_name": "tgt", "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]}),
            None,
        );
        let resp = execute_create_table(
            &s,
            &json!({
                "table_name": "src",
                "fields": [
                    {"name": "id", "field_type": "i64", "primary_key": true},
                    {"name": "tgt_id", "field_type": "i64"}
                ],
                "relations": [
                    {"target_table": "tgt", "key": "tgt_id", "target_key": "id", "access": "explicit"}
                ]
            }),
            None,
        );
        assert!(resp.is_ok(), "{:?}", resp.err());
    }

    #[test]
    fn create_table_relation_key_must_be_declared() {
        let s = storage();
        let err = execute_create_table(
            &s,
            &json!({
                "table_name": "src2",
                "fields": [{"name": "id", "field_type": "i64", "primary_key": true}],
                "relations": [
                    {"target_table": "tgt", "key": "ghost_field", "target_key": "id"}
                ]
            }),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not a declared field"), "{err}");
    }

    #[test]
    fn create_table_relation_bad_access_rejected() {
        let s = storage();
        let err = execute_create_table(
            &s,
            &json!({
                "table_name": "src3",
                "fields": [{"name": "id", "field_type": "i64"}, {"name": "k", "field_type": "i64"}],
                "relations": [
                    {"target_table": "t", "key": "k", "target_key": "id", "access": "whenever"}
                ]
            }),
            None,
        )
        .unwrap_err();
        assert!(err.to_string().contains("auto|explicit|private"), "{err}");
    }

    #[test]
    fn list_tables_and_get_stats_shape() {
        let s = storage();
        let resp = execute_list_tables(&s).unwrap();
        assert_eq!(resp.status, "success");
        let stats = execute_get_stats(&s).unwrap();
        assert_eq!(stats.status, "success");
        let d = serde_json::to_string(&stats.data).unwrap();
        assert!(d.contains("table_count"), "{d}");
    }
}
