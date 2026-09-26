use super::*;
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
pub fn update_last_run(db: &PksDb, rule_id: &str, now: &str) -> PksResult<()> {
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
pub fn update_schedule_last_sync(db: &PksDb, rule_id: &str, new_sync_time: &str) -> PksResult<()> {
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
pub(crate) async fn notify_webhook(url: &str, payload: &serde_json::Value) -> PksResult<()> {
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

