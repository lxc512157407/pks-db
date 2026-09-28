//! 导出 handler 面（自 export.rs 1:1 下沉）：table/query + 参数解析。

//! 数据导出 API — Dashboard 数据导出端点
//!
//! 端点：
//!  - GET /api/export/table?table=xxx&format=csv|xlsx|parquet|json&limit=N
//!  - POST /api/export/query  { "sql": "...", "format": "csv" }
//!
//! 依赖 feature `datafusion-integration`。

use super::formats::{audit_export, export_batches, file_ext};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::HeaderValue;
use hyper::{Request, Response, StatusCode};
use serde_json::{Value, json};
use std::sync::Arc;

use crate::datafusion::quote_ident;
use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;
use sqlparser::ast::Statement;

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

/// 解析查询参数（简单实现，避免引入 url crate）。
fn parse_query_params(query: &str) -> std::collections::HashMap<String, String> {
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

/// GET /api/export/table?table=xxx&format=csv&limit=100000
///
/// 导出表数据为 CSV/Excel/Parquet/JSON 格式。
#[cfg(feature = "datafusion-integration")]
pub async fn handle_export_table<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let query = req.uri().query().unwrap_or_default();
    let params = parse_query_params(query);

    let table = params.get("table").map(|v| v.as_str()).unwrap_or_default();
    let format = params.get("format").map(|v| v.as_str()).unwrap_or("csv");
    // §十 parquet 压缩 codec（默认 zstd）；对非 parquet 格式无影响。
    let compression = params
        .get("compression")
        .map(|v| v.as_str())
        .unwrap_or("zstd");
    // 安全修复：limit 未封顶，调用方可传任意 usize 强制 DataFusion 物化巨大结果集。
    // 此端点不走 validate_request，故在此本地封顶。与 ABSOLUTE_MAX_LIMIT 对齐。
    const MAX_EXPORT_LIMIT: usize = 1_000_000;
    let limit: usize = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(100_000)
        .min(MAX_EXPORT_LIMIT);

    if table.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("table is required"),
        ));
    }

    // 用 DataFusion 查询表数据
    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let sql = format!("SELECT * FROM {} LIMIT {}", quote_ident(table), limit);
    let batches = match ctx.sql(&sql).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query failed: {e}")),
            ));
        }
    };

    let bytes = export_batches(&batches, format, table, compression);
    match bytes {
        Ok((content_type, body)) => {
            // 审计：导出成功
            let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            audit_export(server, table, format, "success", total_rows as u64);
            // 🟡-2 修复（03-mcp）：table 来自用户输入，直接拼入 Content-Disposition
            // 可注入 \r\n 导致 header 注入。先 sanitize 再用 HeaderValue::from_str 兜底校验。
            let safe_table: String = table
                .chars()
                .filter(|c| !c.is_control() && *c != '"' && *c != '\\')
                .collect();
            let cd_value = HeaderValue::from_str(&format!(
                "attachment; filename=\"{}.{}\"",
                safe_table,
                file_ext(format)
            ))
            .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"export.bin\""));
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", content_type)
                .header("Content-Disposition", cd_value)
                .body(Full::new(body))
                .expect("标准状态码 + Full body 静态不可失败"))
        }
        Err(e) => {
            audit_export(server, table, format, "error", 0);
            Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export failed: {e}")),
            ))
        }
    }
}

/// POST /api/export/query
///
/// 请求体：
/// ```json
/// { "sql": "SELECT * FROM users WHERE age > 18", "format": "csv" }
/// ```
#[cfg(feature = "datafusion-integration")]
pub async fn handle_export_query<B>(req: Request<B>, server: &McpServer) -> BoxRes
where
    B: BodyExt + Send + Unpin,
{
    let body = match parse_body(req).await {
        Ok(v) => v,
        Err(resp) => return Ok(resp),
    };

    let sql = body.get("sql").and_then(|v| v.as_str()).unwrap_or_default();
    let format = body.get("format").and_then(|v| v.as_str()).unwrap_or("csv");
    // §十 parquet 压缩 codec（默认 zstd）；对非 parquet 格式无影响。
    let compression = body
        .get("compression")
        .and_then(|v| v.as_str())
        .unwrap_or("zstd");

    if sql.is_empty() {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("sql is required"),
        ));
    }

    let stmts = crate::sql_compat::parser::parse_sql(sql);
    let stmts = match stmts {
        Ok(s) => s,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("SQL parse error: {e}")),
            ));
        }
    };
    for stmt in &stmts {
        if !matches!(stmt, Statement::Query(_)) {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("仅允许 SELECT 查询，禁止写操作"),
            ));
        }
    }

    let ctx = crate::datafusion::PksSessionContext::new(&server.db);
    let batches = match ctx.sql(sql).await {
        Ok(b) => b,
        Err(e) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("query failed: {e}")),
            ));
        }
    };

    let bytes = export_batches(&batches, format, "query_result", compression);
    match bytes {
        Ok((content_type, body)) => {
            // 审计：查询导出成功
            let total_rows: usize = batches.iter().map(|b| b.num_rows()).sum();
            audit_export(server, "query_result", format, "success", total_rows as u64);
            let cd_value = HeaderValue::from_str(&format!(
                "attachment; filename=\"query_result.{}\"",
                file_ext(format)
            ))
            .unwrap_or_else(|_| {
                HeaderValue::from_static("attachment; filename=\"query_result.bin\"")
            });
            Ok(Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", content_type)
                .header("Content-Disposition", cd_value)
                .body(Full::new(body))
                .expect("标准状态码 + Full body 静态不可失败"))
        }
        Err(e) => {
            audit_export(server, "query_result", format, "error", 0);
            Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &err(&format!("export failed: {e}")),
            ))
        }
    }
}

