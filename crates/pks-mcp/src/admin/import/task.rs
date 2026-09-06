use super::BoxRes;
use super::foreign::parse_query_params;
use super::upload::parse_body;
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::BodyExt;
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Request, Response, StatusCode};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

// ===== 迁移任务 API（Plan3 五）=====

#[cfg(feature = "datafusion-integration")]
/// POST /api/migration/tasks/create
///
/// 创建迁移任务（Pending 状态，不自动启动）。
pub async fn handle_task_create<B>(req: Request<B>, server: &McpServer) -> BoxRes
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
    let source = body
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let target = body
        .get("target")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let write_mode = body
        .get("write_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("append");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");
    let total_rows = body.get("total_rows").and_then(|v| v.as_i64()).unwrap_or(0);

    if name.is_empty() || source.is_empty() || target.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("name, source, target are required"),
        ));
    }

    // §十 解析性能调优参数（batch_size 含在内，缺失/非法值钳制到安全默认）
    let perf = crate::datafusion::TaskPerfConfig::from_body(&body);

    let task = crate::datafusion::MigrationTask {
        task_id: crate::datafusion::generate_task_id(),
        name: name.into(),
        source: source.into(),
        target: target.into(),
        write_mode: write_mode.into(),
        condition: condition.into(),
        status: crate::datafusion::TaskStatus::Pending,
        rows_processed: 0,
        total_rows,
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

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "task_id": task_id, "created": true })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks
///
/// 列出全部迁移任务（按创建时间降序）。
pub async fn handle_task_list<B>(_req: Request<B>, server: &McpServer) -> BoxRes {
    let tasks = match crate::datafusion::list_tasks(&server.db) {
        Ok(t) => t,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("list_tasks: {e}")),
            ));
        }
    };
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "tasks": tasks })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks/detail?task_id=xxx
///
/// 获取指定任务详情。
pub async fn handle_task_detail<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default();

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    match crate::datafusion::get_task(&server.db, task_id) {
        Ok(Some(task)) => Ok(json_response(StatusCode::OK, &ok(json!({ "task": task })))),
        Ok(None) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("task '{task_id}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("get_task: {e}")),
        )),
    }
}

#[cfg(feature = "datafusion-integration")]
/// GET /api/migration/tasks/progress?task_id=xxx — SSE 进度推送端点（#9 修复）。
///
/// **设计**：表轮询驱动的 Server-Sent Events 流。端点内 loop 按 `POLL_INTERVAL`
/// 轮询 `get_task(task_id)` 读 `__migration_tasks` 表，每次推一个 `progress` 事件；
/// 任务进入终态（Completed/Failed/Cancelled）时推 `done` 事件并关流。
///
/// **为什么是表轮询而非内存通道**：进度数据只存在于 `__migration_tasks` 表
/// （`update_task_progress` 每批写一次），executor 与 HTTP 之间无通道。方案 A
/// （表轮询）零侵入——不改 executor/copy_engine 签名，复用 `get_task` +
/// `format_sse_event`。方案 B（watch 通道实时推送）留作未来增强。
///
/// **客户端**：用标准 `EventSource` 连接，监听 `progress`/`done` 事件。
/// 连接断开时客户端可重连（端点幂等：每次连接从当前进度开始推送）。
///
/// **返回类型**：流式 `Response<BoxBody<Bytes, Infallible>>`（与普通 handler 的
/// `Response<Full<Bytes>>` 不同，由 http.rs 闭包旁路处理）。
pub async fn handle_task_progress_sse(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<
    Response<http_body_util::combinators::BoxBody<Bytes, std::convert::Infallible>>,
    hyper::Error,
> {
    use http_body_util::StreamBody;
    use hyper::body::Frame;
    use std::convert::Infallible;
    use std::time::Duration;

    /// 轮询间隔（与 copy_engine 批次频率匹配，约每 500ms 推一帧）
    const POLL_INTERVAL: Duration = Duration::from_millis(500);

    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    if task_id.is_empty() {
        // 错误也走 SSE 帧（客户端 EventSource 只处理 200；这里返回非流式错误 body）
        let body = http_body_util::Full::new(Bytes::from("task_id is required"))
            .map_err(|e| match e {})
            .boxed();
        return Ok(Response::builder()
            .status(StatusCode::BAD_REQUEST)
            .body(body)
            .expect("标准状态码 + Full body 静态不可失败"));
    }

    let db = Arc::clone(&server.db);

    // 用 futures mpsc 通道驱动轮询：后台任务每 POLL_INTERVAL 读 get_task 推一帧，
    // 任务终态/不存在/出错时推最后一帧并 drop sender → 流自然终止。
    // 选 futures::channel::mpsc（非 tokio）是因为其 Receiver 直接实现 futures::Stream，
    // 无需额外的 tokio-stream wrapper 依赖。
    let (mut tx, rx) = futures::channel::mpsc::channel::<Result<Frame<Bytes>, Infallible>>(8);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            let (event_type, payload, stop) = match crate::datafusion::get_task(&db, &task_id) {
                Ok(Some(task)) => {
                    let payload = serde_json::json!({
                        "task_id": task.task_id,
                        "status": task.status,
                        "rows_processed": task.rows_processed,
                        "total_rows": task.total_rows,
                        "rows_skipped": task.rows_skipped,
                        "last_offset": task.last_offset,
                        "error_message": task.error_message,
                    });
                    if task.status.is_terminal() {
                        ("done", payload, true)
                    } else {
                        ("progress", payload, false)
                    }
                }
                Ok(None) => {
                    let payload = serde_json::json!({
                        "error": format!("task '{}' not found", task_id),
                    });
                    ("error", payload, true)
                }
                Err(e) => {
                    let payload = serde_json::json!({ "error": format!("get_task: {e}") });
                    ("error", payload, true)
                }
            };
            let frame =
                crate::mcp::http_helpers::format_sse_event(event_type, &payload.to_string());
            use futures::sink::SinkExt;
            if tx.send(Ok(Frame::data(Bytes::from(frame)))).await.is_err() {
                // 客户端断开连接（receiver dropped）→ 退出轮询
                break;
            }
            if stop {
                break;
            }
        }
        // drop tx 隐式发生 → ReceiverStream 返回 None → StreamBody 结束
    });

    // futures Receiver → StreamBody → BoxBody
    let body = StreamBody::new(rx).boxed();

    Ok(Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .body(body)
        .expect("标准状态码 + Full body 静态不可失败"))
}

#[cfg(feature = "datafusion-integration")]
/// 恢复一个暂停的迁移任务：翻 Running → 重新 spawn 执行器（A3 修复）。
///
/// 此前 `handle_task_status` 的 `resume` 分支只翻了一个 `Running` 标志，无人执行，
/// 任务永远卡在 Running。本函数补上真正重启执行路径：
/// - **文件模式**：从 `task.source`（形如 `import: <path>` 之外，`source` 存原始路径）
///   重新注册临时外部表，再 `execute_import`（内部按 `start_offset = last_offset` 续传）。
/// - **数据库模式**：连接凭据不落盘（安全），无法静默重建外部表注册——
///   返回 409，提示用户重新发起导入（`execute_import` 会用现有 `last_offset` 续传）。
async fn resume_migration_task(task_id: &str, server: &McpServer) -> BoxRes {
    use crate::datafusion::{TaskStatus, get_task, update_task_status};

    let task = match get_task(&server.db, task_id) {
        Ok(Some(t)) => t,
        Ok(None) => {
            return Ok(json_response(
                StatusCode::NOT_FOUND,
                &err(&format!("task '{task_id}' not found")),
            ));
        }
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("get_task: {e}")),
            ));
        }
    };

    // 仅 Paused 可恢复；Failed/Cancelled 需重新发起
    if !matches!(task.status, TaskStatus::Paused) {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err(&format!(
                "only Paused tasks can be resumed, current state: {:?}",
                task.status
            )),
        ));
    }

    // 数据库模式 source 形如 "database: <conn>"——凭据不落盘，无法静默重建。
    if task.source.starts_with("database:") {
        return Ok(json_response(
            StatusCode::CONFLICT,
            &err(
                "数据库直连任务因连接凭据不落盘，无法自动恢复；请重新发起导入（已写入的行不会重复，续传起点已保留）",
            ),
        ));
    }

    // 文件模式：从 source（绝对路径）解析格式
    let file_path = task.source.as_str();
    let format = match std::path::Path::new(file_path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .as_deref()
    {
        Some("csv") => "csv",
        Some("parquet") => "parquet",
        Some("json") | Some("ndjson") => "json",
        _ => "csv", // 默认 csv（与首次导入默认一致）
    }
    .to_string();

    // 翻 Running（执行器内部也会翻，但提前翻让前端立即看到"恢复中"）
    if let Err(e) = update_task_status(&server.db, task_id, TaskStatus::Running) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("update_task_status(Running): {e}")),
        ));
    }

    // 重新 spawn 执行器——execute_import 内部会读 task.last_offset 作为续传起点
    let db = std::sync::Arc::clone(&server.db);
    let task_id_owned = task_id.to_string();
    let target = task.target.clone();
    let write_mode: crate::datafusion::WriteMode = match task.write_mode.as_str() {
        "append" => crate::datafusion::WriteMode::Append,
        "upsert" => crate::datafusion::WriteMode::Upsert,
        _ => crate::datafusion::WriteMode::Overwrite,
    };
    let file_path_owned = file_path.to_string();
    tokio::spawn(async move {
        let executor = crate::datafusion::MigrationExecutor::new(db);
        let result = executor
            .execute_import(
                &task_id_owned,
                &file_path_owned,
                &format,
                &target,
                write_mode,
            )
            .await;
        if let Err(e) = result {
            tracing::error!(error = %e, "恢复任务执行失败");
        }
    });

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "updated": true,
            "resumed": true,
            "task_id": task_id,
            "message": "任务已恢复执行，从上次断点续传",
        })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// POST /api/migration/tasks/status
///
/// 更新任务状态（暂停/恢复/取消/完成）。
///
/// 请求体：`{ "task_id": "xxx", "action": "start|pause|resume|cancel|complete|fail" }`
pub async fn handle_task_status<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let task_id = body
        .get("task_id")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let action = body
        .get("action")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let error_msg = body.get("error").and_then(|v| v.as_str());

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    use crate::datafusion::TaskStatus;

    // resume 需要重新 spawn 执行器——仅翻一个 Running 标志却无人执行就是僵尸态
    //（这正是 A3 要修的 bug）。单独处理：校验源可重建 → 翻 Running → spawn。
    // 数据库模式因连接凭据未持久化（安全考虑），无法重建外部表注册，返回明确错误。
    if action == "resume" {
        return resume_migration_task(task_id, server).await;
    }

    let new_status = match action {
        "start" => TaskStatus::Running,
        "pause" => TaskStatus::Paused,
        "cancel" => TaskStatus::Cancelled,
        "complete" => TaskStatus::Completed,
        "fail" => {
            if let Err(e) = crate::datafusion::fail_task(
                &server.db,
                task_id,
                error_msg.unwrap_or("unknown error"),
            ) {
                return Ok(json_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &err(&format!("fail_task: {e}")),
                ));
            }
            return Ok(json_response(
                StatusCode::OK,
                &ok(json!({ "updated": true })),
            ));
        }
        _ => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("action must be start|pause|resume|cancel|complete|fail"),
            ));
        }
    };

    if let Err(e) = crate::datafusion::update_task_status(&server.db, task_id, new_status) {
        return Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("update_task_status: {e}")),
        ));
    }

    // 审计：迁移任务暂停/取消（Plan3 §9，容错模式）
    if matches!(action, "pause" | "cancel" | "resume") {
        use crate::protocol::audit_log::AuditInput;
        let mut filters = std::collections::HashMap::new();
        filters.insert("task_id".into(), json!(task_id));
        filters.insert("action".into(), json!(action));
        let _ = server.db.executor.audit_manager.audit(
            "migration-system",
            AuditInput {
                operation: if action == "pause" {
                    "migration_pause"
                } else if action == "cancel" {
                    "migration_cancel"
                } else {
                    "migration_resume"
                },
                table: "",
                filters: &filters,
                result: "ok",
                rows_affected: 0,
                trace_id: None,
                ip: None,
                extend: None,
                new_value: None,
                old_value: None,
            },
        );
    }

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "updated": true })),
    ))
}

#[cfg(feature = "datafusion-integration")]
/// DELETE /api/migration/tasks/delete?task_id=xxx
///
/// 删除任务（仅终态可删）。
pub async fn handle_task_delete<B>(req: Request<B>, server: &McpServer) -> BoxRes {
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);
    let task_id = params
        .get("task_id")
        .map(|v| v.as_str())
        .unwrap_or_default();

    if task_id.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("task_id is required"),
        ));
    }

    match crate::datafusion::delete_task(&server.db, task_id) {
        Ok(true) => Ok(json_response(
            StatusCode::OK,
            &ok(json!({ "deleted": true })),
        )),
        Ok(false) => Ok(json_response(
            StatusCode::NOT_FOUND,
            &err(&format!("task '{task_id}' not found")),
        )),
        Err(e) => Ok(json_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &err(&format!("delete_task: {e}")),
        )),
    }
}
