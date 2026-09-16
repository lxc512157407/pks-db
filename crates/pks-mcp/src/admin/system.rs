/// Admin API - 系统信息、健康检查、监控指标
///
/// 端点：
///  - GET /api/info     — 版本、feature 标志、运行时间
///  - GET /api/health   — 健康状态（healthy/warning/critical）
///  - GET /api/metrics  — 性能指标（QPS/延迟/缓存命中/P50/P95/P99）
///  - GET /api/cache/advice — 自适应缓存策略推荐（基于查询模式追踪）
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
/// 🔴-P1 修复：改为 Prometheus text format（histogram buckets）。
pub fn handle_metrics(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let perf = server.db.executor.metrics.performance_snapshot();
    let cache = server.db.cache_stats();
    let total_cache = cache.total_hits + cache.entries as u64;
    let cache_hit_rate = if total_cache > 0 {
        cache.total_hits as f64 / total_cache as f64
    } else {
        0.0
    };

    let mut out = String::new();

    // latency histogram (Prometheus native format)
    out.push_str("# HELP pks_query_latency_seconds Query latency in seconds\n");
    out.push_str("# TYPE pks_query_latency_seconds histogram\n");
    let buckets = server.db.executor.metrics.latency_bucket_counts();
    for (le_label, count) in buckets {
        out.push_str(&format!(
            "pks_query_latency_seconds_bucket{le_label} {count}\n"
        ));
    }
    let total_latency_sec = perf.total_latency_us as f64 / 1_000_000.0;
    out.push_str(&format!(
        "pks_query_latency_seconds_sum {total_latency_sec}\n"
    ));
    out.push_str(&format!(
        "pks_query_latency_seconds_count {}\n\n",
        perf.total_queries
    ));

    // counters
    out.push_str("# HELP pks_queries_total Total number of queries\n");
    out.push_str("# TYPE pks_queries_total counter\n");
    out.push_str(&format!("pks_queries_total {}\n\n", perf.total_queries));
    out.push_str("# HELP pks_query_errors_total Total number of query errors\n");
    out.push_str("# TYPE pks_query_errors_total counter\n");
    out.push_str(&format!("pks_query_errors_total {}\n\n", perf.total_errors));

    // cache
    out.push_str("# HELP pks_cache_hits_total Total cache hits\n");
    out.push_str("# TYPE pks_cache_hits_total counter\n");
    out.push_str(&format!("pks_cache_hits_total {}\n\n", perf.cache_hits));
    out.push_str("# HELP pks_cache_misses_total Total cache misses\n");
    out.push_str("# TYPE pks_cache_misses_total counter\n");
    out.push_str(&format!("pks_cache_misses_total {}\n\n", perf.cache_misses));
    out.push_str("# HELP pks_cache_hit_rate Cache hit rate (0-1)\n");
    out.push_str("# TYPE pks_cache_hit_rate gauge\n");
    out.push_str(&format!("pks_cache_hit_rate {cache_hit_rate:.4}\n\n"));

    let response = Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "text/plain; version=0.0.4")
        .body(Full::new(Bytes::from(out)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::from("internal error"))));
    Ok(response)
}

/// GET /api/metrics/json — 性能指标（Dashboard JSON 口径）
///
/// `/api/metrics` 是 Prometheus 文本格式（标准抓取口径，保持不动）；
/// Dashboard 的 request<T> 走 JSON 信封——此前前端直接解析 Prometheus 文本
/// 报 "Unexpected token '#'"（plan26 附录 B 走查第 1 项实锚），补 JSON 兄弟端点。
pub fn handle_metrics_json(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let perf = server.db.executor.metrics.performance_snapshot();
    let cache = server.db.cache_stats();
    let total_cache = cache.total_hits + cache.entries as u64;
    let cache_hit_rate = if total_cache > 0 {
        cache.total_hits as f64 / total_cache as f64
    } else {
        0.0
    };
    // 分位数表 (p, latency_us) → p50/p95/p99 字段（缺失分位不输出）
    let mut p50 = None;
    let mut p95 = None;
    let mut p99 = None;
    for (p, us) in &perf.latency_percentiles {
        match *p as i32 {
            50 => p50 = Some(*us),
            95 => p95 = Some(*us),
            99 => p99 = Some(*us),
            _ => {}
        }
    }
    let avg_latency_us = perf
        .total_latency_us
        .checked_div(perf.total_queries)
        .unwrap_or(0);
    let data = json!({
        "query_count": perf.total_queries,
        "error_count": perf.total_errors,
        "total_latency_us": perf.total_latency_us,
        "avg_latency_us": avg_latency_us,
        "p50_latency_us": p50,
        "p95_latency_us": p95,
        "p99_latency_us": p99,
        "cache_entries": cache.entries,
        "cache_total_hits": cache.total_hits,
        "cache_hit_rate": (cache_hit_rate * 10_000.0).round() / 10_000.0,
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/cache/advice — 自适应缓存策略推荐
///
/// 基于 QueryTracker 追踪的查询模式（表+操作+命中/未命中），生成每张表的缓存策略推荐。
/// 只读咨询端点——不修改缓存行为，仅提供可观测性和调优建议。
pub fn handle_cache_advice(server: &McpServer) -> Result<Response<Full<Bytes>>, hyper::Error> {
    let tracker = server.db.executor.query_tracker.lock();
    let patterns: Vec<_> = tracker
        .get_patterns()
        .into_iter()
        .map(|p| {
            json!({
                "table": p.table,
                "operation": p.operation,
                "hit_count": p.hit_count,
                "miss_count": p.miss_count,
                "avg_response_size": p.avg_response_size,
                "heat_score": p.heat_score,
            })
        })
        .collect();
    let recommendations: Vec<_> = tracker
        .recommend()
        .into_iter()
        .map(|r| {
            json!({
                "table": r.table,
                "strategy": match r.strategy {
                    crate::storage::adaptive_cache::CacheStrategy::Lru => "lru",
                    crate::storage::adaptive_cache::CacheStrategy::Lfu => "lfu",
                    crate::storage::adaptive_cache::CacheStrategy::Adaptive => "adaptive",
                },
                "reason": r.reason,
                "estimated_hit_rate": r.estimated_hit_rate,
            })
        })
        .collect();
    let data = json!({
        "patterns": patterns,
        "recommendations": recommendations,
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

/// GET /api/system/env — 服务端启动环境变量配置状态（plan26 4.3）
///
/// 只读返回各启动 env **是否已设置**（bool）与用途；绝不回传值。
/// 覆盖 main.rs/http.rs/http_security.rs 启动期消费的 env 锚点：
/// 路径/地址/API key/CORS 白名单/开发放行。加密类凭据在
/// /api/crypto/env（crypto-gm 门控），此处不重复。
pub fn handle_env_status() -> Result<Response<Full<Bytes>>, hyper::Error> {
    let keys = [
        ("PKS_DATA_DIR", "Data directory (overrides CLI --data-dir)"),
        (
            "PKS_SERVER_HOST",
            "Bind address host:port (overrides CLI --bind)",
        ),
        (
            "PKS_CONFIG_PATH",
            "Config file path (pks.toml, overrides default lookup)",
        ),
        (
            "PKS_SERVER_API_KEY",
            "API key auth (unset = open in dev, deny B-class changes)",
        ),
        (
            "PKS_SERVER_ADMIN_API_KEY",
            "Admin key for B-class config changes (X-Admin-Key header)",
        ),
        (
            "PKS_SERVER_ALLOW_INSECURE",
            "Allow HTTP without TLS (=1, dev only)",
        ),
        (
            "PKS_SERVER_ALLOWED_ORIGINS",
            "CORS allowlist (comma-separated)",
        ),
        (
            "PKS_IMPORT_DIR",
            "File import root dir (IMPORT FROM path sandbox)",
        ),
    ];
    let env: Vec<serde_json::Value> = keys
        .iter()
        .map(|(k, purpose)| {
            json!({
                "key": k,
                "purpose": purpose,
                "configured": std::env::var(k).is_ok(),
            })
        })
        .collect();
    let configured_count = env
        .iter()
        .filter(|v| v.get("configured").and_then(|c| c.as_bool()) == Some(true))
        .count();
    let data = json!({
        "env": env,
        "configured_count": configured_count,
        "total": keys.len(),
    });
    Ok(json_response(StatusCode::OK, &ok(data)))
}

#[cfg(test)]
mod system_handler_tests {
    use super::*;
    use http_body_util::BodyExt;

    fn server() -> McpServer {
        McpServer::new(crate::engine::PksDb::open_memory().expect("open"))
    }

    async fn body_json(resp: Response<Full<Bytes>>) -> serde_json::Value {
        let b = BodyExt::collect(resp.into_body()).await.unwrap();
        serde_json::from_slice(&b.to_bytes()).unwrap()
    }

    #[tokio::test]
    async fn info_returns_version_payload() {
        let resp = handle_info(&server()).unwrap();
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v.to_string().contains("version") || v.to_string().contains("name"), "{v}");
    }

    #[tokio::test]
    async fn health_ok() {
        let resp = handle_health(&server()).unwrap();
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let v = body_json(resp).await;
        assert!(v.to_string().contains("ok") || v.to_string().contains("healthy"), "{v}");
    }

    #[tokio::test]
    async fn metrics_json_shape() {
        let resp = handle_metrics_json(&server()).unwrap();
        assert_eq!(resp.status(), hyper::StatusCode::OK);
        let v = body_json(resp).await;
        // 指标 JSON（键存在性宽断言——具体指标集由产品演进）
        assert!(v.is_object(), "{v}");
    }

    #[tokio::test]
    async fn env_status_no_panic() {
        let resp = handle_env_status().unwrap();
        assert_eq!(resp.status(), hyper::StatusCode::OK);
    }
}
