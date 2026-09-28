//! 任务 CRUD（自 task.rs 1:1 下沉）：create/list/detail。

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
