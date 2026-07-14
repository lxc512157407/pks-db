/// HTTP SQL 兼容性处理
///
/// 提供 SQL 兼容性接口，允许通过 HTTP 执行 SQL 查询。
/// 仅在启用 sql-compat feature 时可用。
use crate::engine::PksDb;
use crate::sql_compat::handler::handle_sql_post;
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
#[cfg(feature = "sql-compat")]
pub async fn handle_sql_post_internal(
    req: Request<hyper::body::Incoming>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    use http_body_util::BodyExt;

    // A3 修复：照搬 /dsqp 的 body 上限保护（Content-Length 预检 + 流式帧累计校验）。
    // 原裸 req.collect() 无上限，鉴权后用户可发超大 SQL body 致 OOM。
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

    let mut body_bytes: Vec<u8> = Vec::new();
    let mut incoming = req.into_body();
    while let Some(frame_result) = incoming.frame().await {
        let frame = match frame_result {
            Ok(frame) => frame,
            Err(e) => {
                let error_resp = SqlResponse::error(format!("请求体读取失败: {}", e));
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &serde_json::to_value(&error_resp)
                        .unwrap_or_else(|_| json!({"error": "序列化失败"})),
                ));
            }
        };
        if let Some(chunk) = frame.data_ref() {
            if body_bytes.len().saturating_add(chunk.len()) > MAX_BODY_SIZE {
                let error_resp =
                    SqlResponse::error(format!("Body too large: exceeds {} bytes", MAX_BODY_SIZE));
                return Ok(json_response(
                    StatusCode::BAD_REQUEST,
                    &serde_json::to_value(&error_resp)
                        .unwrap_or_else(|_| json!({"error": "序列化失败"})),
                ));
            }
            body_bytes.extend_from_slice(chunk);
        }
    }
    let sql_request = match serde_json::from_slice::<SqlRequest>(&body_bytes) {
        Ok(req) => req,
        Err(e) => {
            let error_resp = SqlResponse::error(format!("JSON 解析失败: {}", e));
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &serde_json::to_value(&error_resp)
                    .unwrap_or_else(|_| json!({"error": "序列化失败"})),
            ));
        }
    };

    // 执行 SQL 查询
    let response = handle_sql_post(sql_request, &server.db).await;

    Ok(json_response(
        StatusCode::OK,
        &serde_json::to_value(&response).unwrap_or_else(|_| json!({"error": "响应序列化失败"})),
    ))
}
