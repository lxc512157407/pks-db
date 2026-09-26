use super::*;
/// 构造 `__migration_schedules` 系统表的 EntityDef。
pub fn schedules_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_MIGRATION_SCHEDULES.into(),
        fields: vec![
            FieldDef {
                name: "rule_id".into(),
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
                name: "cron".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "source".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "format".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "target_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "write_mode".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "enabled".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "last_run_at".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "incremental".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
            FieldDef {
                name: "timestamp_field".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "last_sync_time".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "max_retries".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "retry_backoff_secs".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "notify_url".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 `__migration_schedules` 表存在（幂等）。
pub fn ensure_schedules_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_MIGRATION_SCHEDULES) {
        Ok(_) => Ok(()),
        // 存储层对缺失表可能返回 StorageError("namespace not found") 而非
        // TableNotFound（migration_tasks 同款），两种形态都按"表缺失 → 可创建"
        Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => {
            db.create_table(schedules_entity_def())
        }
        Err(e) => Err(e),
    }
}

// ===== CRUD =====

