use super::*;
/// `__migration_versions` 系统表名。
pub const SYS_MIGRATION_VERSIONS: &str = "__migration_versions";

/// 迁移版本状态。
///
/// 状态机：`Active` →（回滚）→ `RolledBack`（终态，不可再变更）。
/// 已回滚的版本再次回滚会被拒绝（防止重复删除）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VersionStatus {
    /// 活跃（导入完成，可回滚）。
    #[default]
    Active,
    /// 已回滚（回滚执行过的终态）。
    RolledBack,
}

impl VersionStatus {
    /// 字符串表示（持久化用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            VersionStatus::Active => "active",
            VersionStatus::RolledBack => "rolled_back",
        }
    }

    /// 从字符串解析（未知值回退为 Active）。
    #[allow(clippy::should_implement_trait)] // 与 as_str 对称的固有方法，非 FromStr trait 语义
    pub fn from_str(s: &str) -> Self {
        match s {
            "rolled_back" => VersionStatus::RolledBack,
            _ => VersionStatus::Active,
        }
    }

    /// 是否已回滚（终态）。
    pub fn is_rolled_back(&self) -> bool {
        matches!(self, VersionStatus::RolledBack)
    }
}

/// 迁移版本记录（每次成功导入生成一条）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationVersion {
    /// 版本 ID（如 `ver_20260803_001`）。
    pub version_id: String,
    /// 关联任务 ID。
    pub task_id: String,
    /// 目标表名。
    pub target_table: String,
    /// 源路径。
    pub source: String,
    /// 写入模式。
    pub write_mode: String,
    /// 处理行数。
    pub rows_processed: i64,
    /// 跳过行数。
    pub rows_skipped: i64,
    /// 版本时间（RFC3339）。
    pub created_at: String,
    /// 回滚脚本（可选，用于精确 key 区间不可用时的兜底回滚）。
    pub rollback_script: Option<String>,
    /// 备注。
    pub note: Option<String>,
    /// 版本状态（Active / RolledBack）。
    #[serde(default)]
    pub status: VersionStatus,
    /// 本次写入的自增主键区间下界（最负值）。精确回滚按此区间逐 key 删除。
    #[serde(default)]
    pub key_range_min: Option<i64>,
    /// 本次写入的自增主键区间上界（最接近 0 的值）。
    #[serde(default)]
    pub key_range_max: Option<i64>,
}

pub(crate) fn versions_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_MIGRATION_VERSIONS.into(),
        fields: vec![
            FieldDef {
                name: "version_id".into(),
                field_type: FieldType::String,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "task_id".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "target_table".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "source".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "write_mode".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "rows_processed".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "rows_skipped".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "created_at".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "rollback_script".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "note".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "key_range_min".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "key_range_max".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 确保 `__migration_versions` 表存在（含旧 key 迁移到 SipHash）。
pub fn ensure_versions_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_MIGRATION_VERSIONS) {
        Ok(_) => {
            migrate_version_keys(db)?;
            Ok(())
        }
        Err(e) if crate::datafusion::mapping_engine::is_table_missing(&e) => {
            db.create_table(versions_entity_def())
        }
        Err(e) => Err(e),
    }
}

/// 创建版本记录。
pub fn create_version(db: &PksDb, version: &MigrationVersion) -> PksResult<()> {
    ensure_versions_table(db)?;
    let values = version_to_values(version);
    let key = crate::datafusion::mapping_engine::stable_str_key(&version.version_id);
    db.storage().insert(SYS_MIGRATION_VERSIONS, key, values)
}

/// 列出某表的所有版本（按时间倒序）。
pub fn list_versions(db: &PksDb, target_table: &str) -> PksResult<Vec<MigrationVersion>> {
    ensure_versions_table(db)?;
    let storage = db.storage();
    let mut versions = Vec::new();
    for row in storage.scan(SYS_MIGRATION_VERSIONS)? {
        let map = row_to_map(&row);
        if let Ok(v) = values_to_version(&map)
            && v.target_table == target_table {
                versions.push(v);
            }
    }
    versions.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(versions)
}

/// 获取指定版本。
pub fn get_version(db: &PksDb, version_id: &str) -> PksResult<Option<MigrationVersion>> {
    ensure_versions_table(db)?;
    let storage = db.storage();
    for row in storage.scan(SYS_MIGRATION_VERSIONS)? {
        let map = row_to_map(&row);
        if map.get("version_id").and_then(|v| v.as_str()) == Some(version_id) {
            return Ok(Some(values_to_version(&map)?));
        }
    }
    Ok(None)
}

