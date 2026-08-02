/// Admin API - 系统信息、健康检查、监控指标
///
/// 端点：
///  - GET /api/info     — 版本、feature 标志、运行时间
///  - GET /api/health   — 健康状态（healthy/warning/critical）
///  - GET /api/metrics  — 性能指标（QPS/延迟/缓存命中）
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Response, StatusCode};
use serde_json::json;

use crate::mcp::http_helpers::json_response;
use crate::mcp::server::McpServer;

use super::ok;

/// GET /api/info — 服务器元信息
pub fn handle_info(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let tables = server.db.list_tables();
    let entity_count = tables.len();
    let cache = server.db.cache_stats();

    let data = json!({
        "name": "pks-db",
        "version": env!("CARGO_PKG_VERSION"),
        "rust_version": env!("CARGO_PKG_RUST_VERSION"),
        "tables": tables,
        "table_count": entity_count,
        "cache": {
            "entries": cache.entries,
            "total_hits": cache.total_hits,
        }
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/health — 健康检查
///
/// 复用 `monitoring::api::MonitoringRequestType::Health` 模式：
/// 直接读取 `PksMetrics` 实例快照并计算健康度。
pub fn handle_health(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let metrics = server.db.executor.metrics.snapshot();
    let total = metrics.query_count;
    let errors = metrics.error_count;
    let error_rate = if total > 0 {
        errors as f64 / total as f64
    } else {
        0.0
    };
    let avg_latency_us = if total > 0 {
        metrics.total_latency_us / total
    } else {
        0
    };
    let status = if error_rate > 0.1 {
        "critical"
    } else if error_rate > 0.01 {
        "warning"
    } else {
        "healthy"
    };

    let data = json!({
        "status": status,
        "query_count": total,
        "error_count": errors,
        "error_rate": error_rate,
        "avg_latency_us": avg_latency_us,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/metrics — 性能指标
///
/// 返回 query_count / error_count / total_latency_us / avg_latency_us
/// （与 `src/metrics.rs::MetricsSnapshot` 字段对齐）
pub fn handle_metrics(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let snap = server.db.executor.metrics.snapshot();
    let avg = if snap.query_count > 0 {
        snap.total_latency_us / snap.query_count
    } else {
        0
    };
    let cache = server.db.cache_stats();
    let cache_hit_rate = if cache.total_hits + cache.entries as u64 > 0 {
        cache.total_hits as f64 / (cache.total_hits + cache.entries as u64) as f64
    } else {
        0.0
    };

    let data = json!({
        "query_count": snap.query_count,
        "error_count": snap.error_count,
        "total_latency_us": snap.total_latency_us,
        "avg_latency_us": avg,
        "cache_entries": cache.entries,
        "cache_total_hits": cache.total_hits,
        "cache_hit_rate": cache_hit_rate,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}