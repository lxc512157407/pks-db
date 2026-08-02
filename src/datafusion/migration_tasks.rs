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

use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::engine::PksDb;
use crate::storage::pks_backend::CompactValue;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// `__migration_tasks` 系统表名。
pub const SYS_MIGRATION_TASKS: &str = "__migration_tasks";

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
        matches!(self, TaskStatus::Completed | TaskStatus::Failed | TaskStatus::Cancelled)
    }
}

// ===== 迁移版本管理（Plan3 九）=====

/// `__migration_versions` 系统表名。
pub const SYS_MIGRATION_VERSIONS: &str = "__migration_versions";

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
    /// 回滚脚本（可选，用于回滚该版本）。
    pub rollback_script: Option<String>,
    /// 备注。
    pub note: Option<String>,
}

fn versions_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_MIGRATION_VERSIONS.into(),
        fields: vec![
            FieldDef { name: "version_id".into(), field_type: FieldType::String, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "task_id".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "target_table".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "source".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "write_mode".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "rows_processed".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "rows_skipped".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "created_at".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "rollback_script".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "note".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 确保 `__migration_versions` 表存在。
pub fn ensure_versions_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_MIGRATION_VERSIONS) {
        Ok(_) => Ok(()),
        Err(crate::error::PksError::TableNotFound(_)) => db.create_table(versions_entity_def()),
        Err(e) => Err(e),
    }
}

/// 创建版本记录。
pub fn create_version(db: &PksDb, version: &MigrationVersion) -> PksResult<()> {
    ensure_versions_table(db)?;
    let values = version_to_values(version);
    let key = hash_str(&version.version_id);
    db.storage().insert(SYS_MIGRATION_VERSIONS, key, values)
}

/// 列出某表的所有版本（按时间倒序）。
pub fn list_versions(db: &PksDb, target_table: &str) -> PksResult<Vec<MigrationVersion>> {
    ensure_versions_table(db)?;
    let storage = db.storage();
    let mut versions = Vec::new();
    for row in storage.scan(SYS_MIGRATION_VERSIONS)? {
        let map = row_to_map(&row);
        if let Ok(v) = values_to_version(&map) {
            if v.target_table == target_table {
                versions.push(v);
            }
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
        ("rollback_script".into(), version.rollback_script.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null)),
        ("note".into(), version.note.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null)),
    ])
}

fn values_to_version(map: &HashMap<String, CompactValue>) -> PksResult<MigrationVersion> {
    let get_str = |k: &str| map.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() { None } else { v.as_str().map(|s| s.to_string()) }
        })
    };
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

    Ok(MigrationVersion {
        version_id: get_str("version_id"),
        task_id: get_str("task_id"),
        target_table: get_str("target_table"),
        source: get_str("source"),
        write_mode: get_str("write_mode"),
        rows_processed: get_i64("rows_processed"),
        rows_skipped: get_i64("rows_skipped"),
        created_at: get_str("created_at"),
        rollback_script: get_opt_str("rollback_script"),
        note: get_opt_str("note"),
    })
}

fn hash_str(s: &str) -> i64 {
    s.bytes().map(|b| b as i64).fold(0i64, |a, b| a.wrapping_add(b))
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

/// 构造 `__migration_tasks` 系统表的 EntityDef。
pub fn migration_tasks_entity_def() -> EntityDef {
    EntityDef {
        table_name: SYS_MIGRATION_TASKS.into(),
        fields: vec![
            FieldDef { name: "task_id".into(), field_type: FieldType::String, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "source".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "target".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "write_mode".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "condition".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "status".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "rows_processed".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "total_rows".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "rows_skipped".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "last_offset".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "batch_size".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "created_at".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "started_at".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "completed_at".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "error_message".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

/// 确保 `__migration_tasks` 表存在（幂等）。
pub fn ensure_migration_tasks_table(db: &PksDb) -> PksResult<()> {
    let storage = db.storage();
    match storage.scan(SYS_MIGRATION_TASKS) {
        Ok(_) => Ok(()),
        Err(crate::error::PksError::TableNotFound(_)) => {
            db.create_table(migration_tasks_entity_def())
        }
        Err(e) => Err(e),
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
        if let Some(tid) = map.get("task_id").and_then(|v| v.as_str()) {
            if tid == task_id {
                return Ok(Some(values_to_task(&map)?));
            }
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

/// 更新任务状态（状态机转换）。
pub fn update_task_status(
    db: &PksDb,
    task_id: &str,
    new_status: TaskStatus,
) -> PksResult<()> {
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("任务 '{task_id}' 不存在")))?;

    // 终态不可变更
    if task.status.is_terminal() {
        return Err(crate::error::PksError::StorageError(format!(
            "任务 '{task_id}' 已是终态 {:?}，不可变更",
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
pub fn update_task_progress(
    db: &PksDb,
    task_id: &str,
    rows_processed: i64,
    rows_skipped: i64,
    last_offset: i64,
) -> PksResult<()> {
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("任务 '{task_id}' 不存在")))?;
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
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("任务 '{task_id}' 不存在")))?;
    task.total_rows = total_rows;
    let values = task_to_values(&task);
    let key = task_key(task_id);
    db.storage().insert(SYS_MIGRATION_TASKS, key, values)
}

/// 设置任务错误信息并标记为失败。
pub fn fail_task(db: &PksDb, task_id: &str, error: &str) -> PksResult<()> {
    let mut task = get_task(db, task_id)?
        .ok_or_else(|| crate::error::PksError::StorageError(format!("任务 '{task_id}' 不存在")))?;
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
    if let Some(t) = &task {
        if !t.status.is_terminal() {
            return Err(crate::error::PksError::StorageError(format!(
                "任务 '{task_id}' 非终态（{:?}），不可删除。请先取消。",
                t.status
            )));
        }
    }
    let key = task_key(task_id);
    db.storage().delete(SYS_MIGRATION_TASKS, key)?;
    Ok(true)
}

// ===== 辅助函数 =====

fn task_key(task_id: &str) -> i64 {
    task_id.bytes().map(|b| b as i64).fold(0i64, |a, b| a.wrapping_add(b))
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
        ("created_at".into(), json!(task.created_at)),
        ("started_at".into(), task.started_at.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null)),
        ("completed_at".into(), task.completed_at.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null)),
        ("error_message".into(), task.error_message.clone().map(serde_json::Value::String).unwrap_or(serde_json::Value::Null)),
    ])
}

fn values_to_task(map: &std::collections::HashMap<String, crate::storage::pks_backend::CompactValue>) -> PksResult<MigrationTask> {
    let get_str = |k: &str| map.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let get_opt_str = |k: &str| {
        map.get(k).and_then(|v| {
            if v.is_null() { None } else { v.as_str().map(|s| s.to_string()) }
        })
    };
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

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
        created_at: get_str("created_at"),
        started_at: get_opt_str("started_at"),
        completed_at: get_opt_str("completed_at"),
        error_message: get_opt_str("error_message"),
    })
}

fn row_to_map(row: &crate::storage::pks_backend::Row) -> std::collections::HashMap<String, crate::storage::pks_backend::CompactValue> {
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
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let tid = task.task_id.clone();
        create_task(&db, &task).unwrap();

        // Pending → Running → Completed
        update_task_status(&db, &tid, TaskStatus::Running).unwrap();
        assert_eq!(get_task(&db, &tid).unwrap().unwrap().status, TaskStatus::Running);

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
                status: if i == 0 { TaskStatus::Completed } else { TaskStatus::Pending },
                rows_processed: 0,
                total_rows: 0,
                rows_skipped: 0,
                last_offset: 0,
                batch_size: 1000,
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
}
