//! 任务进度与恢复（自 task.rs 1:1 下沉）：SSE 进度流 + resume。

use crate::admin::import::BoxRes;
use crate::admin::import::foreign::parse_query_params;
use crate::admin::import::upload::parse_body;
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
pub(super) async fn resume_migration_task(task_id: &str, server: &McpServer) -> BoxRes {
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
            tracing::error!(error = %e, "resume task execution failed");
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
