//! 性能指标收集模块
//!
//! 收集系统运行的关键性能指标

use crate::monitoring::histogram::LatencyHistogram;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

/// 单条慢查询记录（plan31 2.2：慢查询页数据源）。
///
/// 与 `QueryTracker`（表×操作聚合统计）不同，本结构保存**逐条**慢查询事件，
/// 供 dashboard 按 trace_id/table/latency 排查。时间戳是 Unix 毫秒（前端
/// 直接格式化）；不带请求体（可能含敏感过滤值），只有定位所需的最小字段。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SlowQueryRecord {
    /// 完成时刻（Unix epoch 毫秒）
    pub finished_at_ms: u64,
    /// 耗时（微秒）
    pub latency_us: u64,
    /// 操作类型（DSQP 操作名，如 "select"）
    pub query_type: String,
    /// 目标表（部分操作无表，为空串）
    pub table: String,
    /// 是否成功
    pub success: bool,
    /// 请求级追踪 ID（可缺失）
    pub trace_id: Option<String>,
}

/// 慢查询环形日志（有界，默认保留最近 200 条）。
///
/// 满了覆盖最旧记录（VecDeque 环语义），不阻塞查询路径——单 Mutex 短临界区
/// 仅做 push + pop，微秒级；判定/入队都发生在 `record_query_detailed` 内，
/// 该函数本身已在查询完成后的非热路径上。
#[derive(Debug)]
pub struct SlowQueryLog {
    records: Mutex<VecDeque<SlowQueryRecord>>,
    max_records: usize,
    /// 累计被阈值判定为慢查询的总数（含已被环形覆盖的，用于"丢弃了多少"的口径）
    total_slow: AtomicU64,
}

impl SlowQueryLog {
    pub fn new(max_records: usize) -> Self {
        SlowQueryLog {
            records: Mutex::new(VecDeque::with_capacity(max_records.min(1024))),
            max_records: max_records.max(1),
            total_slow: AtomicU64::new(0),
        }
    }

    /// 追加一条慢查询记录（环形覆盖最旧）。
    pub fn push(&self, record: SlowQueryRecord) {
        self.total_slow.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut q) = self.records.lock() {
            if q.len() >= self.max_records {
                q.pop_front();
            }
            q.push_back(record);
        }
    }

    /// 快照（最新在前）。锁中毒时返回空——观测数据不值得让查询路径 panic。
    pub fn snapshot(&self) -> Vec<SlowQueryRecord> {
        self.records
            .lock()
            .map(|q| q.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// 累计慢查询总数（含已被环形覆盖的）。
    pub fn total_slow(&self) -> u64 {
        self.total_slow.load(Ordering::Relaxed)
    }

    /// 当前保留条数。
    pub fn len(&self) -> usize {
        self.records.lock().map(|q| q.len()).unwrap_or(0)
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.records.lock() {
            q.clear();
        }
    }
}

/// 性能指标收集器
pub struct PerformanceMetrics {
    /// 总查询数
    total_queries: AtomicU64,
    /// 总错误数
    total_errors: AtomicU64,
    /// 总延迟（微秒）
    total_latency_us: AtomicU64,
    /// 按查询类型统计
    query_type_stats: RwLock<HashMap<String, QueryTypeStats>>,
    /// 缓存命中数
    cache_hits: AtomicU64,
    /// 缓存未命中数
    cache_misses: AtomicU64,
    /// 延迟直方图
    latency_histogram: LatencyHistogram,
}

/// 查询类型统计
#[derive(Debug, Clone)]
pub struct QueryTypeStats {
    /// 查询次数
    pub count: u64,
    /// 错误次数
    pub errors: u64,
    /// 总延迟（微秒）
    pub total_latency_us: u64,
}

impl PerformanceMetrics {
    /// 创建新的性能指标收集器
    pub fn new() -> Self {
        Self {
            total_queries: AtomicU64::new(0),
            total_errors: AtomicU64::new(0),
            total_latency_us: AtomicU64::new(0),
            query_type_stats: RwLock::new(HashMap::new()),
            cache_hits: AtomicU64::new(0),
            cache_misses: AtomicU64::new(0),
            latency_histogram: LatencyHistogram::new(
                "query_latency".to_string(),
                10000,                                                    // 最多保存10000个样本
                vec![0.5, 0.95, 0.99],                                    // P50, P95, P99
                vec![0.001, 0.005, 0.01, 0.05, 0.1, 0.5, 1.0, 5.0, 15.0], // Prometheus 桶（秒）
            ),
        }
    }

    /// 记录查询完成
    pub fn record_query(&self, query_type: &str, success: bool, latency_us: u64) {
        // 更新全局统计
        self.total_queries.fetch_add(1, Ordering::Relaxed);
        self.total_latency_us
            .fetch_add(latency_us, Ordering::Relaxed);

        if !success {
            self.total_errors.fetch_add(1, Ordering::Relaxed);
        }

        // 更新查询类型统计
        const MAX_QUERY_TYPES: usize = 256;
        let mut stats = if let Ok(s) = self.query_type_stats.write() {
            s
        } else {
            return;
        };
        if stats.len() >= MAX_QUERY_TYPES && !stats.contains_key(query_type) {
            return;
        }
        let type_stat = stats
            .entry(query_type.to_string())
            .or_insert_with(|| QueryTypeStats {
                count: 0,
                errors: 0,
                total_latency_us: 0,
            });

        type_stat.count += 1;
        if !success {
            type_stat.errors += 1;
        }
        type_stat.total_latency_us += latency_us;

        // 记录到直方图
        self.latency_histogram
            .record_latency(std::time::Duration::from_micros(latency_us));
    }

    /// 记录缓存访问。
    ///
    /// 🟡-17b.3 说明：当前实现按**全局**聚合 cache hit/miss（所有缓存类型共享计数器），
    /// 不区分 plan/result/filter 等类型。`cache_type` 参数仅用于 trace 级日志观测——
    /// 如需按类型分别观测命中率，需扩展 `PerformanceMetrics` 增加按类型的 AtomicU64。
    pub fn record_cache_hit(&self, cache_type: &str, hit: bool) {
        if hit {
            self.cache_hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.cache_misses.fetch_add(1, Ordering::Relaxed);
        }
        tracing::trace!(cache_type, hit, "cache access");
    }

    /// 获取延迟直方图的 Prometheus bucket 计数（供 /metrics 导出）
    pub fn latency_bucket_counts(&self) -> Vec<(String, u64)> {
        self.latency_histogram.bucket_counts()
    }

    /// 获取性能快照
    pub fn snapshot(&self) -> super::PerformanceSnapshot {
        let query_stats = if let Ok(s) = self.query_type_stats.read() {
            s
        } else {
            return super::PerformanceSnapshot {
                total_queries: self.total_queries.load(Ordering::Relaxed),
                total_errors: self.total_errors.load(Ordering::Relaxed),
                total_latency_us: self.total_latency_us.load(Ordering::Relaxed),
                latency_percentiles: self.latency_histogram.percentiles(),
                cache_hits: self.cache_hits.load(Ordering::Relaxed),
                cache_misses: self.cache_misses.load(Ordering::Relaxed),
            };
        };

        let mut type_stats_summary = HashMap::new();

        for (query_type, stats) in query_stats.iter() {
            type_stats_summary.insert(query_type.clone(), (stats.count, stats.errors));
        }

        super::PerformanceSnapshot {
            total_queries: self.total_queries.load(Ordering::Relaxed),
            total_errors: self.total_errors.load(Ordering::Relaxed),
            total_latency_us: self.total_latency_us.load(Ordering::Relaxed),
            latency_percentiles: self.latency_histogram.percentiles(),
            cache_hits: self.cache_hits.load(Ordering::Relaxed),
            cache_misses: self.cache_misses.load(Ordering::Relaxed),
        }
    }

    /// 按查询类型获取统计
    pub fn query_type_stats(&self) -> HashMap<String, QueryTypeStats> {
        if let Ok(s) = self.query_type_stats.read() {
            s.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
        } else {
            HashMap::new()
        }
    }

    /// 清空所有统计数据
    pub fn clear(&self) {
        self.total_queries.store(0, Ordering::Relaxed);
        self.total_errors.store(0, Ordering::Relaxed);
        self.total_latency_us.store(0, Ordering::Relaxed);
        self.cache_hits.store(0, Ordering::Relaxed);
        self.cache_misses.store(0, Ordering::Relaxed);
        self.latency_histogram.clear();

        if let Ok(mut stats) = self.query_type_stats.write() {
            stats.clear();
        }
    }
}

impl Default for PerformanceMetrics {
    fn default() -> Self {
        Self::new()
    }
}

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

/// 监控系统主结构
pub struct MonitoringSystem {
    /// 性能指标
    performance: PerformanceMetrics,
    /// 配置
    config: super::MonitoringConfig,
    /// 结构化日志器
    logger: Option<Arc<super::StructuredLogger>>,
    /// 分布式追踪器
    tracer: Option<Arc<super::QueryTracer>>,
    /// 启动时间
    start_time: std::time::Instant,
    /// plan26 3.5：热调参数原子覆盖层（None 字段回落 config 基线）。
    /// slow_query_threshold_ms 是读侧参数（慢查询判定线），运行时可调；
    /// enable_* 开关与 logger/tracer 的存在绑定（构建期决定），不热调。
    slow_query_threshold_runtime: std::sync::atomic::AtomicU64,
    /// 慢查询环形日志（plan31 2.2：GET /api/queries/slow 数据源）。
    slow_query_log: SlowQueryLog,
}

impl MonitoringSystem {
    /// 创建新的监控系统
    pub fn new(config: super::MonitoringConfig) -> Self {
        let logger = if config.enable_logging {
            Some(Arc::new(super::StructuredLogger::new()))
        } else {
            None
        };

        let tracer = if config.enable_tracing {
            Some(Arc::new(super::QueryTracer::new()))
        } else {
            None
        };

        Self {
            performance: PerformanceMetrics::new(),
            config,
            logger,
            tracer,
            start_time: std::time::Instant::now(),
            slow_query_threshold_runtime: std::sync::atomic::AtomicU64::new(0),
            slow_query_log: SlowQueryLog::new(200),
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(super::MonitoringConfig::default())
    }

    /// plan26 3.5：运行时热调慢查询阈值（0 = 解除覆盖回落 config 基线）。
    pub fn set_slow_query_threshold(&self, threshold_ms: u64) {
        self.slow_query_threshold_runtime
            .store(threshold_ms, std::sync::atomic::Ordering::Relaxed);
    }

    /// 生效慢查询阈值（毫秒）：运行时覆盖 > config 基线。
    pub fn effective_slow_query_threshold_ms(&self) -> u64 {
        let t = self
            .slow_query_threshold_runtime
            .load(std::sync::atomic::Ordering::Relaxed);
        if t > 0 {
            t
        } else {
            self.config.slow_query_threshold_ms
        }
    }

    /// 慢查询环形日志句柄（plan31 2.2：admin handler 快照入口）。
    pub fn slow_query_log(&self) -> &SlowQueryLog {
        &self.slow_query_log
    }

    /// 当前配置快照（含热调覆盖后的生效值；GET /api/monitoring 数据源）。
    pub fn effective_config(&self) -> super::MonitoringConfig {
        super::MonitoringConfig {
            slow_query_threshold_ms: self.effective_slow_query_threshold_ms(),
            ..self.config.clone()
        }
    }

    /// 记录查询完成
    pub fn record_query(&self, query_type: &str, success: bool, latency_us: u64) {
        self.record_query_detailed(query_type, success, latency_us, None, "");
    }

    /// 记录查询完成（带 trace_id + table，P1 #4 全链路可观测性）。
    ///
    /// 在 `record_query` 基础上增加：
    /// - `trace_id`：请求级追踪 ID，写入结构化日志供跨行关联。
    /// - `table`：操作的目标表名。
    /// - 慢查询检测：latency 超过 `slow_query_threshold_ms` 时以 WARN 级别记录。
    pub fn record_query_detailed(
        &self,
        query_type: &str,
        success: bool,
        latency_us: u64,
        trace_id: Option<&str>,
        table: &str,
    ) {
        // 性能指标收集（受 enable_performance 门控）
        if self.config.enable_performance {
            self.performance
                .record_query(query_type, success, latency_us);
        }

        // 慢查询环形日志（plan31 2.2）：判定线与 logger 同一阈值（热调生效），
        // 独立于 enable_logging——页面数据源不应随日志开关消失。
        let threshold_us = self.effective_slow_query_threshold_ms() * 1000;
        if latency_us >= threshold_us {
            self.slow_query_log.push(SlowQueryRecord {
                finished_at_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0),
                latency_us,
                query_type: query_type.to_string(),
                table: table.to_string(),
                success,
                trace_id: trace_id.map(|s| s.to_string()),
            });
        }

        // 结构化日志：独立于性能标志——只要 logger 存在就记录。
        // 原实现把日志调用嵌在 enable_performance 块内，导致
        // enable_logging=true + enable_performance=false 时查询日志静默丢失。
        if let Some(ref logger) = self.logger {
            let is_slow = latency_us >= threshold_us;
            logger.log_query_with_trace(query_type, success, latency_us, trace_id, table, is_slow);
        }
    }

    /// 记录缓存命中
    pub fn record_cache_hit(&self, cache_type: &str, hit: bool) {
        // 性能指标收集（受 enable_cache 门控）
        if self.config.enable_cache {
            self.performance.record_cache_hit(cache_type, hit);
        }

        // 结构化日志：独立于缓存标志——只要 logger 存在就记录。
        if let Some(ref logger) = self.logger {
            logger.log_cache_access(cache_type, hit);
        }
    }

    /// 创建新的追踪上下文
    pub fn create_trace_context(&self, query: &str) -> Option<super::TraceContext> {
        self.tracer
            .as_ref()
            .and_then(|tracer| tracer.create_context(query))
    }

    /// 获取性能指标快照
    pub fn performance_snapshot(&self) -> PerformanceSnapshot {
        self.performance.snapshot()
    }

    /// 获取延迟直方图的 Prometheus bucket 计数（供 /metrics 导出）
    pub fn latency_bucket_counts(&self) -> Vec<(String, u64)> {
        self.performance.latency_bucket_counts()
    }

    /// 获取系统健康状态
    pub fn health_status(&self) -> HealthStatus {
        let perf = self.performance_snapshot();

        // 计算错误率
        let error_rate = if perf.total_queries > 0 {
            perf.total_errors as f64 / perf.total_queries as f64
        } else {
            0.0
        };

        // 计算平均延迟
        let avg_latency_ms = perf
            .total_latency_us
            .checked_div(perf.total_queries)
            .map_or(0.0, |v| v as f64 / 1000.0);

        // 计算缓存命中率
        let cache_hit_rate = if perf.cache_hits + perf.cache_misses > 0 {
            perf.cache_hits as f64 / (perf.cache_hits + perf.cache_misses) as f64
        } else {
            0.0
        };

        let status = match (error_rate, avg_latency_ms) {
            (rate, _) if rate > 0.05 => HealthStatusValue::Critical,
            (_, latency) if latency > 1000.0 => HealthStatusValue::Warning,
            _ => HealthStatusValue::Healthy,
        };

        HealthStatus {
            status,
            uptime_secs: self.uptime_secs(),
            total_queries: perf.total_queries,
            error_rate,
            avg_latency_ms,
            cache_hit_rate,
        }
    }

    /// 获取系统运行时间（秒）
    pub fn uptime_secs(&self) -> u64 {
        self.start_time.elapsed().as_secs()
    }

    /// 导出 Prometheus 格式指标
    pub fn export_prometheus_metrics(&self) -> String {
        let mut output = String::new();

        // 系统运行时间
        let uptime = self.uptime_secs();
        output.push_str("# HELP pks_uptime_seconds Uptime in seconds\n");
        output.push_str("# TYPE pks_uptime_seconds gauge\n");
        output.push_str(&format!("pks_uptime_seconds {}\n\n", uptime));

        // 性能指标
        let perf = self.performance_snapshot();
        output.push_str("# HELP pks_queries_total Total number of queries\n");
        output.push_str("# TYPE pks_queries_total counter\n");
        output.push_str(&format!("pks_queries_total {}\n\n", perf.total_queries));

        output.push_str("# HELP pks_query_errors_total Total number of query errors\n");
        output.push_str("# TYPE pks_query_errors_total counter\n");
        output.push_str(&format!("pks_query_errors_total {}\n\n", perf.total_errors));

        output.push_str("# HELP pks_query_latency_seconds Query latency in seconds\n");
        output.push_str("# TYPE pks_query_latency_seconds histogram\n");
        let buckets = self.performance.latency_bucket_counts();
        for (le_label, count) in buckets {
            output.push_str(&format!(
                "pks_query_latency_seconds_bucket{{{le}}} {count}\n",
                le = le_label
            ));
        }
        let total_latency_sec = perf.total_latency_us as f64 / 1_000_000.0;
        output.push_str(&format!(
            "pks_query_latency_seconds_sum {total_latency_sec}\n"
        ));
        output.push_str(&format!(
            "pks_query_latency_seconds_count {}\n\n",
            perf.total_queries
        ));

        output.push_str("# HELP pks_cache_hits_total Total cache hits\n");
        output.push_str("# TYPE pks_cache_hits_total counter\n");
        output.push_str(&format!("pks_cache_hits_total {}\n\n", perf.cache_hits));

        output.push_str("# HELP pks_cache_misses_total Total cache misses\n");
        output.push_str("# TYPE pks_cache_misses_total counter\n");
        output.push_str(&format!("pks_cache_misses_total {}\n\n", perf.cache_misses));

        // 缓存命中率
        let total_cache_accesses = perf.cache_hits + perf.cache_misses;
        if total_cache_accesses > 0 {
            let hit_rate = perf.cache_hits as f64 / total_cache_accesses as f64;
            output.push_str("# HELP pks_cache_hit_rate Cache hit rate (0-1)\n");
            output.push_str("# TYPE pks_cache_hit_rate gauge\n");
            output.push_str(&format!("pks_cache_hit_rate {:.4}\n\n", hit_rate));
        }

        output
    }
}

#[cfg(test)]
mod slow_query_tests {
    use super::*;

    #[test]
    fn slow_query_log_ring_overwrites_oldest() {
        let log = SlowQueryLog::new(3);
        for i in 0..5 {
            log.push(SlowQueryRecord {
                finished_at_ms: i,
                latency_us: 1_000,
                query_type: "select".into(),
                table: format!("t{i}"),
                success: true,
                trace_id: None,
            });
        }
        assert_eq!(log.len(), 3, "ring keeps last 3");
        assert_eq!(log.total_slow(), 5, "total counts evicted too");
        let snap = log.snapshot();
        assert_eq!(snap[0].table, "t4", "newest first");
        assert_eq!(snap[2].table, "t2", "oldest kept is t2");
    }

    #[test]
    fn monitoring_system_records_above_threshold() {
        let sys = MonitoringSystem::new(crate::monitoring::MonitoringConfig {
            enable_logging: false,
            ..Default::default()
        });
        sys.set_slow_query_threshold(1);
        // 500ms 假延迟不可注入（record 用真实 Instant），用阈值 0 = 回落基线不可行——
        // 改为验证判定线联动：阈值 1ms 下手动调用 record_query_detailed，凡 >=1ms 即入队。
        // 本测试机执行耗时通常 >10µs >1ms 阈值，故必入队。
        sys.record_query_detailed("select", true, 2_000, Some("tr-1"), "orders");
        let snap = sys.slow_query_log().snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].query_type, "select");
        assert_eq!(snap[0].table, "orders");
        assert_eq!(snap[0].trace_id.as_deref(), Some("tr-1"));
        // 低于阈值不入队
        sys.record_query_detailed("select", true, 100, None, "orders");
        assert_eq!(sys.slow_query_log().len(), 1, "below threshold not recorded");
    }

    /// health_status 阈值矩阵：错误率 >5% Critical / 平均延迟 >1000ms Warning / 其余 Healthy
    #[test]
    fn health_status_threshold_matrix() {
        // 空系统：零查询 → 全零指标 → Healthy
        let sys = MonitoringSystem::with_defaults();
        let h = sys.health_status();
        assert_eq!(h.status, HealthStatusValue::Healthy, "零流量应为 Healthy");
        assert_eq!(h.total_queries, 0);
        assert_eq!(h.error_rate, 0.0);
        assert_eq!(h.avg_latency_ms, 0.0);
        assert_eq!(h.cache_hit_rate, 0.0);

        // 全成功 + 低延迟 → Healthy
        let sys = MonitoringSystem::with_defaults();
        sys.record_query("select", true, 1_000); // 1ms
        let h = sys.health_status();
        assert_eq!(h.status, HealthStatusValue::Healthy, "低错低延迟应为 Healthy");
        assert_eq!(h.error_rate, 0.0);

        // 错误率 100%（>5%）→ Critical（即便延迟低）
        let sys = MonitoringSystem::with_defaults();
        sys.record_query("select", false, 1_000);
        let h = sys.health_status();
        assert_eq!(h.status, HealthStatusValue::Critical, "错误率超 5% 应 Critical");
        assert_eq!(h.error_rate, 1.0);

        // 错误率恰 5%（1/20）不越线 → 由延迟判定 Healthy
        let sys = MonitoringSystem::with_defaults();
        for _ in 0..19 {
            sys.record_query("select", true, 1_000);
        }
        sys.record_query("select", false, 1_000);
        let h = sys.health_status();
        assert_eq!(h.status, HealthStatusValue::Healthy, "错误率=5% 是边界内（>5% 才 Critical）");

        // 高延迟（>1000ms 平均）且零错误 → Warning
        let sys = MonitoringSystem::with_defaults();
        sys.record_query("select", true, 1_500_000); // 1.5s
        let h = sys.health_status();
        assert_eq!(h.status, HealthStatusValue::Warning, "平均延迟 >1s 应 Warning");
        assert!((h.avg_latency_ms - 1500.0).abs() < 1e-6);
    }

    /// 缓存命中率口径：hits/(hits+misses)，无缓存流量时 0.0
    #[test]
    fn health_status_cache_hit_rate_math() {
        let sys = MonitoringSystem::with_defaults();
        // 无缓存记录 → 0.0
        assert_eq!(sys.health_status().cache_hit_rate, 0.0);

        // 3 hit + 1 miss = 0.75
        for hit in [true, true, true, false] {
            sys.record_cache_hit("page", hit);
        }
        let h = sys.health_status();
        assert!((h.cache_hit_rate - 0.75).abs() < 1e-9, "命中率应为 0.75，实际 {}", h.cache_hit_rate);
    }

    #[test]
    fn clear_resets_ring() {
        let log = SlowQueryLog::new(4);
        log.push(SlowQueryRecord {
            finished_at_ms: 0,
            latency_us: 1,
            query_type: "x".into(),
            table: "t".into(),
            success: true,
            trace_id: None,
        });
        log.clear();
        assert!(log.is_empty());
        assert_eq!(log.total_slow(), 1, "total survives clear (cumulative)");
    }
}

/// PerformanceMetrics 计数聚合与 Prometheus 导出（与 slow_query_tests 互补）。
#[cfg(test)]
mod performance_metrics_tests {
    use super::*;

    fn record(query_type: &str, success: bool, latency_us: u64) -> SlowQueryRecord {
        SlowQueryRecord {
            finished_at_ms: 0,
            latency_us,
            query_type: query_type.into(),
            table: "t".into(),
            success,
            trace_id: None,
        }
    }

    #[test]
    fn record_query_accumulates_global_counters() {
        let m = PerformanceMetrics::new();
        m.record_query("select", true, 100);
        m.record_query("select", false, 300);
        m.record_query("insert", true, 200);

        let snap = m.snapshot();
        assert_eq!(snap.total_queries, 3);
        assert_eq!(snap.total_errors, 1);
        assert_eq!(snap.total_latency_us, 600);
    }

    #[test]
    fn record_query_aggregates_by_type() {
        let m = PerformanceMetrics::new();
        m.record_query("select", true, 100);
        m.record_query("select", false, 50);
        m.record_query("select", true, 250);

        let stats = m.query_type_stats();
        let sel = stats.get("select").expect("select stats present");
        assert_eq!(sel.count, 3);
        assert_eq!(sel.errors, 1);
        assert_eq!(sel.total_latency_us, 400);
        assert!(stats.get("insert").is_none(), "未记录的类型不出现");
    }

    #[test]
    fn cache_hit_miss_counters_split_by_outcome() {
        let m = PerformanceMetrics::new();
        m.record_cache_hit("result", true);
        m.record_cache_hit("result", true);
        m.record_cache_hit("plan", false);

        let snap = m.snapshot();
        assert_eq!(snap.cache_hits, 2);
        assert_eq!(snap.cache_misses, 1);
    }

    #[test]
    fn clear_resets_all_counters() {
        let m = PerformanceMetrics::new();
        m.record_query("select", false, 100);
        m.record_cache_hit("result", false);
        m.clear();

        let snap = m.snapshot();
        assert_eq!(snap.total_queries, 0);
        assert_eq!(snap.total_errors, 0);
        assert_eq!(snap.total_latency_us, 0);
        assert_eq!(snap.cache_hits, 0);
        assert_eq!(snap.cache_misses, 0);
        assert!(m.query_type_stats().is_empty());
    }

    #[test]
    fn query_type_cardinality_capped_at_256() {
        let m = PerformanceMetrics::new();
        for i in 0..300 {
            m.record_query(&format!("q{i}"), true, 1);
        }
        // 前 256 个类型入账，之后的新类型被拒
        assert_eq!(m.query_type_stats().len(), 256);
        // 已有类型仍可继续累计（不因超限被拒）
        m.record_query("q0", true, 1);
        assert_eq!(m.query_type_stats()["q0"].count, 2);
    }

    #[test]
    fn prometheus_export_contains_core_metric_lines() {
        let sys = MonitoringSystem::new(crate::monitoring::MonitoringConfig::default());
        sys.performance.record_query("select", true, 1_500);
        sys.performance.record_cache_hit("result", true);

        let out = sys.export_prometheus_metrics();
        assert!(out.contains("pks_uptime_seconds"), "uptime 行存在");
        assert!(out.contains("pks_queries_total 1"), "总查询行存在");
        assert!(out.contains("pks_cache_hits_total 1"), "命中计数行存在");
        assert!(out.contains("# TYPE pks_query_latency_seconds histogram"), "直方图 TYPE 行存在");
        assert!(out.contains("pks_cache_hit_rate"), "命中率 gauge 在有访问时输出");
    }

    #[test]
    fn slow_query_record_serializes_with_minimal_fields() {
        let r = record("select", false, 5_000);
        let v = serde_json::to_value(&r).expect("SlowQueryRecord 可序列化");
        assert_eq!(v["query_type"], "select");
        assert_eq!(v["latency_us"], 5_000);
        assert_eq!(v["success"], false);
        assert_eq!(v["trace_id"], serde_json::Value::Null, "trace_id 缺失序列化为 null");
    }
}
