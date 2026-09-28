//! 任务生命周期（自 task.rs 1:1 下沉）：status/delete。

use super::task_progress::resume_migration_task;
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
