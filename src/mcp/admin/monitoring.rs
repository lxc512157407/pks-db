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

/// GET /api/queries/slow —— 慢查询环形日志快照（plan31 2.2：慢查询页数据源）。
///
/// 返回最新在前的记录列表 + 生效阈值 + 环形容量口径。判定线与 PUT
/// /api/monitoring 的热调阈值实时联动（同一 AtomicU64 覆盖层）。
/// DELETE 同路径清空日志（A 类只读观测数据的重置，无 confirm 要求——
/// 清的是内存环形缓冲，不落任何持久层）。
pub fn handle_get_slow_queries(
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let log = server.db.executor.metrics.slow_query_log();
    let records: Vec<_> = log
        .snapshot()
        .into_iter()
        .map(|r| {
            json!({
                "finished_at_ms": r.finished_at_ms,
                "latency_us": r.latency_us,
                "query_type": r.query_type,
                "table": r.table,
                "success": r.success,
                "trace_id": r.trace_id,
            })
        })
        .collect();
    let data = json!({
        "records": records,
        "count": log.len(),
        "total_slow_ever": log.total_slow(),
        "slow_query_threshold_ms": server.db.executor.metrics.effective_slow_query_threshold_ms(),
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// DELETE /api/queries/slow —— 清空慢查询环形日志。
pub fn handle_clear_slow_queries(
    server: &McpServer,
) -> Result<Response<Full<Bytes>>, hyper::Error> {
    server.db.executor.metrics.slow_query_log().clear();
    let data = json!({ "cleared": true });
    Ok(json_response(StatusCode::OK, &ok(data)))
}
