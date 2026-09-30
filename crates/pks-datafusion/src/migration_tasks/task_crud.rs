use super::*;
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
                "startup recovery: running -> paused (orphan before process restart)"
            ),
            Err(e) => tracing::warn!(%task_id, error = %e, "failed to recover orphan task"),
        }
    }
    if n > 0 {
        tracing::info!(recovered = n, "orphan task recovery finished");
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
pub(crate) fn task_key(task_id: &str) -> i64 {
    crate::datafusion::mapping_engine::stable_str_key(task_id)
}

pub(crate) fn task_to_values(task: &MigrationTask) -> std::collections::HashMap<String, serde_json::Value> {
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

pub(crate) fn values_to_task(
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

pub(crate) fn row_to_map(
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

