use super::*;
/// 性能指标快照
#[derive(Debug, Clone)]
pub struct PerformanceSnapshot {
    /// 总查询数
    pub total_queries: u64,
    /// 总错误数
    pub total_errors: u64,
    /// 总延迟（微秒）
    pub total_latency_us: u64,
    /// 延迟百分位数（P50, P95, P99）(秒)
    pub latency_percentiles: Vec<(f64, u64)>,
    /// 缓存命中数
    pub cache_hits: u64,
    /// 缓存未命中数
    pub cache_misses: u64,
}

/// 系统健康状态
#[derive(Debug, Clone, PartialEq)]
pub enum HealthStatusValue {
    Healthy,
    Warning,
    Critical,
}

/// 健康状态详细信息
#[derive(Debug, Clone)]
pub struct HealthStatus {
    /// 整体状态
    pub status: HealthStatusValue,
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

