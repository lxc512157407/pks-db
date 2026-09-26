use super::*;
use crate::monitoring::logger::StructuredLogger;
use crate::monitoring::tracer::QueryTracer;
use crate::monitoring::MonitoringConfig;
use crate::monitoring::TraceContext;
/// 监控系统主结构
pub struct MonitoringSystem {
    /// 性能指标
    pub(crate) performance: PerformanceMetrics,
    /// 配置
    config: MonitoringConfig,
    /// 结构化日志器
    logger: Option<Arc<StructuredLogger>>,
    /// 分布式追踪器
    tracer: Option<Arc<QueryTracer>>,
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
    pub fn new(config: MonitoringConfig) -> Self {
        let logger = if config.enable_logging {
            Some(Arc::new(StructuredLogger::new()))
        } else {
            None
        };

        let tracer = if config.enable_tracing {
            Some(Arc::new(QueryTracer::new()))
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
        Self::new(MonitoringConfig::default())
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
    pub fn effective_config(&self) -> MonitoringConfig {
        MonitoringConfig {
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
    pub fn create_trace_context(&self, query: &str) -> Option<TraceContext> {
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

