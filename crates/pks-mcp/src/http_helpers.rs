//! MCP HTTP 响应构建辅助函数
//!
//! 从 http.rs 拆分，集中管理 HTTP 响应构造逻辑（JSON / SSE / 错误）。

use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

/// GET /health — 健康检查响应
pub fn health_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::OK,
        &json!({
            "status": "ok",
            "server": "pks-db-mcp",
            "version": env!("CARGO_PKG_VERSION"),
            "protocolVersion": "2025-11-25"
        }),
    )
}

/// GET /healthz — K8s liveness probe（无 auth，始终返回 ok）
pub(super) fn k8s_healthz_response() -> Response<Full<Bytes>> {
    json_response(StatusCode::OK, &json!({ "status": "ok" }))
}

/// GET /readyz — K8s readiness probe（无 auth，检查 storage + Raft 是否已初始化）
pub(super) fn k8s_readyz_response(server: &crate::mcp::server::McpServer) -> Response<Full<Bytes>> {
    // Phase 3a: 简化 readiness 检查。
    // - 分布式模式：检查 runtime 是否已初始化
    // - 本地/计算节点模式：HTTP 服务启动即视为 ready
    let ready = if server.db.is_distributed() {
        server.db.distributed().is_some()
    } else {
        true
    };
    let status = if ready { "ready" } else { "not_ready" };
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(code, &json!({ "status": status }))
}

/// GET /metrics — Prometheus 0.0.4 文本格式指标端点（plan50 WP3）
///
/// 拉模式聚合：主体复用 `MonitoringSystem::export_prometheus_metrics`
/// （既有完整指标族：queries/errors/latency histogram/cache），追加
/// replication lag 段——从 distributed runtime 的 replication_lag_snapshot
/// （CR-2026-09-08-#8 观测面）现算。零后台埋点线程，无写路径开销。
///
/// lag 口径 = leader commit_index - follower match_index（跨节点索引比对，
/// 非本地 apply 积压）；单节点/未启用 distributed 时 lag 族缺席。
pub(super) fn prometheus_metrics_response(
    server: &crate::mcp::server::McpServer,
) -> Response<Full<Bytes>> {
    let mut body = server.db.executor.metrics.export_prometheus_metrics();

    // 复制延迟（拉模式）：distributed runtime 现算追加
    #[cfg(feature = "distributed")]
    if let Some(rt) = server.db.distributed() {
        let lags = rt.replication_lag_snapshot();
        if !lags.is_empty() {
            body.push_str(
                "# HELP pks_replication_lag_entries Raft replication lag in log entries (leader commit_index - follower match_index).\n\
                 # TYPE pks_replication_lag_entries gauge\n",
            );
            for (shard, commit, peers) in lags {
                for (node, match_index) in peers {
                    body.push_str(&format!(
                        "pks_replication_lag_entries{{shard=\"{}\",node=\"node-{}\"}} {}\n",
                        shard.0,
                        node.0,
                        commit.saturating_sub(match_index)
                    ));
                }
            }
        }
    }

    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/plain; version=0.0.4; charset=utf-8")
        .body(Full::new(Bytes::from(body)))
        .unwrap_or_else(|_| {
            Response::new(Full::new(Bytes::from(
                "# HELP pks_metrics_render_error metrics render failed\n# TYPE pks_metrics_render_error gauge\npks_metrics_render_error 1\n",
            )))
        })
}

/// SSE 心跳响应（text/event-stream）
pub fn sse_heartbeat_response() -> Response<Full<Bytes>> {
    let body = "event: ping\ndata: {}\n\n";
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/event-stream")
        .header("Cache-Control", "no-cache")
        .header("Connection", "keep-alive")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from(body.to_string()))))
}

/// 格式化 SSE event（自 http_sse.rs 迁入——收割时该文件删除，admin 导入
/// 流式进度仍在用此格式化；SSE 标准格式：event/data 逐行 + 空行结束）。
pub fn format_sse_event(event: &str, data: &str) -> String {
    let data_lines: Vec<&str> = data.split('\n').collect();
    let mut result = format!("event: {}\n", event);
    for line in data_lines {
        result.push_str(&format!("data: {}\n", line));
    }
    result.push('\n');
    result
}

/// 401 未授权响应
pub fn unauthorized_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::UNAUTHORIZED,
        &json!({
            "error": "Unauthorized",
            "message": "Missing or invalid API key. Set Authorization: Bearer <key>"
        }),
    )
}

/// 404 响应
pub fn not_found_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::NOT_FOUND,
        &json!({
            "error": "Not Found",
            "available_endpoints": ["/mcp", "/health"]
        }),
    )
}

/// 429 速率限制响应
pub(super) fn rate_limited_response() -> Response<Full<Bytes>> {
    json_response(
        StatusCode::TOO_MANY_REQUESTS,
        &json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": -32000, "message": "Too many requests. Please retry later." }
        }),
    )
}

/// JSON 响应（无 session）
pub fn json_response(status: StatusCode, body: &serde_json::Value) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}

/// JSON 响应（带 Mcp-Session-Id header）
pub fn session_json_response(
    status: StatusCode,
    body: &serde_json::Value,
    session_id: &str,
) -> Response<Full<Bytes>> {
    let json_str = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    Response::builder()
        .status(status)
        .header("Content-Type", "application/json")
        .header("Mcp-Session-Id", session_id)
        .body(Full::new(Bytes::from(json_str)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("{}"))))
}

#[cfg(all(test, feature = "http-server"))]
mod metrics_endpoint_tests {
    //! plan50 WP3：/metrics 端点响应构造测试

    use super::prometheus_metrics_response;
    use crate::engine::PksDb;
    use crate::mcp::server::McpServer;

    #[tokio::test]
    async fn single_node_metrics_has_base_families_no_lag() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let resp = prometheus_metrics_response(&server);

        assert_eq!(resp.status(), hyper::StatusCode::OK);
        assert_eq!(
            resp.headers().get("content-type").unwrap(),
            "text/plain; version=0.0.4; charset=utf-8"
        );

        let body = http_body_util::BodyExt::collect(resp.into_body())
            .await
            .unwrap()
            .to_bytes();
        let text = String::from_utf8(body.to_vec()).unwrap();
        // 基础指标族（MonitoringSystem 既有渲染）
        assert!(text.contains("# TYPE pks_queries_total counter"), "{text}");
        assert!(
            !text.contains("pks_replication_lag_entries"),
            "单节点不应输出 lag 指标族: {text}"
        );
    }
}
