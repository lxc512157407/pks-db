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
                let avg_latency_us = if snapshot.total_queries > 0 {
                    snapshot.total_latency_us / snapshot.total_queries
                } else {
                    0
                };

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
