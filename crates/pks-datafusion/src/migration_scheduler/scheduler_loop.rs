use super::*;
/// 启动调度器后台循环（在 tokio::spawn 中运行，永不返回）。
///
/// 每 60 秒检查一次所有启用的调度规则，匹配则触发迁移任务。
pub fn start_scheduler(db: Arc<PksDb>) {
    tokio::spawn(async move {
        tracing::info!("migration scheduler started (checking every 60 seconds)");
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            if let Err(e) = tick(Arc::clone(&db)).await {
                tracing::warn!(error = %e, "scheduler tick failed");
            }
        }
    });
}

/// 单次 tick：检查所有启用的规则并触发匹配的任务。
/// 复杂度来自规则遍历 + 触发条件判定的调度循环。
#[allow(clippy::cognitive_complexity)]
pub async fn tick(db: Arc<PksDb>) -> PksResult<()> {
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
                tracing::warn!(rule_id = %rule.rule_id, cron = %rule.cron, error = %e, "cron parse failed, skipped");
                continue;
            }
        };

        if matched {
            tracing::info!(rule_id = %rule.rule_id, cron = %rule.cron, "schedule rule matched, migration task triggered");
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
pub async fn trigger_from_schedule(db: Arc<PksDb>, rule: ScheduleRule) -> PksResult<String> {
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
        tracing::warn!(rule_id = %rule.rule_id, error = %e, "failed to create scheduled task");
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
                tracing::info!(task_id = %task_id, attempt, backoff_secs = backoff, "retry backoff waiting");
                tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
            }

            match executor
                .execute_import(&task_id, &source, &format, &target, write_mode)
                .await
            {
                Ok(stats) => {
                    rows_processed = stats.rows_copied;
                    status = TaskStatus::Completed;
                    tracing::info!(task_id = %task_id, rows = rows_processed, "scheduled task completed");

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
                    tracing::warn!(task_id = %task_id, attempt, error = %last_err, "scheduled task execution failed");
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
                tracing::warn!(task_id = %task_id, url = %url, error = %e, "failed to notify webhook");
            }
        }
    });

    Ok(task.task_id.clone())
}

// ===== 辅助函数 =====

// TODO(拆分收尾): legacy_hash 函数体迁移中（原单文件末尾）
