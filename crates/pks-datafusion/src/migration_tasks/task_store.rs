use super::*;
/// 构造 `__migration_tasks` 系统表的 EntityDef。
pub fn migration_tasks_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_MIGRATION_TASKS.into(),
        fields: vec![
            FieldDef {
                name: "task_id".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "source".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "target".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "write_mode".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "condition".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "rows_processed".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "total_rows".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "rows_skipped".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "last_offset".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "batch_size".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "parallelism".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "buffer_mb".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "memory_limit_mb".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "index_strategy".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "enable_compression".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "enable_vectorized_write".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "enable_encryption".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "enable_checksum".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "started_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "completed_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "error_message".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 `__migration_tasks` 表存在（幂等）。
pub fn ensure_migration_tasks_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_MIGRATION_TASKS) {
        Ok(rows) => {
            // 迁移旧 key（字节求和 → SipHash），幂等
            use crate::datafusion::mapping_engine::stable_str_key;
            for row in &rows {
                let task_id = row
                    .field_names
                    .iter()
                    .zip(row.values.iter())
                    .find(|(k, _)| k.as_str() == "task_id")
                    .and_then(|(_, v)| v.as_str())
                    .unwrap_or_default();
                let new_key = stable_str_key(task_id);
                if row.key != new_key {
                    let map: HashMap<String, serde_json::Value> = row
                        .field_names
                        .iter()
                        .zip(row.values.iter())
                        .map(|(k, v)| (k.clone(), compact_to_json(v)))
                        .collect();
                    storage.insert(SYS_MIGRATION_TASKS, new_key, map)?;
                    storage.delete(SYS_MIGRATION_TASKS, row.key)?;
                }
            }
            Ok(())
        }
        Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => {
            db.create_table(migration_tasks_entity_def())
        }
        Err(e) => Err(e),
    }
}

/// 一次性把 `__migration_tasks` 中旧 key（字节求和）迁移到 `stable_str_key`（SipHash）。
/// 将 `__migration_versions` 表的旧 key（wrapping_add hash）迁移到 SipHash（stable_str_key）。
pub(crate) fn migrate_version_keys(db: &PksDb) -> PksResult<()> {
    use crate::datafusion::mapping_engine::stable_str_key;
    let storage = db.storage();
    for row in storage.scan(SYS_MIGRATION_VERSIONS)? {
        let version_id = row
            .field_names
            .iter()
            .zip(row.values.iter())
            .find(|(k, _)| k.as_str() == "version_id")
            .and_then(|(_, v)| v.as_str())
            .unwrap_or_default();
        let new_key = stable_str_key(version_id);
        if row.key != new_key {
            let map: HashMap<String, serde_json::Value> = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .map(|(k, v)| (k.clone(), compact_to_json(v)))
                .collect();
            storage.insert(SYS_MIGRATION_VERSIONS, new_key, map)?;
            storage.delete(SYS_MIGRATION_VERSIONS, row.key)?;
        }
    }
    Ok(())
}

/// CompactValue → serde_json::Value 转换（迁移 key 时重建 HashMap<String, Value>）。
pub(crate) fn compact_to_json(v: &crate::storage::pks_backend::CompactValue) -> serde_json::Value {
    use crate::storage::pks_backend::CompactValue;
    match v {
        CompactValue::Null => serde_json::Value::Null,
        CompactValue::Bool(b) => serde_json::json!(b),
        CompactValue::I64(i) => serde_json::json!(i),
        CompactValue::F64(f) => serde_json::json!(f),
        CompactValue::String(s) => serde_json::json!(s),
        CompactValue::SmallStr(s) => serde_json::json!(s.as_str()),
        other => serde_json::json!(other.to_string()),
    }
}

