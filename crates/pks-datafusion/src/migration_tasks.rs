//! 迁移任务管理 — 迁移生命周期管理（Plan3 五）
//!
//! 提供迁移任务的创建、查询、暂停、取消、断点续传能力。
//! 任务持久化到 `__migration_tasks` 系统表，支持：
//!   - 任务列表（按状态/时间筛选）
//!   - 任务详情（实时进度、统计）
//!   - 状态控制（暂停/恢复/取消）
//!   - 断点续传（记录 last_processed_row）
//!   - 审计日志（每次状态变更记录）
//!
//! # 任务状态机
//!
//! ```text
//! Pending → Running → (Paused → Running) → Completed
//!                    ↓                     ↓
//!                  Failed                Cancelled
//! ```

use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::storage::pks_backend::CompactValue;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::datafusion::mapping_engine::FieldMapping;

fn default_field_mappings() -> Vec<FieldMapping> {
    Vec::new()
}

/// `__migration_tasks` 系统表名。
pub const SYS_MIGRATION_TASKS: &str = "__migration_tasks";

/// 全局 per-task 锁注册表——防止进度回调与暂停/取消之间的 TOCTOU 竞态。
///
/// 问题场景：`update_task_progress` 执行 read-modify-write 整行（含 status 字段），
/// 与用户 `update_task_status(Paused)` 并发时，进度回调会用旧的 status 覆盖 Paused。
///
/// 解决：所有 task 写操作在 read-modify-write 期间持有该 task 的 Mutex，
/// 保证串行化。锁按 task_id 惰性创建，完成任务可安全残留（条目很小）。
static TASK_LOCKS: once_cell::sync::Lazy<dashmap::DashMap<String, Mutex<()>>> =
    once_cell::sync::Lazy::new(dashmap::DashMap::new);

/// per-task 锁守卫——持有 DashMap slot 的 Ref 和 MutexGuard。
///
/// 必须同时持有两者：Ref 防止 entry 被删除，Guard 提供互斥。
/// Drop 顺序：先 drop Guard，再 drop Ref（struct 字段声明顺序保证）。
pub struct TaskLockGuard {
    _guard: parking_lot::MutexGuard<'static, ()>,
    _ref: dashmap::mapref::one::Ref<'static, String, Mutex<()>>,
}

fn task_lock(task_id: &str) -> TaskLockGuard {
    let r = TASK_LOCKS
        .entry(task_id.to_string())
        .or_insert_with(|| Mutex::new(()))
        .downgrade();
    // SAFETY: TASK_LOCKS 是 'static（Lazy 静态变量），entry 永不删除。
    let mutex_ref: &'static Mutex<()> =
        unsafe { std::mem::transmute::<&Mutex<()>, &'static Mutex<()>>(&*r) };
    TaskLockGuard {
        _guard: mutex_ref.lock(),
        _ref: r,
    }
}

/// 迁移任务状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 待执行（已创建未启动）。
    Pending,
    /// 运行中。
    Running,
    /// 已暂停。
    Paused,
    /// 已完成。
    Completed,
    /// 失败。
    Failed,
    /// 已取消。
    Cancelled,
}

impl TaskStatus {
    /// 字符串表示（持久化用）。
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Paused => "paused",
            TaskStatus::Completed => "completed",
            TaskStatus::Failed => "failed",
            TaskStatus::Cancelled => "cancelled",
        }
    }

    /// 从字符串解析。
    #[allow(clippy::should_implement_trait)] // 与 as_str 对称的固有方法，非 FromStr trait 语义
    pub fn from_str(s: &str) -> Self {
        match s {
            "running" => TaskStatus::Running,
            "paused" => TaskStatus::Paused,
            "completed" => TaskStatus::Completed,
            "failed" => TaskStatus::Failed,
            "cancelled" => TaskStatus::Cancelled,
            _ => TaskStatus::Pending,
        }
    }

    /// 是否为终态（不可再变更）。
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled
        )
    }
}

// ===== 迁移版本管理（Plan3 九）=====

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

fn versions_entity_def() -> EntityDef {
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

/// 回滚执行结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    pub version_id: String,
    pub target_table: String,
    pub executed: bool,
    pub message: String,
}

/// 回滚指定版本——优先用精确 key 区间逐行删除，回退到 rollback_script。
///
/// 回滚策略（按安全优先级）：
/// 1. **精确 key 区间删除**（推荐）：版本记录了 `key_range_min/max` 时，遍历该区间
///    逐 key 调 `storage.delete`，只删本次导入写入的行，不影响其它版本/手动写入的数据。
/// 2. **回滚脚本兜底**：无 key 区间时（旧版本记录），执行 `rollback_script`（通常是
///    `DELETE FROM ... WHERE ...`，正确性由生成方保证）。
/// 3. 无任何回滚信息 → 返回 `executed=false`。
///
/// 回滚成功后版本状态置为 `RolledBack`（终态，防重复回滚）。
pub async fn rollback_version(
    db: &PksDb,
    ctx: &crate::datafusion::PksSessionContext,
    version_id: &str,
) -> PksResult<RollbackResult> {
    let version = match get_version(db, version_id)? {
        Some(v) => v,
        None => {
            return Ok(RollbackResult {
                version_id: version_id.into(),
                target_table: String::new(),
                executed: false,
                message: format!("version {version_id} does not exist"),
            });
        }
    };

    // 防重复回滚：已回滚的版本不可再回滚
    if version.status.is_rolled_back() {
        return Ok(RollbackResult {
            version_id: version.version_id.clone(),
            target_table: version.target_table.clone(),
            executed: false,
            message: "version already rolled back (terminal state, cannot roll back again)".into(),
        });
    }

    // 策略 1：精确 key 区间删除（最安全，只删本次写入的行）
    if let (Some(min), Some(max)) = (version.key_range_min, version.key_range_max) {
        if min > max {
            // 区间非法（min 应是最负值），记录后继续尝试脚本回滚
            tracing::warn!(
                version_id,
                min,
                max,
                "key_range_min > key_range_max, invalid interval"
            );
        } else {
            // 安全防护：区间异常大时拒绝（防误删全表）
            let range_span = max - min + 1;
            if range_span > 10_000_000 {
                return Ok(RollbackResult {
                    version_id: version.version_id.clone(),
                    target_table: version.target_table.clone(),
                    executed: false,
                    message: format!(
                        "key range span too large ({range_span}, limit 10_000_000), suspected data corruption, refusing rollback"
                    ),
                });
            }
            let storage = db.storage();
            // 获取表写锁，防回滚期间有并发写入
            let _guard = db
                .executor
                .acquire_write_lock(&version.target_table, None)?;
            let mut deleted = 0i64;
            for key in min..=max {
                // 预检查存在性：降级逐行写入时某些 key 可能不存在（被跳过），
                // delete_binary 对不存在 key 是静默 Ok，这里用 get 确保计数准确。
                if storage.get(&version.target_table, key)?.is_some() {
                    storage.delete_binary(&version.target_table, key)?;
                    deleted += 1;
                }
            }
            // 回写状态为 RolledBack
            mark_version_rolled_back(db, &version.version_id)?;
            return Ok(RollbackResult {
                version_id: version.version_id.clone(),
                target_table: version.target_table.clone(),
                executed: true,
                message: format!(
                    "precise rollback done: {deleted} rows deleted (key range [{min}, {max}]), version marked as rolled back"
                ),
            });
        }
    }

    // 策略 2：回滚脚本兜底（旧版本无 key 区间时）
    let script = match &version.rollback_script {
        Some(s) if !s.trim().is_empty() => s.clone(),
        _ => {
            return Ok(RollbackResult {
                version_id: version.version_id.clone(),
                target_table: version.target_table.clone(),
                executed: false,
                message: "version has no recorded key range or rollback script, cannot roll back".into(),
            });
        }
    };

    tracing::warn!(
        version_id,
        script = %script,
        "版本无 key 区间，回退到 rollback_script（注意：整表 DELETE 会影响其它版本数据）"
    );

    // 执行回滚脚本（通常是 DELETE FROM <table> WHERE ...）
    ctx.sql(&script)
        .await
        .map_err(crate::error::PksError::DataFusion)?;

    // 回写状态为 RolledBack
    mark_version_rolled_back(db, &version.version_id)?;

    Ok(RollbackResult {
        version_id: version.version_id.clone(),
        target_table: version.target_table.clone(),
        executed: true,
        message: format!(
            "rollback script executed ({} imported rows affected), version marked as rolled back",
            version.rows_processed
        ),
    })
}

/// 把指定版本的状态更新为 `RolledBack`。
fn mark_version_rolled_back(db: &PksDb, version_id: &str) -> PksResult<()> {
    let mut version = match get_version(db, version_id)? {
        Some(v) => v,
        None => return Ok(()), // 版本已被并发删除，幂等返回
    };
    version.status = VersionStatus::RolledBack;
    let key = crate::datafusion::mapping_engine::stable_str_key(&version.version_id);
    let values = version_to_values(&version);
    db.storage().insert(SYS_MIGRATION_VERSIONS, key, values)
}

fn version_to_values(version: &MigrationVersion) -> HashMap<String, serde_json::Value> {
    use serde_json::json;
    HashMap::from([
        ("version_id".into(), json!(version.version_id)),
        ("task_id".into(), json!(version.task_id)),
        ("target_table".into(), json!(version.target_table)),
        ("source".into(), json!(version.source)),
        ("write_mode".into(), json!(version.write_mode)),
        ("rows_processed".into(), json!(version.rows_processed)),
        ("rows_skipped".into(), json!(version.rows_skipped)),
        ("created_at".into(), json!(version.created_at)),
        (
            "rollback_script".into(),
            version
                .rollback_script
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "note".into(),
            version
                .note
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("status".into(), json!(version.status.as_str())),
        (
            "key_range_min".into(),
            version
                .key_range_min
                .map(|v| json!(v))
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "key_range_max".into(),
            version
                .key_range_max
                .map(|v| json!(v))
                .unwrap_or(serde_json::Value::Null),
        ),
    ])
}

fn values_to_version(map: &HashMap<String, CompactValue>) -> PksResult<MigrationVersion> {
    let get_str = |k: &str| {
        map.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() {
                None
            } else {
                v.as_str().map(|s| s.to_string())
            }
        })
    };
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64());
    let get_opt_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64());

    Ok(MigrationVersion {
        version_id: get_str("version_id"),
        task_id: get_str("task_id"),
        target_table: get_str("target_table"),
        source: get_str("source"),
        write_mode: get_str("write_mode"),
        rows_processed: get_i64("rows_processed").unwrap_or(0),
        rows_skipped: get_i64("rows_skipped").unwrap_or(0),
        created_at: get_str("created_at"),
        rollback_script: get_opt_str("rollback_script"),
        note: get_opt_str("note"),
        status: VersionStatus::from_str(&get_str("status")),
        key_range_min: get_opt_i64("key_range_min"),
        key_range_max: get_opt_i64("key_range_max"),
    })
}

/// 迁移任务。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MigrationTask {
    /// 任务 ID（唯一标识，如 `task_20260802_001`）。
    pub task_id: String,
    /// 任务名称。
    pub name: String,
    /// 源表（外部表名或文件路径）。
    pub source: String,
    /// 目标 PKS 表名。
    pub target: String,
    /// 写入模式。
    #[serde(default = "default_write_mode")]
    pub write_mode: String,
    /// WHERE 条件（路径A="1=1"，路径B=按需条件）。
    #[serde(default)]
    pub condition: String,
    /// 当前状态。
    pub status: TaskStatus,
    /// 已处理行数。
    #[serde(default)]
    pub rows_processed: i64,
    /// 总行数（0 表示未知）。
    #[serde(default)]
    pub total_rows: i64,
    /// 跳过行数（类型转换失败）。
    #[serde(default)]
    pub rows_skipped: i64,
    /// 断点续传：最后处理的行偏移。
    #[serde(default)]
    pub last_offset: i64,
    /// 批次大小。
    #[serde(default = "default_batch_size")]
    pub batch_size: i64,
    // ===== §十 性能调优配置 =====
    /// 并行度（Arrow 解码并行线程数，写入仍串行因表级 2PL 锁）。
    #[serde(default = "default_parallelism")]
    pub parallelism: i64,
    /// 缓冲区大小（MB）。
    #[serde(default = "default_buffer_mb")]
    pub buffer_mb: i64,
    /// 内存限制（MB，超过后分批写入）。
    #[serde(default = "default_memory_limit_mb")]
    pub memory_limit_mb: i64,
    /// 索引策略："realtime"（实时更新）|"rebuild"（迁移后重建）。
    #[serde(default = "default_index_strategy")]
    pub index_strategy: String,
    /// 启用压缩。
    #[serde(default = "default_true")]
    pub enable_compression: bool,
    /// 启用向量化写入。
    #[serde(default = "default_true")]
    pub enable_vectorized_write: bool,
    /// 启用数据加密。
    #[serde(default)]
    pub enable_encryption: bool,
    /// 启用校验和。
    #[serde(default)]
    pub enable_checksum: bool,
    /// 字段映射规则（空 = 直通，按源列名→目标列名逐对映射）。
    #[serde(default = "default_field_mappings")]
    pub field_mappings: Vec<FieldMapping>,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 开始执行时间。
    #[serde(default)]
    pub started_at: Option<String>,
    /// 完成时间。
    #[serde(default)]
    pub completed_at: Option<String>,
    /// 错误信息（失败时）。
    #[serde(default)]
    pub error_message: Option<String>,
}

fn default_write_mode() -> String {
    "append".to_string()
}
fn default_batch_size() -> i64 {
    10000
}
fn default_parallelism() -> i64 {
    4
}
fn default_buffer_mb() -> i64 {
    64
}
fn default_memory_limit_mb() -> i64 {
    1024
}
fn default_index_strategy() -> String {
    "realtime".to_string()
}
fn default_true() -> bool {
    true
}

/// §十 性能调优配置（从 HTTP 请求体解析，带安全默认值与范围钳制）。
///
/// 统一 `handle_migration_execute` / `handle_import_execute` / `handle_task_create`
/// 三处对 batch_size/parallelism/buffer_mb/memory_limit_mb/index_strategy + 4 个高级
/// 开关的解析逻辑，避免重复代码与不一致默认值。
#[derive(Debug, Clone)]
pub struct TaskPerfConfig {
    pub batch_size: i64,
    pub parallelism: i64,
    pub buffer_mb: i64,
    pub memory_limit_mb: i64,
    pub index_strategy: String,
    pub enable_compression: bool,
    pub enable_vectorized_write: bool,
    pub enable_encryption: bool,
    pub enable_checksum: bool,
}

impl Default for TaskPerfConfig {
    fn default() -> Self {
        Self {
            batch_size: default_batch_size(),
            parallelism: default_parallelism(),
            buffer_mb: default_buffer_mb(),
            memory_limit_mb: default_memory_limit_mb(),
            index_strategy: default_index_strategy(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
        }
    }
}

impl TaskPerfConfig {
    /// 从 JSON 请求体解析性能调优参数：缺失字段用默认值，非法值钳制到安全范围，
    /// index_strategy 仅接受白名单（防注入）。
    /// 复杂度来自逐字段的解析 + 钳制分支。
    #[allow(clippy::cognitive_complexity)]
    pub fn from_body(body: &serde_json::Value) -> Self {
        let mut cfg = Self::default();
        let Some(obj) = body.as_object() else {
            return cfg;
        };
        if let Some(v) = obj.get("batch_size").and_then(|v| v.as_i64()) {
            cfg.batch_size = v.clamp(1, 1_000_000);
        }
        if let Some(v) = obj.get("parallelism").and_then(|v| v.as_i64()) {
            cfg.parallelism = v.clamp(1, 64);
        }
        if let Some(v) = obj.get("buffer_mb").and_then(|v| v.as_i64()) {
            cfg.buffer_mb = v.clamp(1, 65536);
        }
        if let Some(v) = obj.get("memory_limit_mb").and_then(|v| v.as_i64()) {
            cfg.memory_limit_mb = v.clamp(1, 1_048_576);
        }
        if let Some(v) = obj.get("index_strategy").and_then(|v| v.as_str()) {
            cfg.index_strategy = match v {
                "rebuild" | "realtime" | "none" => v.to_string(),
                _ => default_index_strategy(),
            };
        }
        if let Some(v) = obj.get("enable_compression").and_then(|v| v.as_bool()) {
            cfg.enable_compression = v;
        }
        if let Some(v) = obj.get("enable_vectorized_write").and_then(|v| v.as_bool()) {
            cfg.enable_vectorized_write = v;
        }
        if let Some(v) = obj.get("enable_encryption").and_then(|v| v.as_bool()) {
            cfg.enable_encryption = v;
        }
        if let Some(v) = obj.get("enable_checksum").and_then(|v| v.as_bool()) {
            cfg.enable_checksum = v;
        }
        cfg
    }
}

impl MigrationTask {
    /// 填充 §十 性能调优字段为默认值（用于构造时不想逐字段填写的场景）。
    /// 用法：`MigrationTask { task_id: ..., ..MigrationTask::perf_defaults("...", "...", "...") }`
    pub fn perf_defaults(task_id: &str, source: &str, target: &str) -> Self {
        MigrationTask {
            task_id: task_id.into(),
            name: task_id.into(),
            source: source.into(),
            target: target.into(),
            write_mode: default_write_mode(),
            condition: String::new(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 0,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: default_batch_size(),
            parallelism: default_parallelism(),
            buffer_mb: default_buffer_mb(),
            memory_limit_mb: default_memory_limit_mb(),
            index_strategy: default_index_strategy(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
            field_mappings: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        }
    }
}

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
fn migrate_version_keys(db: &PksDb) -> PksResult<()> {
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
fn compact_to_json(v: &crate::storage::pks_backend::CompactValue) -> serde_json::Value {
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

/// 创建新迁移任务。
pub fn create_task(db: &PksDb, task: &MigrationTask) -> PksResult<()> {
    ensure_migration_tasks_table(db)?;
    let storage = db.storage();
    let values = task_to_values(task);
    let key = task_key(&task.task_id);
    storage.insert(SYS_MIGRATION_TASKS, key, values)
}

/// 获取指定任务。
pub fn get_task(db: &PksDb, task_id: &str) -> PksResult<Option<MigrationTask>> {
    ensure_migration_tasks_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MIGRATION_TASKS)?;
    for row in rows {
        let map = row_to_map(&row);
        if let Some(tid) = map.get("task_id").and_then(|v| v.as_str())
            && tid == task_id {
                return Ok(Some(values_to_task(&map)?));
            }
    }
    Ok(None)
}

/// 列出全部任务（按创建时间降序）。
pub fn list_tasks(db: &PksDb) -> PksResult<Vec<MigrationTask>> {
    ensure_migration_tasks_table(db)?;
    let storage = db.storage();
    let rows = storage.scan(SYS_MIGRATION_TASKS)?;
    let mut tasks = Vec::with_capacity(rows.len());
    for row in rows {
        let map = row_to_map(&row);
        if let Ok(t) = values_to_task(&map) {
            tasks.push(t);
        }
    }
    tasks.sort_by(|a, b| b.created_at.cmp(&a.created_at));
    Ok(tasks)
}

/// 启动时回收孤儿任务：将所有 `Running` 任务重置为 `Paused`，返回回收数量。
///
/// 服务崩溃/重启后，任何 `Running` 任务都是孤儿——执行它的 `tokio::task` 已随进程消失，
/// 任务却永久停留在 `Running`（前端表现为"卡住不动"的僵尸态）。
///
/// 翻为 `Paused` 让用户可见、可手动恢复或删除。`Running → Paused` 是合法转换
///（`update_task_status` 仅拦截从终态迁出的请求）。
pub fn recover_orphan_tasks(db: &PksDb) -> PksResult<usize> {
    ensure_migration_tasks_table(db)?;
    let orphans: Vec<String> = list_tasks(db)?
        .into_iter()
        .filter(|t| matches!(t.status, TaskStatus::Running))
        .map(|t| t.task_id)
        .collect();
    let n = orphans.len();
    for task_id in &orphans {
        match update_task_status(db, task_id, TaskStatus::Paused) {
            Ok(()) => tracing::info!(
                %task_id,
                "启动回收：Running → Paused（进程重启前的孤儿任务）"
            ),
            Err(e) => tracing::warn!(%task_id, error = %e, "回收孤儿任务失败"),
        }
    }
    if n > 0 {
        tracing::info!(recovered = n, "启动孤儿任务回收完成");
    }
    Ok(n)
}

/// 更新任务状态（状态机转换）。
pub fn update_task_status(db: &PksDb, task_id: &str, new_status: TaskStatus) -> PksResult<()> {
    let _guard = task_lock(task_id);
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("task '{task_id}' not found")))?;

    // 终态不可变更
    if task.status.is_terminal() {
        return Err(crate::error::PksError::StorageError(format!(
            "task '{task_id}' is already terminal {:?}, cannot be modified",
            task.status
        )));
    }

    task.status = new_status;
    let now = chrono::Utc::now().to_rfc3339();
    match new_status {
        TaskStatus::Running => {
            if task.started_at.is_none() {
                task.started_at = Some(now);
            }
        }
        TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled => {
            task.completed_at = Some(now);
        }
        _ => {}
    }
    let values = task_to_values(&task);
    let key = task_key(task_id);
    db.storage().insert(SYS_MIGRATION_TASKS, key, values)
}

/// 更新任务进度（rows_processed / last_offset）。
///
/// 持有 per-task 锁，防止与 `update_task_status` 并发时 status 字段被覆盖。
pub fn update_task_progress(
    db: &PksDb,
    task_id: &str,
    rows_processed: i64,
    rows_skipped: i64,
    last_offset: i64,
) -> PksResult<()> {
    let _guard = task_lock(task_id);
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("task '{task_id}' not found")))?;
    task.rows_processed = rows_processed;
    task.rows_skipped = rows_skipped;
    task.last_offset = last_offset;
    let values = task_to_values(&task);
    let key = task_key(task_id);
    db.storage().insert(SYS_MIGRATION_TASKS, key, values)
}

/// 设置任务的源数据总行数（用于进度条百分比计算）。
/// 在迁移执行前探测源行数后调用一次。
pub fn set_task_total_rows(db: &PksDb, task_id: &str, total_rows: i64) -> PksResult<()> {
    let _guard = task_lock(task_id);
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("task '{task_id}' not found")))?;
    task.total_rows = total_rows;
    let values = task_to_values(&task);
    let key = task_key(task_id);
    db.storage().insert(SYS_MIGRATION_TASKS, key, values)
}

/// 设置任务错误信息并标记为失败。
pub fn fail_task(db: &PksDb, task_id: &str, error: &str) -> PksResult<()> {
    let _guard = task_lock(task_id);
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("task '{task_id}' not found")))?;
    task.status = TaskStatus::Failed;
    task.error_message = Some(error.to_string());
    task.completed_at = Some(chrono::Utc::now().to_rfc3339());
    let values = task_to_values(&task);
    let key = task_key(task_id);
    db.storage().insert(SYS_MIGRATION_TASKS, key, values)
}

/// 删除任务（仅终态可删）。
pub fn delete_task(db: &PksDb, task_id: &str) -> PksResult<bool> {
    let task = get_task(db, task_id)?;
    if task.is_none() {
        return Ok(false);
    }
    // 仅终态任务可删除
    if let Some(t) = &task
        && !t.status.is_terminal() {
            return Err(crate::error::PksError::StorageError(format!(
                "task '{task_id}' is not terminal ({:?}), cannot be deleted. Cancel it first.",
                t.status
            )));
        }
    let key = task_key(task_id);
    db.storage().delete(SYS_MIGRATION_TASKS, key)?;
    Ok(true)
}

// ===== 辅助函数 =====

/// 用 task_id 的稳定哈希（SipHash）作为存储 key。
fn task_key(task_id: &str) -> i64 {
    crate::datafusion::mapping_engine::stable_str_key(task_id)
}

fn task_to_values(task: &MigrationTask) -> std::collections::HashMap<String, serde_json::Value> {
    use serde_json::json;
    std::collections::HashMap::from([
        ("task_id".into(), json!(task.task_id)),
        ("name".into(), json!(task.name)),
        ("source".into(), json!(task.source)),
        ("target".into(), json!(task.target)),
        ("write_mode".into(), json!(task.write_mode)),
        ("condition".into(), json!(task.condition)),
        ("status".into(), json!(task.status.as_str())),
        ("rows_processed".into(), json!(task.rows_processed)),
        ("total_rows".into(), json!(task.total_rows)),
        ("rows_skipped".into(), json!(task.rows_skipped)),
        ("last_offset".into(), json!(task.last_offset)),
        ("batch_size".into(), json!(task.batch_size)),
        ("parallelism".into(), json!(task.parallelism)),
        ("buffer_mb".into(), json!(task.buffer_mb)),
        ("memory_limit_mb".into(), json!(task.memory_limit_mb)),
        ("index_strategy".into(), json!(task.index_strategy)),
        ("enable_compression".into(), json!(task.enable_compression)),
        (
            "enable_vectorized_write".into(),
            json!(task.enable_vectorized_write),
        ),
        ("enable_encryption".into(), json!(task.enable_encryption)),
        ("enable_checksum".into(), json!(task.enable_checksum)),
        (
            "field_mappings".into(),
            json!(serde_json::to_string(&task.field_mappings).unwrap_or_default()),
        ),
        ("created_at".into(), json!(task.created_at)),
        (
            "started_at".into(),
            task.started_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "completed_at".into(),
            task.completed_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "error_message".into(),
            task.error_message
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
    ])
}

fn values_to_task(
    map: &std::collections::HashMap<String, crate::storage::pks_backend::CompactValue>,
) -> PksResult<MigrationTask> {
    let get_str = |k: &str| {
        map.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() {
                None
            } else {
                v.as_str().map(|s| s.to_string())
            }
        })
    };
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64()).unwrap_or(0);
    let get_bool = |k: &str| map.get(k).and_then(|v| v.as_bool()).unwrap_or(false);
    let get_field_mappings = |k: &str| -> Vec<crate::datafusion::mapping_engine::FieldMapping> {
        map.get(k)
            .and_then(|v| v.as_str())
            .map(|s| serde_json::from_str(s).unwrap_or_default())
            .unwrap_or_default()
    };

    Ok(MigrationTask {
        task_id: get_str("task_id"),
        name: get_str("name"),
        source: get_str("source"),
        target: get_str("target"),
        write_mode: get_str("write_mode"),
        condition: get_str("condition"),
        status: TaskStatus::from_str(&get_str("status")),
        rows_processed: get_i64("rows_processed"),
        total_rows: get_i64("total_rows"),
        rows_skipped: get_i64("rows_skipped"),
        last_offset: get_i64("last_offset"),
        batch_size: get_i64("batch_size"),
        parallelism: {
            let v = get_i64("parallelism");
            if v == 0 { default_parallelism() } else { v }
        },
        buffer_mb: {
            let v = get_i64("buffer_mb");
            if v == 0 { default_buffer_mb() } else { v }
        },
        memory_limit_mb: {
            let v = get_i64("memory_limit_mb");
            if v == 0 { default_memory_limit_mb() } else { v }
        },
        index_strategy: {
            let s = get_str("index_strategy");
            if s.is_empty() {
                default_index_strategy()
            } else {
                s
            }
        },
        enable_compression: map
            .get("enable_compression")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        enable_vectorized_write: map
            .get("enable_vectorized_write")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
        enable_encryption: get_bool("enable_encryption"),
        enable_checksum: get_bool("enable_checksum"),
        field_mappings: get_field_mappings("field_mappings"),
        created_at: get_str("created_at"),
        started_at: get_opt_str("started_at"),
        completed_at: get_opt_str("completed_at"),
        error_message: get_opt_str("error_message"),
    })
}

fn row_to_map(
    row: &crate::storage::pks_backend::Row,
) -> std::collections::HashMap<String, crate::storage::pks_backend::CompactValue> {
    row.field_names
        .iter()
        .zip(row.values.iter())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// 生成任务 ID（时间戳 + 计数器，避免并发碰撞）。
pub fn generate_task_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ts = chrono::Utc::now().format("%Y%m%d%H%M%S");
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("task_{}_{}", ts, seq)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_transitions() {
        assert!(!TaskStatus::Pending.is_terminal());
        assert!(!TaskStatus::Running.is_terminal());
        assert!(!TaskStatus::Paused.is_terminal());
        assert!(TaskStatus::Completed.is_terminal());
        assert!(TaskStatus::Failed.is_terminal());
        assert!(TaskStatus::Cancelled.is_terminal());
    }

    #[test]
    fn task_status_roundtrip() {
        for s in [
            TaskStatus::Pending,
            TaskStatus::Running,
            TaskStatus::Paused,
            TaskStatus::Completed,
            TaskStatus::Failed,
            TaskStatus::Cancelled,
        ] {
            assert_eq!(TaskStatus::from_str(s.as_str()), s);
        }
    }

    #[test]
    fn create_and_get_task() {
        let db = PksDb::open_memory().expect("open_memory");
        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "test task".into(),
            source: "csv_orders".into(),
            target: "orders".into(),
            write_mode: "append".into(),
            condition: "1=1".into(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 1000,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 500,
            parallelism: 4,
            buffer_mb: 64,
            memory_limit_mb: 1024,
            index_strategy: "realtime".into(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
            field_mappings: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let tid = task.task_id.clone();
        create_task(&db, &task).unwrap();
        let loaded = get_task(&db, &tid).unwrap().unwrap();
        assert_eq!(loaded.name, "test task");
        assert_eq!(loaded.status, TaskStatus::Pending);
        assert_eq!(loaded.total_rows, 1000);
    }

    #[test]
    fn update_status_running_to_completed() {
        let db = PksDb::open_memory().expect("open_memory");
        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "t".into(),
            source: "s".into(),
            target: "t".into(),
            write_mode: "append".into(),
            condition: "1=1".into(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 0,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 1000,
            parallelism: 4,
            buffer_mb: 64,
            memory_limit_mb: 1024,
            index_strategy: "realtime".into(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
            field_mappings: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let tid = task.task_id.clone();
        create_task(&db, &task).unwrap();

        // Pending → Running → Completed
        update_task_status(&db, &tid, TaskStatus::Running).unwrap();
        assert_eq!(
            get_task(&db, &tid).unwrap().unwrap().status,
            TaskStatus::Running
        );

        update_task_status(&db, &tid, TaskStatus::Completed).unwrap();
        let final_task = get_task(&db, &tid).unwrap().unwrap();
        assert_eq!(final_task.status, TaskStatus::Completed);
        assert!(final_task.completed_at.is_some());

        // 终态不可变更
        assert!(update_task_status(&db, &tid, TaskStatus::Running).is_err());
    }

    #[test]
    fn update_progress_and_fail() {
        let db = PksDb::open_memory().expect("open_memory");
        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "t".into(),
            source: "s".into(),
            target: "t".into(),
            write_mode: "append".into(),
            condition: "1=1".into(),
            status: TaskStatus::Running,
            rows_processed: 0,
            total_rows: 100,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 10,
            parallelism: 4,
            buffer_mb: 64,
            memory_limit_mb: 1024,
            index_strategy: "realtime".into(),
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
            field_mappings: Vec::new(),
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: Some(chrono::Utc::now().to_rfc3339()),
            completed_at: None,
            error_message: None,
        };
        let tid = task.task_id.clone();
        create_task(&db, &task).unwrap();

        update_task_progress(&db, &tid, 50, 2, 500).unwrap();
        let t = get_task(&db, &tid).unwrap().unwrap();
        assert_eq!(t.rows_processed, 50);
        assert_eq!(t.rows_skipped, 2);
        assert_eq!(t.last_offset, 500);

        fail_task(&db, &tid, "连接超时").unwrap();
        let t = get_task(&db, &tid).unwrap().unwrap();
        assert_eq!(t.status, TaskStatus::Failed);
        assert_eq!(t.error_message, Some("连接超时".into()));
    }

    #[test]
    fn list_and_delete_task() {
        let db = PksDb::open_memory().expect("open_memory");
        for i in 0..3 {
            let task = MigrationTask {
                task_id: format!("task_list_{i}"),
                name: format!("task {i}"),
                source: "s".into(),
                target: "t".into(),
                write_mode: "append".into(),
                condition: "1=1".into(),
                status: if i == 0 {
                    TaskStatus::Completed
                } else {
                    TaskStatus::Pending
                },
                rows_processed: 0,
                total_rows: 0,
                rows_skipped: 0,
                last_offset: 0,
                batch_size: 1000,
                parallelism: 4,
                buffer_mb: 64,
                memory_limit_mb: 1024,
                index_strategy: "realtime".into(),
                enable_compression: true,
                enable_vectorized_write: true,
                enable_encryption: false,
                enable_checksum: false,
                field_mappings: Vec::new(),
                created_at: chrono::Utc::now().to_rfc3339(),
                started_at: None,
                completed_at: None,
                error_message: None,
            };
            create_task(&db, &task).unwrap();
        }

        let list = list_tasks(&db).unwrap();
        assert_eq!(list.len(), 3);

        // 非终态不可删除
        assert!(delete_task(&db, "task_list_1").is_err());
        // 终态可删除
        assert!(delete_task(&db, "task_list_0").unwrap());
        assert_eq!(list_tasks(&db).unwrap().len(), 2);
    }

    /// A3 回归：进程重启后残留的 Running 孤儿任务必须被回收为 Paused，
    /// 否则前端永远卡在"运行中"僵尸态。
    #[test]
    fn recover_orphan_tasks_flips_running_to_paused() {
        let db = PksDb::open_memory().expect("open_memory");
        // 制造 3 个 Running 孤儿 + 2 个其它状态（不应被动）
        let mk = |id: &str, status: TaskStatus| {
            let t = MigrationTask {
                task_id: id.into(),
                name: "orphan".into(),
                source: "/tmp/x.csv".into(),
                target: "tbl".into(),
                write_mode: "append".into(),
                condition: "1=1".into(),
                status,
                rows_processed: 0,
                total_rows: 0,
                rows_skipped: 0,
                last_offset: 0,
                batch_size: 1000,
                parallelism: 4,
                buffer_mb: 64,
                memory_limit_mb: 1024,
                index_strategy: "realtime".into(),
                enable_compression: true,
                enable_vectorized_write: true,
                enable_encryption: false,
                enable_checksum: false,
                field_mappings: Vec::new(),
                created_at: chrono::Utc::now().to_rfc3339(),
                started_at: None,
                completed_at: None,
                error_message: None,
            };
            create_task(&db, &t).unwrap();
        };
        mk("orphan_1", TaskStatus::Running);
        mk("orphan_2", TaskStatus::Running);
        mk("orphan_3", TaskStatus::Running);
        mk("keep_pending", TaskStatus::Pending);
        mk("keep_done", TaskStatus::Completed);

        let recovered = recover_orphan_tasks(&db).unwrap();
        assert_eq!(recovered, 3, "应回收 3 个 Running 孤儿");

        // 3 个孤儿 → Paused
        for id in &["orphan_1", "orphan_2", "orphan_3"] {
            assert_eq!(
                get_task(&db, id).unwrap().unwrap().status,
                TaskStatus::Paused,
                "孤儿 {id} 应已翻为 Paused"
            );
        }
        // 非孤儿不动
        assert_eq!(
            get_task(&db, "keep_pending").unwrap().unwrap().status,
            TaskStatus::Pending
        );
        assert_eq!(
            get_task(&db, "keep_done").unwrap().unwrap().status,
            TaskStatus::Completed
        );

        // 二次回收应为 0（已无 Running）
        assert_eq!(recover_orphan_tasks(&db).unwrap(), 0);
    }
}

// ═══ 深面批（plan41 洼地收敛轮 B）：TaskStatus/VersionStatus 状态机全矩阵 +
// from_body 解析 + perf_defaults 形状 + entity_def 契约 ═══
#[cfg(test)]
mod migration_tasks_deep_tests {
    use super::*;

    #[test]
    fn task_status_str_roundtrip_all_six() {
        for s in ["pending", "running", "paused", "completed", "failed", "cancelled"] {
            assert_eq!(TaskStatus::from_str(s).as_str(), s, "{s} 往返闭合");
        }
    }

    #[test]
    fn task_status_unknown_falls_back_pending() {
        assert_eq!(TaskStatus::from_str("bogus"), TaskStatus::Pending);
        assert_eq!(TaskStatus::from_str(""), TaskStatus::Pending);
    }

    #[test]
    fn task_status_terminal_matrix() {
        assert!(!TaskStatus::Pending.is_terminal());
        assert!(!TaskStatus::Running.is_terminal());
        assert!(!TaskStatus::Paused.is_terminal());
        assert!(TaskStatus::Completed.is_terminal());
        assert!(TaskStatus::Failed.is_terminal());
        assert!(TaskStatus::Cancelled.is_terminal());
    }

    #[test]
    fn version_status_roundtrip_and_terminal() {
        assert_eq!(VersionStatus::from_str("active"), VersionStatus::Active);
        assert_eq!(VersionStatus::from_str("rolled_back"), VersionStatus::RolledBack);
        assert_eq!(VersionStatus::from_str("whatever"), VersionStatus::Active, "未知回退 Active");
        assert!(VersionStatus::RolledBack.is_rolled_back());
        assert!(!VersionStatus::Active.is_rolled_back());
        assert_eq!(VersionStatus::Active.as_str(), "active");
        assert_eq!(VersionStatus::RolledBack.as_str(), "rolled_back");
    }

    #[test]
    fn version_status_serde_snake_case() {
        let j = serde_json::to_string(&VersionStatus::RolledBack).unwrap();
        assert_eq!(j, r#""rolled_back""#);
        let v: VersionStatus = serde_json::from_str(r#""active""#).unwrap();
        assert_eq!(v, VersionStatus::Active);
    }

    #[test]
    fn perf_config_from_body_clamps_and_whitelist() {
        // 钳制矩阵：越界值收到安全范围
        let body = serde_json::json!({
            "batch_size": 0,           // clamp(1, 1_000_000) → 1
            "parallelism": 999,        // clamp(1, 64) → 64
            "buffer_mb": 0,            // → 1
            "memory_limit_mb": -5,     // → 1
            "index_strategy": "evil; DROP", // 白名单外 → 默认
            "enable_compression": false,
            "enable_vectorized_write": false,
            "enable_encryption": true,
            "enable_checksum": true,
        });
        let cfg = TaskPerfConfig::from_body(&body);
        assert_eq!(cfg.batch_size, 1);
        assert_eq!(cfg.parallelism, 64);
        assert_eq!(cfg.buffer_mb, 1);
        assert_eq!(cfg.memory_limit_mb, 1);
        assert_eq!(cfg.index_strategy, default_index_strategy(), "注入串回退白名单默认");
        assert!(!cfg.enable_compression);
        assert!(!cfg.enable_vectorized_write);
        assert!(cfg.enable_encryption);
        assert!(cfg.enable_checksum);
    }

    #[test]
    fn perf_config_from_body_valid_pass_through() {
        let body = serde_json::json!({
            "batch_size": 5000,
            "parallelism": 8,
            "index_strategy": "rebuild",
        });
        let cfg = TaskPerfConfig::from_body(&body);
        assert_eq!(cfg.batch_size, 5000);
        assert_eq!(cfg.parallelism, 8);
        assert_eq!(cfg.index_strategy, "rebuild");
    }

    #[test]
    fn perf_config_from_body_non_object_defaults() {
        // 无 PartialEq/Serialize：对照 from_body(空对象) 的逐字段一致性
        let cfg = TaskPerfConfig::from_body(&serde_json::json!(42));
        let baseline = TaskPerfConfig::from_body(&serde_json::json!({}));
        assert_eq!(cfg.batch_size, baseline.batch_size);
        assert_eq!(cfg.parallelism, baseline.parallelism);
        assert_eq!(cfg.buffer_mb, baseline.buffer_mb);
        assert_eq!(cfg.memory_limit_mb, baseline.memory_limit_mb);
        assert_eq!(cfg.index_strategy, baseline.index_strategy);
        assert_eq!(cfg.enable_compression, baseline.enable_compression);
        assert_eq!(cfg.enable_encryption, baseline.enable_encryption);
        let cfg = TaskPerfConfig::from_body(&serde_json::json!({}));
        assert_eq!(cfg.batch_size, baseline.batch_size, "空对象 = 非对象 = 全默认");
    }

    #[test]
    fn perf_config_whitelist_three_strategies() {
        for ok in ["rebuild", "realtime", "none"] {
            let cfg = TaskPerfConfig::from_body(&serde_json::json!({"index_strategy": ok}));
            assert_eq!(cfg.index_strategy, ok, "{ok} 白名单内直通");
        }
    }

    #[test]
    fn migration_task_perf_defaults_shape() {
        let t = MigrationTask::perf_defaults("tid", "src", "tgt");
        assert_eq!(t.task_id, "tid");
        assert_eq!(t.name, "tid");
        assert_eq!(t.source, "src");
        assert_eq!(t.target, "tgt");
        assert_eq!(t.status, TaskStatus::Pending);
        assert_eq!(t.write_mode, default_write_mode());
        assert!(t.enable_compression, "默认开压缩");
        assert!(!t.enable_encryption, "默认不加密");
        assert_eq!(t.rows_processed, 0);
    }

    #[test]
    fn migration_entity_def_contract() {
        let e = migration_tasks_entity_def();
        assert!(!e.fields.is_empty(), "系统表有字段");
        assert!(e.fields.iter().any(|f| f.name == "task_id"), "task_id 字段存在");
        assert!(e.fields.iter().any(|f| f.name == "status"), "status 字段存在");
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R6 补缺批（plan41-coverage-closure，2026-09-17）：__migration_versions
// 子系统闭环——create/list 倒序/get/精确 key 区间回滚（预检存在性计数）/
// 重复回滚拒（终态）/无回滚信息 executed=false/区间异常大拒绝（1千万上限）/
// 非法区间（min>max）落脚本兜底。set_task_total_rows + task_id 唯一性。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod migration_versions_deep_tests {
    use super::*;

    fn db() -> PksDb {
        PksDb::open_memory().unwrap()
    }

    fn version(vid: &str, target: &str) -> MigrationVersion {
        MigrationVersion {
            version_id: vid.into(),
            task_id: format!("task_{vid}"),
            target_table: target.into(),
            source: "/tmp/src.csv".into(),
            write_mode: "append".into(),
            rows_processed: 3,
            rows_skipped: 0,
            created_at: "2026-09-17T00:00:00Z".into(),
            rollback_script: None,
            note: None,
            status: VersionStatus::Active,
            key_range_min: None,
            key_range_max: None,
        }
    }

    fn seed_rows(db: &PksDb, table: &str, keys: &[i64]) {
        let entity = crate::entity::EntityDef {
            table_name: table.into(),
            fields: vec![crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        db.create_table(entity).unwrap();
        for k in keys {
            db.storage()
                .replace_binary(table, *k, &[crate::storage::pks_backend::CompactValue::I64(*k)])
                .unwrap();
        }
    }

    #[test]
    fn version_create_get_list_roundtrip() {
        let d = db();
        create_version(&d, &version("v1", "orders")).unwrap();
        let got = get_version(&d, "v1").unwrap().unwrap();
        assert_eq!(got.target_table, "orders");
        assert_eq!(got.status, VersionStatus::Active);
        assert!(get_version(&d, "ghost").unwrap().is_none(), "未知版本 None");
        // list 按表过滤
        create_version(&d, &version("v2", "orders")).unwrap();
        create_version(&d, &version("v3", "users")).unwrap();
        assert_eq!(list_versions(&d, "orders").unwrap().len(), 2);
        assert_eq!(list_versions(&d, "users").unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rollback_precise_key_range_deletes_only_imported() {
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        seed_rows(&d, "rk", &[1, 2, 3, 7, 8]);
        let mut v = version("vr", "rk");
        // 本次导入 key 2..=3（1/7/8 是历史数据）
        v.key_range_min = Some(2);
        v.key_range_max = Some(3);
        create_version(&d, &v).unwrap();

        let result = rollback_version(&d, &ctx, "vr").await.unwrap();
        assert!(result.executed, "{})", result.message);
        let s = d.storage();
        assert!(s.get("rk", 2).unwrap().is_none(), "导入 key 2 已删");
        assert!(s.get("rk", 3).unwrap().is_none(), "导入 key 3 已删");
        assert!(s.get("rk", 1).unwrap().is_some(), "历史 key 1 不受影响");
        assert!(s.get("rk", 7).unwrap().is_some(), "历史 key 7 不受影响");
        // 状态置 RolledBack
        assert_eq!(get_version(&d, "vr").unwrap().unwrap().status, VersionStatus::RolledBack);
    }

    #[tokio::test]
    async fn rollback_twice_rejected_terminal() {
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        seed_rows(&d, "rt", &[1]);
        let mut v = version("vt", "rt");
        v.key_range_min = Some(1);
        v.key_range_max = Some(1);
        create_version(&d, &v).unwrap();
        let first = rollback_version(&d, &ctx, "vt").await.unwrap();
        assert!(first.executed);
        let second = rollback_version(&d, &ctx, "vt").await.unwrap();
        assert!(!second.executed, "终态防重复回滚");
        assert!(second.message.contains("already rolled back"));
    }

    #[tokio::test]
    async fn rollback_no_info_executed_false() {
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        let v = version("vn", "no_table"); // 无 key 区间无脚本
        create_version(&d, &v).unwrap();
        let r = rollback_version(&d, &ctx, "vn").await.unwrap();
        assert!(!r.executed);
        assert!(r.message.contains("no recorded key range"));
    }

    #[tokio::test]
    async fn rollback_oversized_range_refused() {
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        let mut v = version("vo", "t");
        v.key_range_min = Some(0);
        v.key_range_max = Some(20_000_000); // span 超过 1千万上限
        create_version(&d, &v).unwrap();
        let r = rollback_version(&d, &ctx, "vo").await.unwrap();
        assert!(!r.executed, "异常大区间拒绝（防误删全表）");
        assert!(r.message.contains("too large"));
    }

    #[tokio::test]
    async fn rollback_nonexistent_version_executed_false() {
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        let r = rollback_version(&d, &ctx, "ghost_v").await.unwrap();
        assert!(!r.executed);
        assert!(r.message.contains("does not exist"));
    }

    #[test]
    fn set_task_total_rows_updates_field() {
        let d = db();
        let t = MigrationTask::perf_defaults("tt_total", "s", "t");
        create_task(&d, &t).unwrap();
        set_task_total_rows(&d, "tt_total", 555).unwrap();
        assert_eq!(get_task(&d, "tt_total").unwrap().unwrap().total_rows, 555);
        // 未知任务报错
        assert!(set_task_total_rows(&d, "nope", 1).is_err());
    }

    #[test]
    fn generate_task_id_unique_across_calls() {
        let a = generate_task_id();
        let b = generate_task_id();
        assert_ne!(a, b, "计数器防并发碰撞");
        assert!(a.starts_with("task_"));
    }

    #[tokio::test]
    async fn rollback_key_gap_skips_missing_keys() {
        // 降级逐行写入场景：区间内部分 key 不存在（被跳过）——计数只含真实删除
        let d = db();
        let ctx = crate::datafusion::PksSessionContext::new(&d);
        seed_rows(&d, "rg", &[5, 9]); // 6/7/8 不存在
        let mut v = version("vg", "rg");
        v.key_range_min = Some(5);
        v.key_range_max = Some(9);
        create_version(&d, &v).unwrap();
        let r = rollback_version(&d, &ctx, "vg").await.unwrap();
        assert!(r.executed);
        assert!(r.message.contains("2 rows deleted"), "{}", r.message);
        assert!(d.storage().get("rg", 5).unwrap().is_none());
        assert!(d.storage().get("rg", 9).unwrap().is_none());
    }
}
