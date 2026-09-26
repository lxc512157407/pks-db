use super::*;
/// POST /api/migration/schedules
///
/// 创建定时调度规则。
///
/// 请求体：
/// ```json
/// { "name": "每日报表", "cron": "0 2 * * *", "source": "/data/r.csv",
///   "format": "csv", "target_table": "report", "write_mode": "overwrite" }
/// ```
pub async fn handle_schedule_create<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let cron = body
        .get("cron")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let format = body.get("format").and_then(|v| v.as_str()).unwrap_or("csv");
    let target = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite");

    if name.is_empty() || cron.is_empty() || source.is_empty() || target.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name, cron, source, target_table are required"),
        ));
    }

    // 校验 cron 表达式
    if let Err(e) = crate::datafusion::cron_match(cron, &chrono::Utc::now()) {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("invalid cron expression: {e}")),
        ));
    }

    let rule = crate::datafusion::ScheduleRule {
        rule_id: format!("schedule_{}", chrono::Utc::now().format("%Y%m%d%H%M%S%f")),
        name: name.into(),
        cron: cron.into(),
        source: source.into(),
        format: format.into(),
        target_table: target.into(),
        write_mode: write_mode.into(),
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
    let rule_id = rule.rule_id.clone();

    if let Err(e) = crate::datafusion::create_schedule(&server.db, &rule) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("create_schedule: {e}")),
        ));
    }

    // 审计：调度规则创建
    audit_migration(
        server,
        "migration_schedule",
        target,
        &[
            ("action", json!("create")),
            ("rule_id", json!(rule_id)),
            ("cron", json!(cron)),
            ("source", json!(source)),
        ],
        "ok",
        0,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "rule_id": rule_id, "created": true })),
    ))
}

/// GET /api/migration/schedules
///
/// 列出全部调度规则。
pub async fn handle_schedule_list<B>(_req: Request<B>, server: &McpServer) -> BoxRes {
    let rules = match crate::datafusion::list_schedules(&server.db) {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_schedules: {e}")),
            ));
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "schedules": rules })),
    ))
}

/// DELETE /api/migration/schedules?rule_id=xxx
pub async fn handle_schedule_delete<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let rule_id = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("rule_id") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    if rule_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("rule_id is required"),
        ));
    }

    match crate::datafusion::delete_schedule(&server.db, &rule_id) {
        Ok(true) => {
            // 审计：调度规则删除
            audit_migration(
                server,
                "migration_schedule",
                "",
                &[("action", json!("delete")), ("rule_id", json!(rule_id))],
                "ok",
                0,
            );
            Ok(json_response(
                StatusCode::OK,
                &ok(json!({ "deleted": true })),
            ))
        }
        Ok(false) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("schedule rule '{rule_id}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("delete_schedule: {e}")),
        )),
    }
}

/// PUT /api/migration/schedules?rule_id=xxx
///
/// 更新调度规则字段（含 enabled 启停 / 全字段编辑）。
///
/// 请求体（所有字段均可选，仅传需要变更的字段）：
/// ```json
/// { "enabled": false }
/// ```
/// 或完整字段：
/// ```json
/// { "name": "...", "cron": "0 2 * * *", "source": "...", "format": "csv",
///   "target_table": "...", "write_mode": "overwrite", "incremental": false,
///   "timestamp_field": "updated_at", "max_retries": 3, "retry_backoff_secs": 60,
///   "notify_url": "https://...", "enabled": true }
/// ```
///
/// 不可变字段被保留：`rule_id` / `created_at` / `last_run_at` / `last_sync_time`。
pub async fn handle_schedule_update<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let rule_id = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("rule_id") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    if rule_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("rule_id is required"),
        ));
    }

    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    // 读-改-写：以现有规则作为合并基础（保留不可变追踪字段）
    let existing = match crate::datafusion::get_schedule(&server.db, &rule_id) {
        Ok(Some(r)) => r,
        Ok(None) => {
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                &err(&format!("schedule rule '{rule_id}' not found")),
            ));
        }
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("get_schedule: {e}")),
            ));
        }
    };
    let mut rule = existing;

    // 仅覆盖请求中出现的字段（`Some` 才覆盖，`None` 保留原值）
    if let Some(v) = body.get("name").and_then(|v| v.as_str()) {
        if v.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("name 不能为空"),
            ));
        }
        rule.name = v.into();
    }
    if let Some(v) = body.get("source").and_then(|v| v.as_str()) {
        if v.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("source 不能为空"),
            ));
        }
        rule.source = v.into();
    }
    if let Some(v) = body.get("target_table").and_then(|v| v.as_str()) {
        if v.is_empty() {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("target_table 不能为空"),
            ));
        }
        rule.target_table = v.into();
    }
    if let Some(v) = body.get("cron").and_then(|v| v.as_str()) {
        // 校验 cron 表达式
        if let Err(e) = crate::datafusion::cron_match(v, &chrono::Utc::now()) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("invalid cron expression: {e}")),
            ));
        }
        rule.cron = v.into();
    }
    if let Some(v) = body.get("format").and_then(|v| v.as_str()) {
        rule.format = v.into();
    }
    if let Some(v) = body.get("write_mode").and_then(|v| v.as_str()) {
        rule.write_mode = v.into();
    }
    if let Some(v) = body.get("enabled").and_then(|v| v.as_bool()) {
        rule.enabled = v;
    }
    if let Some(v) = body.get("incremental").and_then(|v| v.as_bool()) {
        rule.incremental = v;
    }
    // timestamp_field: 空字符串视为 None（清空）
    if let Some(v) = body.get("timestamp_field") {
        rule.timestamp_field = v.as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
    }
    if let Some(v) = body.get("notify_url") {
        rule.notify_url = v.as_str().filter(|s| !s.is_empty()).map(|s| s.to_string());
    }
    if let Some(v) = body.get("max_retries").and_then(|v| v.as_i64()) {
        rule.max_retries = v as i32;
    }
    if let Some(v) = body.get("retry_backoff_secs").and_then(|v| v.as_i64()) {
        rule.retry_backoff_secs = v as i32;
    }

    match crate::datafusion::update_schedule(&server.db, &rule_id, &rule) {
        Ok(true) => {
            audit_migration(
                server,
                "migration_schedule",
                &rule.target_table,
                &[
                    ("action", json!("update")),
                    ("rule_id", json!(rule_id)),
                    ("enabled", json!(rule.enabled)),
                ],
                "ok",
                0,
            );
            Ok(json_response(
                StatusCode::OK,
                &ok(json!({ "rule_id": rule_id, "updated": true })),
            ))
        }
        Ok(false) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("schedule rule '{rule_id}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("update_schedule: {e}")),
        )),
    }
}

/// POST /api/migration/schedules/trigger
///
/// 手动触发一次指定规则（不受 enabled / cron 限制，立即执行）。
///
/// 请求体：`{ "rule_id": "schedule_xxx" }`
///
/// 返回：`{ "triggered": true, "task_id": "task_xxx" }`
pub async fn handle_schedule_trigger<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let rule_id = body
        .get("rule_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    if rule_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("rule_id is required"),
        ));
    }

    let db = std::sync::Arc::clone(&server.db);
    match crate::datafusion::trigger_schedule_by_id(db, &rule_id).await {
        Ok(Some(task_id)) => {
            audit_migration(
                server,
                "migration_schedule",
                "",
                &[
                    ("action", json!("trigger")),
                    ("rule_id", json!(rule_id)),
                    ("task_id", json!(task_id)),
                ],
                "ok",
                0,
            );
            Ok(json_response(
                StatusCode::OK,
                &ok(json!({ "triggered": true, "task_id": task_id, "rule_id": rule_id })),
            ))
        }
        Ok(None) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("schedule rule '{rule_id}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("trigger_schedule: {e}")),
        )),
    }
}

