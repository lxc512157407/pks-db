/// Admin API - 系统信息、健康检查、监控指标
///
/// 端点：
///  - GET /api/info     — 版本、feature 标志、运行时间
///  - GET /api/health   — 健康状态（healthy/warning/critical）
///  - GET /api/metrics  — 性能指标（QPS/延迟/缓存命中/P50/P95/P99）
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
/// 基于 MonitoringSystem::health_status() 计算健康度。
pub fn handle_health(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let health = server.db.executor.metrics.health_status();
    let status = match health.status {
        crate::monitoring::HealthStatusValue::Healthy => "healthy",
        crate::monitoring::HealthStatusValue::Warning => "warning",
        crate::monitoring::HealthStatusValue::Critical => "critical",
    };

    let data = json!({
        "status": status,
        "uptime_secs": health.uptime_secs,
        "query_count": health.total_queries,
        "error_count": (health.total_queries as f64 * health.error_rate).round() as u64,
        "error_rate": health.error_rate,
        "avg_latency_us": (health.avg_latency_ms * 1000.0).round() as u64,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/metrics — 性能指标
///
/// 基于 MonitoringSystem::performance_snapshot() 返回 enriched metrics。
pub fn handle_metrics(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let perf = server.db.executor.metrics.performance_snapshot();
    let avg = if perf.total_queries > 0 {
        perf.total_latency_us / perf.total_queries
    } else {
        0
    };
    let cache = server.db.cache_stats();
    let total_cache = cache.total_hits + cache.entries as u64;
    let cache_hit_rate = if total_cache > 0 {
        cache.total_hits as f64 / total_cache as f64
    } else {
        0.0
    };

    let p50 = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.5).map(|(_, v)| *v);
    let p95 = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.95).map(|(_, v)| *v);
    let p99 = perf.latency_percentiles.iter().find(|(p, _)| *p == 0.99).map(|(_, v)| *v);

    let data = json!({
        "query_count": perf.total_queries,
        "error_count": perf.total_errors,
        "total_latency_us": perf.total_latency_us,
        "avg_latency_us": avg,
        "p50_latency_us": p50,
        "p95_latency_us": p95,
        "p99_latency_us": p99,
        "cache_entries": cache.entries,
        "cache_total_hits": cache.total_hits,
        "cache_hit_rate": cache_hit_rate,
    });

    Ok(json_response(StatusCode::OK, &ok(data)))
}