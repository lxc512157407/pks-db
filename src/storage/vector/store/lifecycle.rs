//! VectorStore 运行时生命周期追踪
//!
//! A1: 运行时负载追踪（QPS、过滤比例）
//! A15: 搜索延迟、内存估算、数据增长速率

use super::core::VectorStore;

impl VectorStore {
    // ── A1: 运行时负载追踪 ──

    /// A1: 记录一次搜索（由 search() 调用）
    pub(crate) fn record_search(&mut self, has_filter: bool) {
        let now = std::time::Instant::now();
        let cutoff = now
            .checked_sub(std::time::Duration::from_secs(60))
            .unwrap_or(now);
        self.search_timestamps.retain(|t| *t > cutoff);
        self.search_timestamps.push(now);
        self.search_count_since_qps += 1;
        self.total_search_count += 1;
        if has_filter {
            self.filtered_search_count += 1;
        }
        if self.search_count_since_qps >= 10 {
            self.update_qps_cache();
        }
    }

    /// A1: 基于最近搜索时间戳估算 QPS
    pub(crate) fn update_qps_cache(&mut self) {
        self.search_count_since_qps = 0;
        if self.search_timestamps.len() < 2 {
            self.cached_qps = 100.0;
            return;
        }
        let now = std::time::Instant::now();
        let duration = now.duration_since(self.search_timestamps[0]);
        let secs = duration.as_secs_f32().max(0.001);
        let qps = self.search_timestamps.len() as f32 / secs;
        self.cached_qps = self.cached_qps * 0.3 + qps * 0.7;
    }

    /// A1: 估算当前 QPS（由 search() 用于 WorkloadProfile）
    pub(crate) fn estimated_qps(&self) -> f32 {
        self.cached_qps.max(1.0)
    }

    /// A1: 获取最近搜索中的过滤比例
    pub(crate) fn recent_filter_ratio(&self) -> f32 {
        if self.total_search_count == 0 {
            return 0.5;
        }
        self.filtered_search_count as f32 / self.total_search_count as f32
    }

    // ── A15: GPTuner 运行时估算 ──

    /// A15: 获取最近搜索的平均延迟（微秒）
    pub(crate) fn avg_query_latency_us(&self) -> f32 {
        if self.recent_latencies_us.is_empty() {
            return 500.0;
        }
        let sum: u64 = self.recent_latencies_us.iter().sum();
        sum as f32 / self.recent_latencies_us.len() as f32
    }

    /// A15: 记录搜索延迟样本
    pub(crate) fn record_query_latency(&mut self, latency_us: u64) {
        if self.recent_latencies_us.len() >= 64 {
            self.recent_latencies_us.pop_front();
        }
        self.recent_latencies_us.push_back(latency_us);
    }

    /// A15: 估算内存占用（MB）
    pub(crate) fn estimated_memory_mb(&self) -> f32 {
        let bytes = self.len() * self.dim() * 4;
        (bytes as f32 / 1024.0 / 1024.0).max(1.0)
    }

    /// A15: 记录插入事件，用于数据增长速率估算
    pub(crate) fn record_insert_event(&mut self) {
        let now = std::time::Instant::now();
        let cutoff = now
            .checked_sub(std::time::Duration::from_secs(86_400))
            .unwrap_or(now);
        self.insert_timestamps.retain(|t| *t > cutoff);
        self.insert_timestamps.push(now);
    }

    /// A15: 根据最近插入事件估算增长速率（向量/天）
    pub(crate) fn estimated_growth_rate(&self) -> usize {
        self.insert_timestamps.len()
    }
}
