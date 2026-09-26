use super::*;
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

