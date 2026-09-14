//! 监控 API 端点
//!
//! 提供 HTTP 接口访问监控指标和健康状态

use crate::monitoring::{HealthStatusValue, MonitoringSystem};
use serde::{Deserialize, Serialize};

/// 监控 API 请求
#[derive(Debug, Deserialize)]
pub struct MonitoringRequest {
    /// 请求类型
    pub request_type: MonitoringRequestType,
}

/// 监控请求类型
#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitoringRequestType {
    /// 获取性能指标
    Metrics,
    /// 获取健康状态
    Health,
    /// 获取 Prometheus 格式指标
    Prometheus,
}

/// 监控 API 响应
#[derive(Debug, Serialize)]
pub struct MonitoringResponse {
    pub success: bool,
    pub data: serde_json::Value,
    pub message: Option<String>,
}

impl MonitoringResponse {
    /// 成功响应
    pub fn success(data: serde_json::Value) -> Self {
        Self {
            success: true,
            data,
            message: None,
        }
    }

    /// 错误响应
    pub fn error(message: String) -> Self {
        Self {
            success: false,
            data: serde_json::Value::Null,
            message: Some(message),
        }
    }
}

/// 性能指标响应数据
#[derive(Debug, Serialize)]
pub struct PerformanceMetricsData {
    /// 总查询数
    pub total_queries: u64,
    /// 总错误数
    pub total_errors: u64,
    /// 总延迟（微秒）
    pub total_latency_us: u64,
    /// 平均延迟（微秒）
    pub avg_latency_us: u64,
    /// P50 延迟（微秒）
    pub p50_latency_us: Option<u64>,
    /// P95 延迟（微秒）
    pub p95_latency_us: Option<u64>,
    /// P99 延迟（微秒）
    pub p99_latency_us: Option<u64>,
    /// 缓存命中数
    pub cache_hits: u64,
    /// 缓存未命中数
    pub cache_misses: u64,
    /// 缓存命中率
    pub cache_hit_rate: f64,
    /// QPS（每秒查询数）
    pub qps: f64,
}

/// 健康状态响应数据
#[derive(Debug, Serialize)]
pub struct HealthStatusData {
    /// 整体状态
    pub status: String,
    /// 运行时长（秒）
    pub uptime_secs: u64,
    /// 总查询数
    pub total_queries: u64,
    /// 错误率（0-1）
    pub error_rate: f64,
    /// 平均延迟（毫秒）
    pub avg_latency_ms: f64,
    /// 缓存命中率（0-1）
    pub cache_hit_rate: f64,
}

impl MonitoringSystem {
    /// 处理监控 API 请求
    pub fn handle_monitoring_request(&self, request: MonitoringRequest) -> MonitoringResponse {
        match request.request_type {
            MonitoringRequestType::Metrics => {
                let snapshot = self.performance_snapshot();
                let uptime = self.uptime_secs();

                // 计算 QPS
                let qps = if uptime > 0 {
                    snapshot.total_queries as f64 / uptime as f64
                } else {
                    0.0
                };

                // 计算平均延迟
                let avg_latency_us = snapshot
                    .total_latency_us
                    .checked_div(snapshot.total_queries)
                    .unwrap_or(0);

                // 提取百分位数
                let p50_latency_us = snapshot
                    .latency_percentiles
                    .iter()
                    .find(|(p, _)| *p == 0.5)
                    .map(|(_, v)| *v);
                let p95_latency_us = snapshot
                    .latency_percentiles
                    .iter()
                    .find(|(p, _)| *p == 0.95)
                    .map(|(_, v)| *v);
                let p99_latency_us = snapshot
                    .latency_percentiles
                    .iter()
                    .find(|(p, _)| *p == 0.99)
                    .map(|(_, v)| *v);

                // 计算缓存命中率
                let total_cache_accesses = snapshot.cache_hits + snapshot.cache_misses;
                let cache_hit_rate = if total_cache_accesses > 0 {
                    snapshot.cache_hits as f64 / total_cache_accesses as f64
                } else {
                    0.0
                };

                let metrics_data = PerformanceMetricsData {
                    total_queries: snapshot.total_queries,
                    total_errors: snapshot.total_errors,
                    total_latency_us: snapshot.total_latency_us,
                    avg_latency_us,
                    p50_latency_us,
                    p95_latency_us,
                    p99_latency_us,
                    cache_hits: snapshot.cache_hits,
                    cache_misses: snapshot.cache_misses,
                    cache_hit_rate,
                    qps,
                };

                MonitoringResponse::success(
                    serde_json::to_value(metrics_data).unwrap_or(serde_json::Value::Null),
                )
            }

            MonitoringRequestType::Health => {
                let health = self.health_status();
                let status_str = match health.status {
                    HealthStatusValue::Healthy => "healthy",
                    HealthStatusValue::Warning => "warning",
                    HealthStatusValue::Critical => "critical",
                };

                let health_data = HealthStatusData {
                    status: status_str.to_string(),
                    uptime_secs: health.uptime_secs,
                    total_queries: health.total_queries,
                    error_rate: health.error_rate,
                    avg_latency_ms: health.avg_latency_ms,
                    cache_hit_rate: health.cache_hit_rate,
                };

                MonitoringResponse::success(
                    serde_json::to_value(health_data).unwrap_or(serde_json::Value::Null),
                )
            }

            MonitoringRequestType::Prometheus => {
                let prometheus_metrics = self.export_prometheus_metrics();
                MonitoringResponse::success(serde_json::json!({
                    "prometheus_metrics": prometheus_metrics
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // === MonitoringResponse 构造 ===

    #[test]
    fn response_success_shape() {
        let r = MonitoringResponse::success(serde_json::json!({"k": 1}));
        assert!(r.success);
        assert_eq!(r.data["k"], 1);
        assert!(r.message.is_none());
    }

    #[test]
    fn response_error_shape() {
        let r = MonitoringResponse::error("boom".into());
        assert!(!r.success);
        assert!(r.data.is_null());
        assert_eq!(r.message.as_deref(), Some("boom"));
    }

    // === 三类监控请求端到端（MonitoringSystem 全链）===

    #[test]
    fn metrics_request_reports_counters() {
        let sys = MonitoringSystem::new(Default::default());
        // 3 成功 + 1 失败，延迟 100+200+300+50
        sys.record_query("select", true, 100);
        sys.record_query("select", true, 200);
        sys.record_query("insert", true, 300);
        sys.record_query("delete", false, 50);

        let resp = sys.handle_monitoring_request(MonitoringRequest {
            request_type: MonitoringRequestType::Metrics,
        });
        assert!(resp.success);
        assert_eq!(resp.data["total_queries"], 4);
        assert_eq!(resp.data["total_errors"], 1);
        assert_eq!(resp.data["total_latency_us"], 650);
        assert_eq!(resp.data["avg_latency_us"], 162); // 650/4 截断
    }

    #[test]
    fn metrics_request_cache_hit_rate() {
        let sys = MonitoringSystem::new(Default::default());
        // 3 命中 1 未命中 → 0.75
        sys.record_cache_hit("approx", true);
        sys.record_cache_hit("approx", true);
        sys.record_cache_hit("row", true);
        sys.record_cache_hit("row", false);

        let resp = sys.handle_monitoring_request(MonitoringRequest {
            request_type: MonitoringRequestType::Metrics,
        });
        let rate = resp.data["cache_hit_rate"].as_f64().unwrap();
        assert!((rate - 0.75).abs() < 1e-9, "命中率应为 0.75，实际 {rate}");
        assert_eq!(resp.data["cache_hits"], 3);
        assert_eq!(resp.data["cache_misses"], 1);
    }

    #[test]
    fn health_request_reports_status() {
        let sys = MonitoringSystem::new(Default::default());
        sys.record_query("select", true, 10);

        let resp = sys.handle_monitoring_request(MonitoringRequest {
            request_type: MonitoringRequestType::Health,
        });
        assert!(resp.success);
        // 空载 + 全成功 → healthy
        assert_eq!(resp.data["status"], "healthy");
        assert_eq!(resp.data["total_queries"], 1);
        assert_eq!(resp.data["error_rate"], 0.0);
    }

    #[test]
    fn health_request_high_error_rate_flags_critical_or_warning() {
        let sys = MonitoringSystem::new(Default::default());
        // 10 查询 9 失败 → 错误率 0.9 → critical/warning（非 healthy）
        for i in 0..10 {
            sys.record_query("select", i == 0, 10);
        }
        let resp = sys.handle_monitoring_request(MonitoringRequest {
            request_type: MonitoringRequestType::Health,
        });
        let status = resp.data["status"].as_str().unwrap();
        assert_ne!(status, "healthy", "90% 错误率不应报 healthy：{status}");
    }

    #[test]
    fn prometheus_request_exports_text() {
        let sys = MonitoringSystem::new(Default::default());
        sys.record_query("select", true, 100);

        let resp = sys.handle_monitoring_request(MonitoringRequest {
            request_type: MonitoringRequestType::Prometheus,
        });
        assert!(resp.success);
        let text = resp.data["prometheus_metrics"].as_str().unwrap_or("");
        assert!(!text.is_empty(), "Prometheus 导出不应为空");
    }

    // === 请求类型 serde 小写约定 ===

    #[test]
    fn request_type_deserializes_lowercase() {
        let req: MonitoringRequest =
            serde_json::from_str(r#"{"request_type": "metrics"}"#).unwrap();
        assert!(matches!(req.request_type, MonitoringRequestType::Metrics));
        let req: MonitoringRequest =
            serde_json::from_str(r#"{"request_type": "health"}"#).unwrap();
        assert!(matches!(req.request_type, MonitoringRequestType::Health));
        let req: MonitoringRequest =
            serde_json::from_str(r#"{"request_type": "prometheus"}"#).unwrap();
        assert!(matches!(req.request_type, MonitoringRequestType::Prometheus));
        // 大写不在 rename_all=lowercase 域 → 拒
        assert!(serde_json::from_str::<MonitoringRequest>(r#"{"request_type": "Metrics"}"#).is_err());
    }
}
