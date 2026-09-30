/// Admin API — TransQL 推理引擎状态
///
/// 端点：
///   GET /api/transql — 查询 TransQL 在线推理引擎的统计信息
///
/// 复用已有的 TransqlEngine::stats() 内部 API，
/// 不引入新逻辑，仅做 HTTP 暴露。
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::ok;

/// GET /api/transql — TransQL 推理引擎状态
pub fn handle_transql_info(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let engine = server.db.executor.transql_engine();
    let lock = match engine.read() {
        Ok(guard) => guard,
        Err(_) => {
            return Ok(json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &super::err(&pks_common::i18n::msg("TransQL engine lock poisoned", &[])),
            ));
        }
    };

    let stats = lock.stats();

    // classifier_stats: HashMap<QueryIntent, usize> → JSON object
    let classifier: serde_json::Map<String, serde_json::Value> = stats
        .classifier_stats
        .iter()
        .map(|(intent, count)| (format!("{:?}", intent), json!(count)))
        .collect();

    let data = json!({
        "inference_count": stats.inference_count,
        "rerank_samples": stats.rerank_samples,
        "current_rerank_weights": stats.current_rerank_weights,
        "classifier_stats": classifier,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}
