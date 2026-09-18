//! PKS-DB 增强监控系统
//!
//! 提供企业级可观测性：
//! 1. 性能指标收集（P50/P95/P99延迟、QPS、错误率）
//! 2. 缓存效率监控（命中率、预热统计）
//! 3. 系统资源监控（内存、CPU、I/O）
//! 4. 分布式追踪支持
//! 5. 指标导出（Prometheus格式）

pub mod api;
pub mod histogram;
pub mod logger;
pub mod metrics;
pub mod tracer;

// Plan34 S1 随迁复活：原根包 src/monitoring/metrics_tests.rs 为无挂载死文件
// （e326611c〔sha 验伪 2026-09-18〕 测试重构遗留），随域迁入后补声明为本 crate 内嵌测试。
#[cfg(test)]
mod metrics_tests;

// 重新导出核心类型
pub use histogram::{Histogram, LatencyHistogram};
pub use logger::StructuredLogger;
pub use metrics::{MonitoringSystem, PerformanceMetrics};
// 慢查询日志（plan31 2.2：慢查询页数据源）
pub use metrics::{SlowQueryLog, SlowQueryRecord};
pub use tracer::{QueryTracer, TraceContext};

// 导出快照类型
pub use metrics::{HealthStatus, HealthStatusValue, PerformanceSnapshot};

// 导出API类型
pub use api::{
    HealthStatusData, MonitoringRequest, MonitoringRequestType, MonitoringResponse,
    PerformanceMetricsData,
};

/// 监控系统配置
#[derive(Debug, Clone)]
pub struct MonitoringConfig {
    /// 是否启用性能监控
    pub enable_performance: bool,
    /// 是否启用缓存监控
    pub enable_cache: bool,
    /// 是否启用结构化日志
    pub enable_logging: bool,
    /// 是否启用分布式追踪
    pub enable_tracing: bool,
    /// 指标保留时间（秒）
    pub metrics_retention_secs: u64,
    /// 直方图精度（百分位数）
    pub histogram_percentiles: Vec<f64>,
    /// 慢查询阈值（毫秒）。超过此值的查询以 WARN 级别记录（含 trace_id + table）。
    /// 默认 100ms。
    pub slow_query_threshold_ms: u64,
}

impl Default for MonitoringConfig {
    fn default() -> Self {
        Self {
            enable_performance: true,
            enable_cache: true,
            enable_logging: true,
            enable_tracing: false,        // 默认关闭，需要时开启
            metrics_retention_secs: 3600, // 1小时
            histogram_percentiles: vec![0.5, 0.95, 0.99], // P50, P95, P99
            slow_query_threshold_ms: 100, // 100ms
        }
    }
}
