use super::BoxRes;
use super::helpers::audit_localize;
use super::upload::parse_body;
use crate::admin::{err, ok};
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use http_body_util::BodyExt;
use hyper::{Request, StatusCode};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

// ===== Phase 3-2: 联邦查询 / 本地化 API（需 sql-compat feature）=====

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/localize
///
/// 触发本地化（路径B / 路径A 共用入口）。
///
/// 请求体：
/// ```json
/// { "external_table": "pg_orders.public.orders", "pks_table": "orders", "condition": "1=1" }
/// ```
pub async fn handle_foreign_localize<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let external_table = body
        .get("external_table")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pks_table = body.get("pks_table").and_then(|v| v.as_str()).unwrap_or("");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");

    if external_table.is_empty() || pks_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("external_table and pks_table are required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = match router
        .localize_external_table(external_table, pks_table, condition)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            // 审计：本地化失败
            audit_localize(server, pks_table, external_table, "error", 0);
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("localize_external_table: {e}")),
            ));
        }
    };

    // 审计：本地化成功
    audit_localize(
        server,
        pks_table,
        external_table,
        "success",
        stats.rows_copied as u64,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "rows_copied": stats.rows_copied,
            "rows_in_source": stats.rows_in_source,
            "rows_skipped": stats.rows_skipped,
            "elapsed_secs": stats.elapsed_secs,
        })),
    ))
}

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/query
///
/// 透明查询外部表（路径B：联邦查询）。
///
/// 请求体：
/// ```json
/// { "sql": "SELECT * FROM pg_orders.public.orders WHERE id > 100 LIMIT 10" }
/// ```
pub async fn handle_foreign_query<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let sql = body.get("sql").and_then(|v| v.as_str()).unwrap_or("");

    if sql.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("sql is required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let rows = match router.query_foreign(sql).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query_foreign: {e}")),
            ));
        }
    };

    Ok(json_response(StatusCode::OK, &ok(json!({ "rows": rows }))))
}

#[cfg(feature = "sql-compat")]
/// GET /api/foreign/stats
///
/// 返回所有外部表的本地化进度。
pub async fn handle_foreign_stats<B>(_req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = router.localization_stats();
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "tables": stats })),
    ))
}

// ===== Phase 3-4: 外部数据源注册/注销 API =====


// ===== Phase 3-2: 联邦查询 / 本地化 API（需 sql-compat feature）=====

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/localize
///
/// 触发本地化（路径B / 路径A 共用入口）。
///
/// 请求体：
/// ```json
/// { "external_table": "pg_orders.public.orders", "pks_table": "orders", "condition": "1=1" }
/// ```
pub async fn handle_foreign_localize<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let external_table = body
        .get("external_table")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let pks_table = body.get("pks_table").and_then(|v| v.as_str()).unwrap_or("");
    let condition = body
        .get("condition")
        .and_then(|v| v.as_str())
        .unwrap_or("1=1");

    if external_table.is_empty() || pks_table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("external_table and pks_table are required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = match router
        .localize_external_table(external_table, pks_table, condition)
        .await
    {
        Ok(s) => s,
        Err(e) => {
            // 审计：本地化失败
            audit_localize(server, pks_table, external_table, "error", 0);
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("localize_external_table: {e}")),
            ));
        }
    };

    // 审计：本地化成功
    audit_localize(
        server,
        pks_table,
        external_table,
        "success",
        stats.rows_copied as u64,
    );

    Ok(json_response(
        StatusCode::OK,
        &ok(json!({
            "rows_copied": stats.rows_copied,
            "rows_in_source": stats.rows_in_source,
            "rows_skipped": stats.rows_skipped,
            "elapsed_secs": stats.elapsed_secs,
        })),
    ))
}

#[cfg(feature = "sql-compat")]
/// POST /api/foreign/query
///
/// 透明查询外部表（路径B：联邦查询）。
///
/// 请求体：
/// ```json
/// { "sql": "SELECT * FROM pg_orders.public.orders WHERE id > 100 LIMIT 10" }
/// ```
pub async fn handle_foreign_query<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let sql = body.get("sql").and_then(|v| v.as_str()).unwrap_or("");

    if sql.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("sql is required"),
        ));
    }

    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let rows = match router.query_foreign(sql).await {
        Ok(r) => r,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query_foreign: {e}")),
            ));
        }
    };

    Ok(json_response(StatusCode::OK, &ok(json!({ "rows": rows }))))
}

#[cfg(feature = "sql-compat")]
/// GET /api/foreign/stats
///
/// 返回所有外部表的本地化进度。
pub async fn handle_foreign_stats<B>(_req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let router = crate::datafusion::PksSqlRouter::new(std::sync::Arc::clone(&server.db));
    let stats = router.localization_stats();
    Ok(json_response(
        StatusCode::OK,
        &ok(json!({ "tables": stats })),
    ))
}

// ===== Phase 3-4: 外部数据源注册/注销 API =====
/// 简易查询参数解析（避免引入 url crate）。
pub(super) fn parse_query_params(query: &str) -> std::collections::HashMap<String, String> {
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let mut kv = pair.splitn(2, '=');
        let key = kv.next().unwrap_or_default().trim().to_string();
        let val = kv.next().unwrap_or_default().trim().to_string();
        if !key.is_empty() {
            params.insert(key, val);
        }
    }
    params
}
