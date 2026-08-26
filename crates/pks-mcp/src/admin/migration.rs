//! 迁移后功能 API — `/api/migration/*` 命名空间（Plan3）
//!
//! 当前端点：
//!  - POST /api/migration/verify — 迁移后数据一致性验证
//!
//! 后续计划：任务执行（§5 监控）、调度（§7）等待依赖就绪后在此命名空间追加。
//!
//! 依赖 feature `datafusion-integration`。

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::{err, ok};

type BoxRes = Result<Response<Full<Bytes>>, hyper::Error>;

/// 读取请求 body 并解析 JSON。
async fn parse_body<B>(req: Request<B>) -> Result<Value, Response<Full<Bytes>>>
where
    B: BodyExt + Send + Unpin,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Err(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ));
        }
    };
    match serde_json::from_slice::<Value>(&collected) {
        Ok(v) => Ok(v),
        Err(e) => Err(json_response(
            StatusCode::BAD_REQUEST,
            &err(&format!("Invalid JSON: {e}")),
        )),
    }
}

/// POST /api/migration/verify
///
/// 对比源表与目标表数据一致性（行数、字段数、精度风险、抽样比对）。
///
/// # 请求体
///
/// ```json
/// {
///   "source": {
///     "type": "file",
///     "path": "/tmp/upload/data.csv",
///     "format": "csv"
///   },
///   "target_table": "orders",
///   "sample_size": 100
/// }
/// ```
///
/// `source.type` 支持：
/// - `"file"`：需提供 `path` + `format`（csv/parquet/json/xlsx），handler 临时注册为外部表
/// - `"table"`：需提供 `name`（已注册的 DataFusion catalog 表名），直接使用
///
/// # 响应
///
/// ```json
/// { "success": true, "data": { <VerificationReport> } }
/// ```
pub async fn handle_migration_verify<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let sample_size = body
        .get("sample_size")
        .and_then(|v| v.as_u64())
        .unwrap_or(100) as usize;

    if target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("target_table is required"),
        ));
    }

    // 解析 source 配置
    let source = match body.get("source") {
        Some(s) => s,
        None => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("source is required"),
            ));
        }
    };

    let source_type = source
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("table");

    // 创建 DataFusion 会话
    let ctx = crate::datafusion::PksSessionContext::new(&server.db);

    // 根据 source 类型准备源表名
    let (source_name, is_temp) = match source_type {
        "file" => {
            let path = source
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let format = source
                .get("format")
                .and_then(|v| v.as_str())
                .unwrap_or("csv");

            if path.is_empty() {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("source.path is required for file source"),
                ));
            }

            let temp_name = "__verify_source";
            // 🟠-1 修复（03-mcp 审计）：文件模式必须走 validate_import_path（canonicalize + PKS_IMPORT_DIR 白名单），
            // 防止认证后任意文件读（/etc/shadow、应用密钥等）。
            let safe_path = match crate::datafusion::validate_import_path(path) {
                Ok(p) => p.display().to_string(),
                Err(e) => {
                    return Ok(json_response(
                        StatusCode::BAD_REQUEST,
                        &err(&format!("invalid migration source path: {e}")),
                    ));
                }
            };
            if let Err(e) = ctx
                .register_external_file(temp_name, &safe_path, format)
                .await
            {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("register_external_file: {e}")),
                ));
            }
            (temp_name.to_string(), true)
        }
        "table" => {
            let name = source
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            if name.is_empty() {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err("source.name is required for table source"),
                ));
            }
            (name.to_string(), false)
        }
        other => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!(
                    "Unsupported source type: {other} (use 'file' or 'table')"
                )),
            ));
        }
    };

    // 执行验证
    let report = match crate::datafusion::verify_migration(
        &server.db,
        &ctx,
        &source_name,
        target_table,
        sample_size,
    )
    .await
    {
        Ok(r) => r,
        Err(e) => {
            // 清理临时表
            if is_temp {
                let _ = ctx.session_context().deregister_table(&source_name);
            }
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("verify_migration: {e}")),
            ));
        }
    };

    // 清理临时表
    if is_temp {
        let _ = ctx.session_context().deregister_table(&source_name);
    }

    // 审计：迁移验证（容错模式，失败不影响响应）
    audit_migration(
        server,
        "migration_verify",
        target_table,
        &[
            ("source", json!(source_name)),
            ("status", json!(report.status)),
        ],
        "ok",
        0,
    );

    Ok(json_response(StatusCode::OK, &ok(json!(report))))
}

/// POST /api/migration/execute
///
/// 异步执行文件导入——立即返回 task_id，后台 spawn 执行。
/// 进度可通过 `GET /api/migration/tasks/detail?task_id=xxx` 查询。
///
/// # 请求体
///
/// ```json
/// {
///   "file_path": "/tmp/upload/data.csv",
///   "format": "csv",
///   "target_table": "orders",
///   "write_mode": "overwrite",
///   "name": "orders 全量导入"   // 可选，任务名
/// }
/// ```
///
/// # 响应
///
/// ```json
/// { "success": true, "data": { "task_id": "task_20260802...", "status": "pending" } }
/// ```
pub async fn handle_migration_execute<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let file_path = body
        .get("file_path")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let safe_file_path = if file_path.is_empty() {
        String::new()
    } else {
        match crate::datafusion::validate_import_path(file_path) {
            Ok(p) => p.display().to_string(),
            Err(e) => {
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &err(&format!("invalid migration path: {e}")),
                ));
            }
        }
    };
    let format = body
        .get("format")
        .and_then(|v| v.as_str())
        .unwrap_or("csv")
        .to_string();
    let target_table = body
        .get("target_table")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("overwrite");
    let name = body
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("migration task");

    if file_path.is_empty() || target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("file_path and target_table are required"),
        ));
    }

    let mode = match write_mode {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };

    // §十 解析性能调优参数（缺失/非法值由 TaskPerfConfig::from_body 钳制到安全默认）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);

    // 1. 创建迁移任务（Pending 状态）
    let task = crate::datafusion::MigrationTask {
        task_id: crate::datafusion::generate_task_id(),
        name: name.into(),
        source: safe_file_path.clone().into(),
        target: target_table.into(),
        write_mode: write_mode.into(),
        condition: "1=1".into(),
        status: crate::datafusion::TaskStatus::Pending,
        rows_processed: 0,
        total_rows: 0,
        rows_skipped: 0,
        last_offset: 0,
        batch_size: perf.batch_size,
        parallelism: perf.parallelism,
        buffer_mb: perf.buffer_mb,
        memory_limit_mb: perf.memory_limit_mb,
        index_strategy: perf.index_strategy,
        enable_compression: perf.enable_compression,
        enable_vectorized_write: perf.enable_vectorized_write,
        enable_encryption: perf.enable_encryption,
        enable_checksum: perf.enable_checksum,
        field_mappings: Vec::new(),
        created_at: chrono::Utc::now().to_rfc3339(),
        started_at: None,
        completed_at: None,
        error_message: None,
    };
    let task_id = task.task_id.clone();

    if let Err(e) = crate::datafusion::create_task(&server.db, &task) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("create_task: {e}")),
        ));
    }

    // 2. 后台 spawn 执行（不阻塞当前请求）
    let db = std::sync::Arc::clone(&server.db);
    let task_id_spawn = task_id.clone();
    let file_path_spawn = safe_file_path.clone();
    let target_spawn = target_table.to_string();
    tokio::spawn(async move {
        let executor = crate::datafusion::MigrationExecutor::new(db);
        if let Err(e) = executor
            .execute_import(
                &task_id_spawn,
                &file_path_spawn,
                &format,
                &target_spawn,
                mode,
            )
            .await
        {
            tracing::warn!(task_id = %task_id_spawn, error = %e, "迁移任务执行失败");
        }
    });

    // 3. 立即返回 task_id
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "task_id": task_id,
            "status": "pending",
        })),
    ))
}

// ===== 调度规则 API（§7）=====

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

/// GET /api/migration/versions?target_table=xxx
///
/// 列出某表的所有迁移版本（按时间倒序）。
pub async fn handle_versions_list<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let target_table = query
        .split('&')
        .find_map(|p| {
            let mut kv = p.splitn(2, '=');
            if kv.next() == Some("target_table") {
                kv.next().map(|s| s.to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    if target_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("target_table is required"),
        ));
    }

    let versions = match crate::datafusion::list_versions(&server.db, &target_table) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_versions: {e}")),
            ));
        }
    };

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "versions": versions })),
    ))
}

/// POST /api/migration/versions/rollback
///
/// 回滚指定迁移版本——执行其记录的 `rollback_script`（通常是 DELETE FROM ...）。
///
/// # 请求体
///
/// ```json
/// { "version_id": "ver_20260803_001" }
/// ```
pub async fn handle_version_rollback<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let version_id = body
        .get("version_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    if version_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("version_id is required"),
        ));
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let result = match crate::datafusion::rollback_version(&server.db, &ctx, version_id).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("rollback_version: {e}")),
            ));
        }
    };

    // 审计：版本回滚（容错模式）
    audit_migration(
        server,
        "migration_rollback",
        &result.target_table,
        &[
            ("version_id", json!(result.version_id)),
            ("executed", json!(result.executed)),
            ("message", json!(result.message)),
        ],
        if result.executed { "ok" } else { "skipped" },
        0,
    );

    Ok(json_response(StatusCode::OK, &ok(json!(result))))
}

/// 记录迁移生命周期操作的审计日志（post-commit，容错模式）。
///
/// 🟡-18.112: 审计写入失败保持 fail-open（不破坏已提交业务），但对齐 dispatch_post.rs
/// 的 error 日志模式——从裸 `let _ =` 改为 `if let Err(e) ... { tracing::error! }`。
fn audit_migration(
    server: &McpServer,
    operation: &str,
    table: &str,
    extra: &[(&str, Value)],
    result: &str,
    rows: u64,
) {
    use crate::protocol::audit_log::AuditInput;
    let mut filters = std::collections::HashMap::new();
    for (k, v) in extra {
        filters.insert((*k).to_string(), v.clone());
    }
    if let Err(e) = server.db.executor.audit_manager.audit(
        "migration-system",
        AuditInput {
            operation,
            table,
            filters: &filters,
            result,
            rows_affected: rows,
            trace_id: None,
            ip: None,
            extend: None,
            new_value: None,
            old_value: None,
        },
    ) {
        tracing::error!(
            error = %e, operation, table, rows,
            "审计日志写入失败！migration 操作已执行但未被记录（合规证据丢失）"
        );
    }
}
