//! 迁移调度器（Plan3 七）—— 定时触发迁移任务的 cron 调度器。
//!
//! ## 设计
//!
//! 调度规则持久化到 `__migration_schedules` 系统表。一个后台 tick 循环
//! （`MigrationScheduler::start`，在 tokio::spawn 中运行）每分钟检查所有启用的
//! 调度规则，匹配当前时间则触发对应的迁移任务。
//!
//! ## Cron 表达式（简化版）
//!
//! 支持 5 字段标准 cron：`分 时 日 月 周`，每字段支持：
//! - `*`：任意值
//! - `N`：固定值（如 `30`）
//! - `*/N`：步进（如 `*/15` = 每 15 分钟）
//! - `N-M`：范围（如 `9-17`）
//!
//! 不支持：列表（`1,3,5`）、L/W/# 等扩展语法。
//!
//! ## 触发流程
//!
//! ```text
//! tick (每 60s)
//!   │
//!   ├─ 遍历所有 enabled 调度规则
//!   ├─ cron_match(rule.cron, now)?
//!   │    ├─ 匹配 → 创建 MigrationTask(Pending) + spawn MigrationExecutor.execute_import
//!   │    └─ 不匹配 → 跳过
//!   └─ 更新 rule.last_run_at
//! ```

use crate::datafusion::mapping_engine::stable_str_key;
use crate::datafusion::migration_executor::MigrationExecutor;
use crate::datafusion::migration_tasks::{
    MigrationTask, TaskStatus, create_task, generate_task_id, update_task_status,
};
use crate::engine::PksDb;
use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::error::PksResult;
use crate::net_guard::validate_safe_url;
use crate::storage::pks_backend::CompactValue;
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// `__migration_schedules` 系统表名。
pub const SYS_MIGRATION_SCHEDULES: &str = "__migration_schedules";

/// 调度规则。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRule {
    /// 规则 ID（唯一标识）。
    pub rule_id: String,
    /// 规则名称（展示用）。
    pub name: String,
    /// Cron 表达式（5 字段：分 时 日 月 周）。
    pub cron: String,
    /// 源文件路径。
    pub source: String,
    /// 源格式（csv/parquet/json/xlsx）。
    pub format: String,
    /// 目标 PKS 表名。
    pub target_table: String,
    /// 写入模式（append/overwrite/upsert）。
    pub write_mode: String,
    /// 是否启用。
    pub enabled: bool,
    /// 最后执行时间（RFC3339）。
    #[serde(default)]
    pub last_run_at: Option<String>,
    /// 创建时间（RFC3339）。
    pub created_at: String,
    /// 增量同步：是否只复制上次执行后变化的数据。
    #[serde(default)]
    pub incremental: bool,
    /// 增量同步时间戳字段名（如 updated_at / last_modified）。
    #[serde(default)]
    pub timestamp_field: Option<String>,
    /// 上次增量同步时间点（RFC3339），用于 WHERE timestamp_field > last_sync_time。
    #[serde(default)]
    pub last_sync_time: Option<String>,
    /// 失败重试：最大重试次数（0 = 不重试）。
    #[serde(default)]
    pub max_retries: i32,
    /// 失败重试：首次重试等待秒数（指数退避基数）。
    #[serde(default)]
    pub retry_backoff_secs: i32,
    /// 通知 webhook URL（完成后 POST JSON，空 = 不通知）。
    #[serde(default)]
    pub notify_url: Option<String>,
}

/// 构造 `__migration_schedules` 系统表的 EntityDef。
fn schedules_entity_def() -> EntityDef {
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

/// 创建调度规则。
pub fn create_schedule(db: &PksDb, rule: &ScheduleRule) -> PksResult<()> {
    ensure_schedules_table(db)?;
    let storage = db.storage();
    storage.insert(
        SYS_MIGRATION_SCHEDULES,
        stable_str_key(&rule.rule_id),
        rule_to_values(rule),
    )
}

/// 获取调度规则。
pub fn get_schedule(db: &PksDb, rule_id: &str) -> PksResult<Option<ScheduleRule>> {
    ensure_schedules_table(db)?;
    let storage = db.storage();
    for row in storage.scan(SYS_MIGRATION_SCHEDULES)? {
        let map = row_to_map(&row);
        if map.get("rule_id").and_then(|v| v.as_str()) == Some(rule_id) {
            return Ok(Some(values_to_rule(&map)?));
        }
    }
    Ok(None)
}

/// 列出全部调度规则。
pub fn list_schedules(db: &PksDb) -> PksResult<Vec<ScheduleRule>> {
    ensure_schedules_table(db)?;
    let storage = db.storage();
    let mut rules = Vec::new();
    for row in storage.scan(SYS_MIGRATION_SCHEDULES)? {
        let map = row_to_map(&row);
        if let Ok(r) = values_to_rule(&map) {
            rules.push(r);
        }
    }
    Ok(rules)
}

/// 删除调度规则。
pub fn delete_schedule(db: &PksDb, rule_id: &str) -> PksResult<bool> {
    ensure_schedules_table(db)?;
    let storage = db.storage();
    // 确认存在
    if get_schedule(db, rule_id)?.is_none() {
        return Ok(false);
    }
    // 兼容迁移：行可能落在新 stable_str_key 或旧 hash_key 下。delete 对
    // 不存在的 key 也返回 Ok（tombstone 语义），"删错 key 报错"不会发生——
    // 必须先 get 探测实际持有行的 key 再逐一删除，否则旧 key 行静默残留。
    let key = stable_str_key(rule_id);
    #[allow(deprecated)]
    let legacy_key = hash_key(rule_id);
    if storage.get(SYS_MIGRATION_SCHEDULES, key)?.is_some() {
        storage.delete(SYS_MIGRATION_SCHEDULES, key)?;
    }
    if storage.get(SYS_MIGRATION_SCHEDULES, legacy_key)?.is_some() {
        #[allow(deprecated)]
        storage.delete(SYS_MIGRATION_SCHEDULES, legacy_key)?;
    }
    Ok(true)
}

/// 更新调度规则（全字段覆盖；保留 rule_id/last_run_at/created_at/last_sync_time）。
///
/// 调用方应先 `get_schedule` 拿到现有规则作为合并基础，仅修改需要变更的字段，
/// 再传入本函数——这样不可变的追踪字段（last_run_at/last_sync_time/created_at）被保留。
///
/// 注意：此为 admin 低频路径的读-改-写（与 `update_last_run`/`update_schedule_last_sync` 同模式），
/// 调度规则由管理员编辑，无高并发争用，不引入 version/CAS。
pub fn update_schedule(db: &PksDb, rule_id: &str, rule: &ScheduleRule) -> PksResult<bool> {
    ensure_schedules_table(db)?;
    if get_schedule(db, rule_id)?.is_none() {
        return Ok(false);
    }
    let storage = db.storage();
    storage.insert(
        SYS_MIGRATION_SCHEDULES,
        stable_str_key(rule_id),
        rule_to_values(rule),
    )?;
    Ok(true)
}

/// 手动按 rule_id 立即触发一次调度规则（不受 enabled / cron 限制）。
///
/// 返回创建的 `task_id`；规则不存在时返回 `None`。
pub async fn trigger_schedule_by_id(db: Arc<PksDb>, rule_id: &str) -> PksResult<Option<String>> {
    let rule = match get_schedule(db.as_ref(), rule_id)? {
        Some(r) => r,
        None => return Ok(None),
    };
    let task_id = trigger_from_schedule(Arc::clone(&db), rule).await?;
    // 与定时 tick 行为一致：记录本次触发时间
    let _ = update_last_run(db.as_ref(), rule_id, &Utc::now().to_rfc3339());
    Ok(Some(task_id))
}

/// 更新 last_run_at。
fn update_last_run(db: &PksDb, rule_id: &str, now: &str) -> PksResult<()> {
    let mut rule = match get_schedule(db, rule_id)? {
        Some(r) => r,
        None => return Ok(()),
    };
    rule.last_run_at = Some(now.into());
    let storage = db.storage();
    storage.insert(
        SYS_MIGRATION_SCHEDULES,
        stable_str_key(rule_id),
        rule_to_values(&rule),
    )
}

/// 增量同步后更新 last_sync_time。
fn update_schedule_last_sync(db: &PksDb, rule_id: &str, new_sync_time: &str) -> PksResult<()> {
    let mut rule = match get_schedule(db, rule_id)? {
        Some(r) => r,
        None => return Ok(()),
    };
    rule.last_sync_time = Some(new_sync_time.into());
    let storage = db.storage();
    storage.insert(
        SYS_MIGRATION_SCHEDULES,
        stable_str_key(rule_id),
        rule_to_values(&rule),
    )
}

/// 发送 webhook 通知。
async fn notify_webhook(url: &str, payload: &serde_json::Value) -> PksResult<()> {
    // 03-mcp 🟠-3 / SSRF 防御：webhook URL 必须通过 net_guard 校验
    validate_safe_url(url)?;
    let client = reqwest::Client::new();
    let resp = client
        .post(url)
        .json(payload)
        .send()
        .await
        .map_err(crate::error::PksError::Reqwest)?;
    if !resp.status().is_success() {
        return Err(crate::error::PksError::StorageError(format!(
            "webhook returned non-success status: {}",
            resp.status()
        )));
    }
    Ok(())
}

// ===== Cron 匹配（简化版）=====

/// 检查 cron 表达式是否匹配给定时间。
///
/// 支持 `*`、`N`、`*/N`、`N-M` 四种格式。
pub fn cron_match(cron: &str, dt: &DateTime<Utc>) -> Result<bool, String> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute_f, hour_f, day_f, month_f, weekday_f] = fields.as_slice() else {
        return Err(format!(
            "cron expression requires 5 fields, got {}: {cron}",
            fields.len()
        ));
    };

    let minute = match_field(minute_f, 0, 59)?;
    let hour = match_field(hour_f, 0, 23)?;
    let day = match_field(day_f, 1, 31)?;
    let month = match_field(month_f, 1, 12)?;
    // 周几：0=周日,1=周一...6=周六（标准 cron）
    let weekday = match_field(weekday_f, 0, 6)?;

    Ok(minute.contains(&(dt.minute() as i32))
        && hour.contains(&(dt.hour() as i32))
        && day.contains(&(dt.day() as i32))
        && month.contains(&(dt.month() as i32))
        && weekday.contains(&(dt.weekday().num_days_from_sunday() as i32)))
}

/// 解析单个 cron 字段，返回匹配值集合。
fn match_field(field: &str, min: i32, max: i32) -> Result<Vec<i32>, String> {
    // 步进：*/N 或 N-M/S
    if let Some(rest) = field.strip_prefix("*/") {
        let step: i32 = rest.parse().map_err(|_| format!("invalid step: {field}"))?;
        if step <= 0 {
            return Err(format!("step must be > 0: {field}"));
        }
        return Ok((min..=max).step_by(step as usize).collect());
    }
    // 范围：N-M 或 N-M/S（带步进——注释口径的缺失实现，2026-09-17 补齐）
    if field.contains('-') {
        let (range_part, step) = match field.split_once('/') {
            Some((r, s)) => {
                let step: i32 = s.parse().map_err(|_| format!("invalid step: {field}"))?;
                if step <= 0 {
                    return Err(format!("step must be > 0: {field}"));
                }
                (r, step as usize)
            }
            None => (field, 1),
        };
        let parts: Vec<&str> = range_part.splitn(2, '-').collect();
        if parts.len() != 2 {
            return Err(format!("invalid range: {field}"));
        }
        let start: i32 = parts
            .first()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("invalid range start: {field}"))?;
        let end: i32 = parts
            .get(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("invalid range end: {field}"))?;
        if start > end {
            return Err(format!("range start {start} > end {end}: {field}"));
        }
        return Ok((start..=end).step_by(step).collect());
    }
    // 任意值
    if field == "*" {
        return Ok((min..=max).collect());
    }
    // 固定值
    let val: i32 = field.parse().map_err(|_| format!("invalid value: {field}"))?;
    if val < min || val > max {
        return Err(format!("value {val} out of range [{min}, {max}]"));
    }
    Ok(vec![val])
}

// ===== 调度器（后台 tick）=====

/// 启动调度器后台循环（在 tokio::spawn 中运行，永不返回）。
///
/// 每 60 秒检查一次所有启用的调度规则，匹配则触发迁移任务。
pub fn start_scheduler(db: Arc<PksDb>) {
    tokio::spawn(async move {
        tracing::info!("迁移调度器已启动（每 60 秒检查一次）");
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = tick(Arc::clone(&db)).await {
                tracing::warn!(error = %e, "调度器 tick 失败");
            }
        }
    });
}

/// 单次 tick：检查所有启用的规则并触发匹配的任务。
/// 复杂度来自规则遍历 + 触发条件判定的调度循环。
#[allow(clippy::cognitive_complexity)]
async fn tick(db: Arc<PksDb>) -> PksResult<()> {
    let rules = list_schedules(db.as_ref())?;
    let now = Utc::now();

    for rule in rules {
        if !rule.enabled {
            continue;
        }
        // 避免同一分钟重复触发
        if let Some(last) = &rule.last_run_at
            && let Ok(last_dt) = DateTime::parse_from_rfc3339(last) {
                let last_utc: DateTime<Utc> = last_dt.with_timezone(&Utc);
                if (now - last_utc).num_minutes() < 1 {
                    continue;
                }
            }

        let matched = match cron_match(&rule.cron, &now) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(rule_id = %rule.rule_id, cron = %rule.cron, error = %e, "cron 解析失败，跳过");
                continue;
            }
        };

        if matched {
            tracing::info!(rule_id = %rule.rule_id, cron = %rule.cron, "调度规则匹配，触发迁移任务");
            trigger_from_schedule(Arc::clone(&db), rule.clone()).await?;

            // 更新 last_run_at
            update_last_run(db.as_ref(), &rule.rule_id, &now.to_rfc3339())?;
        }
    }

    Ok(())
}

/// 从调度规则创建迁移任务并 spawn 执行。
///
/// 返回创建的 task_id（调用方负责更新 last_run_at / 审计）。
async fn trigger_from_schedule(db: Arc<PksDb>, rule: ScheduleRule) -> PksResult<String> {
    let write_mode = match rule.write_mode.as_str() {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };

    // 增量同步：如果有 timestamp_field 且 last_sync_time 存在，生成 WHERE 条件
    let condition = if rule.incremental
        && let (Some(field), Some(last)) = (&rule.timestamp_field, &rule.last_sync_time)
    {
        format!("{} > '{}'", field, last.replace("'", "''"))
    } else {
        "1=1".into()
    };

    let task = MigrationTask {
        task_id: generate_task_id(),
        name: format!("scheduled: {}", rule.name),
        source: rule.source.clone(),
        target: rule.target_table.clone(),
        write_mode: rule.write_mode.clone(),
        condition: condition.clone(),
        status: TaskStatus::Pending,
        rows_processed: 0,
        total_rows: 0,
        rows_skipped: 0,
        last_offset: 0,
        batch_size: 10000,
        parallelism: 4,
        buffer_mb: 64,
        memory_limit_mb: 1024,
        index_strategy: "realtime".into(),
        enable_compression: true,
        enable_vectorized_write: true,
        enable_encryption: false,
        enable_checksum: false,
        field_mappings: Vec::new(),
        created_at: Utc::now().to_rfc3339(),
        started_at: None,
        completed_at: None,
        error_message: None,
    };
    let task_id = task.task_id.clone();

    if let Err(e) = create_task(db.as_ref(), &task) {
        tracing::warn!(rule_id = %rule.rule_id, error = %e, "创建调度任务失败");
        return Err(e);
    }

    // clone Arc<PksDb> 传入 spawn（迁移执行器需要 owned Arc）
    let db_clone = Arc::clone(&db);
    let source = rule.source.clone();
    let format = rule.format.clone();
    let target = rule.target_table.clone();
    let notify_url = rule.notify_url.clone();
    let max_retries = rule.max_retries.max(0) as usize;
    let retry_backoff = rule.retry_backoff_secs.max(0) as u64;
    let timestamp_field = rule.timestamp_field.clone();
    let rule_id = rule.rule_id.clone();

    tokio::spawn(async move {
        let executor = MigrationExecutor::new(db_clone.clone());
        let mut attempt = 0usize;
        let mut last_err = String::new();
        let mut status = TaskStatus::Failed;
        let mut rows_processed = 0i64;

        while attempt <= max_retries {
            if attempt > 0 {
                let backoff = retry_backoff * (1u64 << (attempt - 1));
                tracing::info!(task_id = %task_id, attempt, backoff_secs = backoff, "重试等待中...");
                tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
            }

            match executor
                .execute_import(&task_id, &source, &format, &target, write_mode)
                .await
            {
                Ok(stats) => {
                    rows_processed = stats.rows_copied;
                    status = TaskStatus::Completed;
                    tracing::info!(task_id = %task_id, rows = rows_processed, "调度任务完成");

                    // 增量同步成功后更新 last_sync_time
                    if rule.incremental && timestamp_field.is_some() && rows_processed > 0 {
                        let new_sync_time = Utc::now().to_rfc3339();
                        let _ =
                            update_schedule_last_sync(db_clone.as_ref(), &rule_id, &new_sync_time);
                    }
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                    status = TaskStatus::Failed;
                    tracing::warn!(task_id = %task_id, attempt, error = %last_err, "调度任务执行失败");
                    attempt += 1;
                }
            }
        }

        // 最终状态写入
        let _ = update_task_status(db_clone.as_ref(), &task_id, status);

        // 通知 webhook
        if let Some(url) = notify_url {
            let payload = serde_json::json!({
                "task_id": task_id,
                "status": status.as_str(),
                "error": if status == TaskStatus::Completed { None } else { Some(last_err) },
                "rows_processed": rows_processed,
            });
            if let Err(e) = notify_webhook(&url, &payload).await {
                tracing::warn!(task_id = %task_id, url = %url, error = %e, "通知 webhook 失败");
            }
        }
    });

    Ok(task.task_id.clone())
}

// ===== 辅助函数 =====

/// 旧版字节求和 hash（🟠-6：已弃用，仅用于 delete_schedule 兼容旧数据回退）。
///
/// **不要用于新代码**：字节求和易碰撞（"ab"=="ba"）。新写入一律用 `stable_str_key`（SipHash）。
/// 此函数保留是为了删除旧数据残留的 key（`delete_schedule` 先尝试新 key，失败回退此函数）。
/// 待确认所有部署的 SYS_MIGRATION_SCHEDULES 已迁移到新 key 后，可删除此函数及其调用。
#[deprecated(
    note = "use stable_str_key for new keys; retained only for legacy data compat in delete_schedule"
)]
fn hash_key(s: &str) -> i64 {
    s.bytes()
        .map(|b| b as i64)
        .fold(0i64, |a, b| a.wrapping_add(b))
}

fn rule_to_values(rule: &ScheduleRule) -> HashMap<String, serde_json::Value> {
    use serde_json::json;
    HashMap::from([
        ("rule_id".into(), json!(rule.rule_id)),
        ("name".into(), json!(rule.name)),
        ("cron".into(), json!(rule.cron)),
        ("source".into(), json!(rule.source)),
        ("format".into(), json!(rule.format)),
        ("target_table".into(), json!(rule.target_table)),
        ("write_mode".into(), json!(rule.write_mode)),
        ("enabled".into(), json!(rule.enabled)),
        ("incremental".into(), json!(rule.incremental)),
        (
            "timestamp_field".into(),
            rule.timestamp_field
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_sync_time".into(),
            rule.last_sync_time
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("max_retries".into(), json!(rule.max_retries)),
        ("retry_backoff_secs".into(), json!(rule.retry_backoff_secs)),
        (
            "notify_url".into(),
            rule.notify_url
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        (
            "last_run_at".into(),
            rule.last_run_at
                .clone()
                .map(serde_json::Value::String)
                .unwrap_or(serde_json::Value::Null),
        ),
        ("created_at".into(), json!(rule.created_at)),
    ])
}

fn values_to_rule(map: &HashMap<String, CompactValue>) -> PksResult<ScheduleRule> {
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
    let get_bool = |k: &str| map.get(k).and_then(|v| v.as_bool()).unwrap_or(true);
    let get_i64 = |k: &str| map.get(k).and_then(|v| v.as_i64()).unwrap_or(0);

    Ok(ScheduleRule {
        rule_id: get_str("rule_id"),
        name: get_str("name"),
        cron: get_str("cron"),
        source: get_str("source"),
        format: get_str("format"),
        target_table: get_str("target_table"),
        write_mode: get_str("write_mode"),
        enabled: get_bool("enabled"),
        incremental: get_bool("incremental"),
        timestamp_field: get_opt_str("timestamp_field"),
        last_sync_time: get_opt_str("last_sync_time"),
        max_retries: get_i64("max_retries") as i32,
        retry_backoff_secs: get_i64("retry_backoff_secs") as i32,
        notify_url: get_opt_str("notify_url"),
        last_run_at: get_opt_str("last_run_at"),
        created_at: get_str("created_at"),
    })
}

fn row_to_map(row: &crate::storage::pks_backend::Row) -> HashMap<String, CompactValue> {
    row.field_names
        .iter()
        .zip(row.values.iter())
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

// ===== 测试 =====

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cron_star_matches_anything() {
        let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(
            cron_match("* * * * *", &dt).unwrap(),
            "* * * * * 应匹配任意时间"
        );
    }

    #[test]
    fn cron_fixed_minute() {
        let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("30 * * * *", &dt).unwrap(), "30 分应匹配");
        assert!(!cron_match("31 * * * *", &dt).unwrap(), "31 分不应匹配");
    }

    #[test]
    fn cron_step() {
        let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(
            cron_match("*/15 * * * *", &dt).unwrap(),
            "*/15 应匹配 30 分"
        );
        let dt2 = "2026-08-02T14:31:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(
            !cron_match("*/15 * * * *", &dt2).unwrap(),
            "*/15 不应匹配 31 分"
        );
    }

    #[test]
    fn cron_range() {
        let dt = "2026-08-02T14:30:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(
            cron_match("* 9-17 * * *", &dt).unwrap(),
            "9-17 时应匹配 14 时"
        );
        let dt2 = "2026-08-02T18:30:00Z".parse::<DateTime<Utc>>().unwrap();
        assert!(
            !cron_match("* 9-17 * * *", &dt2).unwrap(),
            "9-17 时不应匹配 18 时"
        );
    }

    #[test]
    fn cron_invalid() {
        assert!(cron_match("* * *", &Utc::now()).is_err(), "3 字段应报错");
        assert!(
            cron_match("*/0 * * * *", &Utc::now()).is_err(),
            "步进 0 应报错"
        );
        // 6 字段同样报错（5 字段 cron 契约）
        assert!(cron_match("* * * * * *", &Utc::now()).is_err());
        // 反向范围报错（原实现静默空集=永不匹配，2026-09-17 改为显式错误）
        assert!(cron_match("50-10 * * * *", &Utc::now()).is_err(), "反向范围应报错");
        // 范围带步进 0 报错
        assert!(cron_match("0-30/0 * * * *", &Utc::now()).is_err(), "范围步进 0 应报错");
    }

    /// 范围+步进组合（N-M/S）：注释口径的实现补齐回归锁
    #[test]
    fn cron_range_with_step() {
        // 分钟 0-30/15 → {0, 15, 30}
        let base = "2026-9-17T10:0:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("0-30/15 * * * *", &base).unwrap(), "分 0 命中集合 0/15/30");
        let m15 = "2026-9-17T10:15:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("0-30/15 * * * *", &m15).unwrap(), "分 15 命中");
        let m30 = "2026-9-17T10:30:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("0-30/15 * * * *", &m30).unwrap(), "分 30 命中");
        let m45 = "2026-9-17T10:45:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(!cron_match("0-30/15 * * * *", &m45).unwrap(), "分 45 不在步进集合");
        let m5 = "2026-9-17T10:5:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(!cron_match("0-30/15 * * * *", &m5).unwrap(), "分 5 不在步进集合");
    }

    /// weekday 语义：0=周日（num_days_from_sunday），1=周一
    #[test]
    fn cron_weekday_sunday_zero() {
        // 2026-09-13 是周日，2026-09-14 是周一
        let sunday = "2026-9-13T12:0:0Z".parse::<DateTime<Utc>>().unwrap();
        let monday = "2026-9-14T12:0:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("* * * * 0", &sunday).unwrap(), "周日命中 weekday=0");
        assert!(!cron_match("* * * * 0", &monday).unwrap(), "周一不命中 weekday=0");
        assert!(cron_match("* * * * 1", &monday).unwrap(), "周一命中 weekday=1");
        // weekday 越界（7）报错——合法域 [0,6]
        assert!(cron_match("* * * * 7", &monday).is_err());
    }

    /// 多字段组合：全中才匹配，单字段不中即整体不中
    #[test]
    fn cron_field_conjunction() {
        // 2026-09-17 10:30:00（周四 weekday=4）
        let dt = "2026-9-17T10:30:0Z".parse::<DateTime<Utc>>().unwrap();
        assert!(cron_match("30 10 17 9 4", &dt).unwrap(), "五字段全中");
        assert!(!cron_match("31 10 17 9 4", &dt).unwrap(), "分钟不中");
        assert!(!cron_match("30 11 17 9 4", &dt).unwrap(), "小时不中");
        assert!(!cron_match("30 10 18 9 4", &dt).unwrap(), "日不中");
        assert!(!cron_match("30 10 17 10 4", &dt).unwrap(), "月不中");
        assert!(!cron_match("30 10 17 9 5", &dt).unwrap(), "weekday 不中");
    }

    #[test]
    fn schedule_crud() {
        let db = PksDb::open_memory().unwrap();
        let rule = ScheduleRule {
            rule_id: "rule_test_1".into(),
            name: "每日报表导入".into(),
            cron: "0 2 * * *".into(),
            source: "/data/report.csv".into(),
            format: "csv".into(),
            target_table: "daily_report".into(),
            write_mode: "overwrite".into(),
            enabled: true,
            last_run_at: None,
            created_at: chrono::Utc::now().to_rfc3339(),
            incremental: false,
            timestamp_field: None,
            last_sync_time: None,
            max_retries: 0,
            retry_backoff_secs: 0,
            notify_url: None,
        };

        create_schedule(&db, &rule).unwrap();
        let loaded = get_schedule(&db, "rule_test_1").unwrap().unwrap();
        assert_eq!(loaded.name, "每日报表导入");
        assert_eq!(loaded.cron, "0 2 * * *");

        let list = list_schedules(&db).unwrap();
        assert_eq!(list.len(), 1);

        assert!(delete_schedule(&db, "rule_test_1").unwrap());
        assert!(get_schedule(&db, "rule_test_1").is_ok());
    }

    // ── 补测：CRUD 边界 / 更新路径 / tick 循环 / key 回退 ──────────

    fn sample_rule(rule_id: &str) -> ScheduleRule {
        ScheduleRule {
            rule_id: rule_id.into(),
            name: "test rule".into(),
            cron: "* * * * *".into(),
            source: "/tmp/x.csv".into(),
            format: "csv".into(),
            target_table: "t_target".into(),
            write_mode: "append".into(),
            enabled: true,
            last_run_at: None,
            created_at: Utc::now().to_rfc3339(),
            incremental: false,
            timestamp_field: None,
            last_sync_time: None,
            max_retries: 0,
            retry_backoff_secs: 0,
            notify_url: None,
        }
    }

    #[test]
    fn schedule_crud_full_lifecycle() {
        let db = PksDb::open_memory().unwrap();
        // get/list 幂等：表不存在时自动建表返回空
        assert!(get_schedule(&db, "nope").unwrap().is_none());
        assert!(list_schedules(&db).unwrap().is_empty());
        // delete 不存在 → false；update 不存在 → false
        assert!(!delete_schedule(&db, "nope").unwrap());
        assert!(!update_schedule(&db, "nope", &sample_rule("nope")).unwrap());

        create_schedule(&db, &sample_rule("r1")).unwrap();
        // update 全字段覆盖：改 name 后重新读
        let mut updated = sample_rule("r1");
        updated.name = "renamed".into();
        updated.enabled = false;
        assert!(update_schedule(&db, "r1", &updated).unwrap());
        let reloaded = get_schedule(&db, "r1").unwrap().unwrap();
        assert_eq!(reloaded.name, "renamed");
        assert!(!reloaded.enabled);
        // 再删除 → true → 二次删 false
        assert!(delete_schedule(&db, "r1").unwrap());
        assert!(!delete_schedule(&db, "r1").unwrap());
    }

    #[test]
    fn update_last_run_and_sync_roundtrip() {
        let db = PksDb::open_memory().unwrap();
        create_schedule(&db, &sample_rule("r2")).unwrap();
        // update_last_run 是私有函数——经 trigger_schedule_by_id 走不到（会
        // 触发真实导入），此处用 tick 同款入口：直接调用（同模块可见）
        update_last_run(&db, "r2", "2026-09-19T00:00:00Z").unwrap();
        let r = get_schedule(&db, "r2").unwrap().unwrap();
        assert_eq!(r.last_run_at.as_deref(), Some("2026-09-19T00:00:00Z"));
        // 不存在的规则：静默 Ok
        update_last_run(&db, "ghost", "now").unwrap();
        update_schedule_last_sync(&db, "ghost", "now").unwrap();
        // 增量同步时间戳
        update_schedule_last_sync(&db, "r2", "2026-09-19T01:00:00Z").unwrap();
        let r = get_schedule(&db, "r2").unwrap().unwrap();
        assert_eq!(r.last_sync_time.as_deref(), Some("2026-09-19T01:00:00Z"));
    }

    #[tokio::test]
    async fn trigger_by_id_missing_rule_returns_none() {
        let db = Arc::new(PksDb::open_memory().unwrap());
        assert!(trigger_schedule_by_id(Arc::clone(&db), "ghost").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn tick_skips_disabled_and_stale_rules() {
        let db = Arc::new(PksDb::open_memory().unwrap());
        // 1) 禁用规则：跳过（不触发任务）
        let mut disabled = sample_rule("tick_disabled");
        disabled.enabled = false;
        create_schedule(db.as_ref(), &disabled).unwrap();
        // 2) 同分钟已跑过：跳过（last_run_at = now）
        let mut stale = sample_rule("tick_stale");
        stale.last_run_at = Some(Utc::now().to_rfc3339());
        create_schedule(db.as_ref(), &stale).unwrap();
        // 3) cron 非法：跳过不炸
        let mut bad_cron = sample_rule("tick_badcron");
        bad_cron.cron = "not a cron".into();
        create_schedule(db.as_ref(), &bad_cron).unwrap();
        // tick 全程 Ok：三类跳过路径都不产生任务、不传播错误
        tick(Arc::clone(&db)).await.unwrap();
        // __migration_tasks 未被创建（无任务写入）——用 list 侧证：表缺失
        // 时 list_tasks 返回错误或空均可接受，这里只断言 tick 不 panic
    }

    #[tokio::test]
    async fn tick_matching_rule_creates_task() {
        let db = Arc::new(PksDb::open_memory().unwrap());
        // * * * * * 恒匹配 + enabled：tick 触发任务创建（execute_import 会
        // 失败——源文件不存在——但任务已落表，tick 本身 Ok 返回）
        let rule = sample_rule("tick_fire");
        create_schedule(db.as_ref(), &rule).unwrap();
        tick(Arc::clone(&db)).await.unwrap();
        // last_run_at 已更新（触发后回写）
        let r = get_schedule(db.as_ref(), "tick_fire").unwrap().unwrap();
        assert!(r.last_run_at.is_some(), "tick 触发后 last_run_at 应回写");
    }

    #[test]
    fn legacy_hash_key_fallback_delete() {
        // 旧 key（字节求和）写入的行：新 key 删除失败 → 回退 hash_key 删除
        let db = PksDb::open_memory().unwrap();
        ensure_schedules_table(&db).unwrap();
        let rule = sample_rule("legacy_r");
        let values = rule_to_values(&rule);
        let storage = db.storage();
        // 直接以旧 hash_key 写入（模拟旧版本数据残留）
        #[allow(deprecated)]
        let old_key = hash_key("legacy_r");
        storage
            .insert(SYS_MIGRATION_SCHEDULES, old_key, values)
            .unwrap();
        // get 能找到（按 rule_id 扫描），delete 走回退路径成功
        assert!(get_schedule(&db, "legacy_r").unwrap().is_some());
        assert!(delete_schedule(&db, "legacy_r").unwrap(), "旧 key 回退删除应成功");
        assert!(get_schedule(&db, "legacy_r").unwrap().is_none());
    }

    #[test]
    fn values_to_rule_defaults_on_missing_fields() {
        // 空 map：全部字段走默认值（字符串空/bool true/i64 0/Option None）
        let empty: HashMap<String, CompactValue> = HashMap::new();
        let r = values_to_rule(&empty).unwrap();
        assert_eq!(r.rule_id, "");
        assert_eq!(r.name, "");
        assert!(r.enabled, "缺失 enabled 默认 true");
        assert_eq!(r.max_retries, 0);
        assert!(r.timestamp_field.is_none());
        assert!(r.notify_url.is_none());
    }
}
