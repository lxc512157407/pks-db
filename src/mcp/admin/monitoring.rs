//! Admin API：监控配置视图（plan26 3.5）。
//!
//! GET /api/monitoring —— 生效配置（运行时覆盖 > 构建期基线）。
//! PUT /api/monitoring —— A 类热调：slow_query_threshold_ms 原子覆盖即时生效；
//!                        enable_* 开关与 logger/tracer 构建绑定（C 类，重启生效）。
//!
//! 数据源是 McpServer.db.executor.metrics（每 executor 独立 MonitoringSystem）。

use super::{err, ok};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

/// GET /api/monitoring
pub fn handle_get_monitoring(
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let cfg = server.db.executor.metrics.effective_config();
    let data = json!({
        "enable_performance": cfg.enable_performance,
        "enable_cache": cfg.enable_cache,
        "enable_logging": cfg.enable_logging,
        "enable_tracing": cfg.enable_tracing,
        "metrics_retention_secs": cfg.metrics_retention_secs,
        "histogram_percentiles": cfg.histogram_percentiles,
        "slow_query_threshold_ms": cfg.slow_query_threshold_ms,
        "notes": "slow_query_threshold_ms hot-swappable (A); enable_* toggles bound to logger/tracer construction (C, restart required)",
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// PUT /api/monitoring —— Body: { "slow_query_threshold_ms": u64 }
///
/// 只热调 A 类阈值；0 = 解除覆盖回落基线。
pub async fn handle_put_monitoring<B>(
    req: hyper::Request<B>,
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error>
where
    B: BodyExt + Send + Unpin,
    B::Error: std::fmt::Display,
{
    let collected = match req.into_body().collect().await {
        Ok(c) => c.to_bytes(),
        Err(_) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err("Body read error"),
            ))
        }
    };
    let body: serde_json::Value = match serde_json::from_slice(&collected) {
        Ok(v) => v,
        Err(e) => {
            return Ok(json_response(
                StatusCode::BAD_REQUEST,
                &err(&format!("Invalid JSON: {e}")),
            ))
        }
    };

    let Some(v) = body.get("slow_query_threshold_ms") else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("missing field: slow_query_threshold_ms"),
        ));
    };
    let Some(t) = v.as_u64() else {
        return Ok(json_response(
            StatusCode::BAD_REQUEST,
            &err("slow_query_threshold_ms must be a non-negative integer"),
        ));
    };

    server
        .db
        .executor
        .metrics
        .set_slow_query_threshold(t);

    let cfg = server.db.executor.metrics.effective_config();
    let data = json!({
        "slow_query_threshold_ms": cfg.slow_query_threshold_ms,
        "message": format!(
            "slow query threshold updated to {}ms (runtime override, reverts on restart)",
            cfg.slow_query_threshold_ms
        ),
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}
