/// HTTP SQL 兼容性处理
///
/// 提供 SQL 兼容性接口，允许通过 HTTP 执行 SQL 查询。
/// 仅在启用 sql-compat feature 时可用。
use crate::engine::PksDb;
use crate::mcp::sql_http_handler::handle_sql_post;
use crate::sql_compat::{SqlRequest, SqlResponse};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use serde_json::json;

use super::http_helpers::json_response;
use super::server::McpServer;

/// 最大请求体大小（32MB）
const MAX_BODY_SIZE: usize = 32 * 1024 * 1024;

/// POST /sql 内部处理函数
///
/// 身份管线（2026-10-01 补齐，此前缺失）：与 `/dsqp` 同源——`resolve_principal`
/// 三源链（会话 → per-user Key → 全局 Key ≡ super_admin）解析请求身份，
/// `scope` 注入 task-local 供下游 RBAC/审计读取。主 router 路径传真实
/// `api_key`；SM9 中间件路径身份已由外层 `scope_with_auth` 注入，传 `&None`
/// ——`scope(None)` 直接透传不覆盖外层身份（principal_ctx 嵌套语义）。
/// 无凭证请求以 anonymous 进入：SQL 执行器闸门（dispatch_guard）fail-closed。
#[cfg(feature = "sql-compat")]
pub async fn handle_sql_post_internal<B>(
    req: Request<B>,
    server: &McpServer,
    api_key: &Option<String>,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    // 身份解析在 body collect 前（into_body 会 move 掉 headers）。
    let auth_principal = crate::mcp::http_security::resolve_principal(&req, api_key).0;
    handle_sql_post_scoped(req, server, auth_principal).await
}

/// 身份已解析的执行体（主路径 / SM9 路径共用）。
#[cfg(feature = "sql-compat")]
async fn handle_sql_post_scoped<B>(
    req: Request<B>,
    server: &McpServer,
    auth_principal: Option<crate::auth::Principal>,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: http_body_util::BodyExt + Send + Unpin,
{
    // A3 修复：照搬 /dsqp 的 body 上限保护（Content-Length 预检 + collect 总大小校验）。
    if let Some(content_len) = req.headers().get("content-length") {
        if let Ok(len_str) = content_len.to_str()
            && let Ok(len) = len_str.parse::<usize>()
            && len > MAX_BODY_SIZE
        {
            let error_resp = SqlResponse::error(format!(
                "Body too large: {} bytes (max {})",
                len, MAX_BODY_SIZE
            ));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp)
                    .unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    }

    // P0 收口：流中封顶（chunked 绕不过，OOM 窗口消除），post-collect
    // 长度检查随之移除。
    let body_bytes = match crate::mcp::http::collect_capped(
        req.into_body(),
        crate::mcp::http::MAX_BODY_BYTES,
    )
    .await
    {
        Ok(b) => b,
        Err(_) => {
            let error_resp = SqlResponse::error(pks_common::i18n::msg(
                "failed to read request body or exceeded the {0} bytes limit",
                &[&crate::mcp::http::MAX_BODY_BYTES.to_string()],
            ));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp)
                    .unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    };
    let mut buf = body_bytes.to_vec();
    let sql_request = match simd_json::serde::from_slice::<SqlRequest>(&mut buf) {
        Ok(req) => req,
        Err(e) => {
            let error_resp = SqlResponse::error(format!("JSON parse failed: {}", e));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp)
                    .unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    };

    // 执行 SQL 查询（身份 scope 内：RBAC/审计/RLS 读到的身份与 HTTP 边界一致）
    let response =
        crate::auth::principal_context::scope(auth_principal, handle_sql_post(sql_request, &server.db))
            .await;

    Ok(json_response(
        StatusCode::OK,
        &serde_json::to_value(&response).unwrap_or_else(|_| json!({"error": "响应序列化失败"})),
    ))
}
