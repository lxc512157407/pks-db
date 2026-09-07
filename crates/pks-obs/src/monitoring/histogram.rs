//! 延迟直方图 - 支持 P50/P95/P99 百分位数统计
//!
//! 使用 HdrHistogram 算法的简化实现，提供高性能的延迟统计

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// 简化的直方图实现
///
/// # 窗口语义（#14 文档化，消费方务必注意）
///
/// 本直方图的统计量分属**两种不同的时间窗口**，混用会得出错误结论：
///
/// | 统计量 | 窗口 | 数据源 | 说明 |
/// |--------|------|--------|------|
/// | [`percentile`](Self::percentile) / [`mean`](Self::mean) | **滑动窗口**（最近 `max_samples` 个样本） | `values` 环形缓冲（`record` 满后循环覆盖旧值） | 只反映近期趋势，遗忘早期数据 |
/// | [`max`](Self::max) / [`min`](Self::min) / [`sample_count`](Self::sample_count) | **全生命周期**（自 `new`/`clear` 起） | 原子计数器（`fetch_max`/`fetch_min`/`fetch_add` 只单调推进） | 累积极值与总计数，永不回退 |
///
/// 例如 `sample_count` 可能远大于 `values.len()`（前者统计全部记录，后者只留最近 `max_samples` 个）。
/// 消费方若需"近窗口的 max/min"，应从 `percentile(1.0)` 或遍历 `values` 自行计算，
/// 而非调用这里的 `max()`/`min()`（那是全生命周期值）。
#[derive(Debug)]
pub struct Histogram {
    /// 名称
    #[allow(dead_code)]
    name: String,
    /// 观察值列表（**滑动窗口**：满 `max_samples` 后循环覆盖旧值，仅保留最近 N 个样本）。
    /// `percentile`/`mean` 基于此缓冲计算。
    values: Arc<RwLock<Vec<Duration>>>,
    /// 采样计数（**全生命周期**：`fetch_add` 只增，覆盖旧值不回退）。
    sample_count: AtomicU64,
    /// 最大样本数（滑动窗口容量，避免内存无限增长）
    max_samples: usize,
    /// 记录的最大值（**全生命周期**，纳秒，`fetch_max` 原子单调推进，O(1) 读取）。
    max_ns: AtomicU64,
    /// 记录的最小值（**全生命周期**，纳秒，`fetch_min` 原子单调推进，O(1) 读取）。
    /// 注意：`min` 一旦记录了某小值，即使该样本被环形覆盖移出窗口也不会抬高
    /// （`fetch_min` 只会取更小值）——这是全生命周期极值的固有特性。
    min_ns: AtomicU64,
}

impl Histogram {
    /// 创建新的直方图
    pub fn new(name: String, max_samples: usize) -> Self {
        Self {
            name,
            values: Arc::new(RwLock::new(Vec::with_capacity(max_samples))),
            sample_count: AtomicU64::new(0),
            max_samples,
            max_ns: AtomicU64::new(0),
            min_ns: AtomicU64::new(u64::MAX),
        }
    }

    /// 记录一个观察值
    pub fn record(&self, value: Duration) {
        let count = self.sample_count.fetch_add(1, Ordering::Relaxed);
        let ns = value.as_nanos() as u64;
        // O(1) 更新 max/min，无需遍历缓冲区
        self.max_ns.fetch_max(ns, Ordering::Relaxed);
        self.min_ns.fetch_min(ns, Ordering::Relaxed);

        // 简化策略：循环覆盖旧值，避免内存无限增长
        let index = (count as usize) % self.max_samples;
        if let Ok(mut values) = self.values.write() {
            if values.len() < self.max_samples {
                values.push(value);
            } else if let Some(slot) = values.get_mut(index) {
                // index < max_samples ≤ values.len()（已满分支），恒在界内
                *slot = value;
            }
        }
    }

    /// 计算百分位数（基于**滑动窗口** `values`：仅最近 `max_samples` 个样本，非全生命周期）。
    pub fn percentile(&self, percentile: f64) -> Option<Duration> {
        if let Ok(values) = self.values.read() {
            if values.is_empty() {
                return None;
            }

            let mut sorted_values: Vec<_> = values.iter().copied().collect();
            sorted_values.sort();

            let index = (sorted_values.len() as f64 * percentile).floor() as usize;
            sorted_values.get(index).copied()
        } else {
            None
        }
    }

    /// 获取样本数量（**全生命周期**：自 `new`/`clear` 起累计，非当前窗口大小；
    /// 当前窗口大小用 `values.len()` 衡量）。
    pub fn sample_count(&self) -> u64 {
        self.sample_count.load(Ordering::Relaxed)
    }

    /// 获取记录的最大值（**全生命周期**极值，O(1) 原子读取；非滑动窗口的 max）。
    pub fn max(&self) -> Option<Duration> {
        let ns = self.max_ns.load(Ordering::Relaxed);
        if ns == 0 || self.sample_count() == 0 {
            None
        } else {
            Some(Duration::from_nanos(ns))
        }
    }

    /// 获取记录的最小值（**全生命周期**极值，O(1) 原子读取；非滑动窗口的 min）。
    pub fn min(&self) -> Option<Duration> {
        let ns = self.min_ns.load(Ordering::Relaxed);
        if ns == u64::MAX || self.sample_count() == 0 {
            None
        } else {
            Some(Duration::from_nanos(ns))
        }
    }

    /// 计算平均值（基于**滑动窗口** `values`：需遍历缓冲区 O(n)，仅最近 `max_samples` 个样本）。
    pub fn mean(&self) -> Option<Duration> {
        if let Ok(values) = self.values.read() {
            if values.is_empty() {
                return None;
            }
            let total: u128 = values.iter().map(|d| d.as_nanos()).sum();
            Some(Duration::from_nanos((total / values.len() as u128) as u64))
        } else {
            None
        }
    }

    /// 清空所有样本
    pub fn clear(&self) {
        if let Ok(mut values) = self.values.write() {
            values.clear();
        }
        self.sample_count.store(0, Ordering::Relaxed);
        self.max_ns.store(0, Ordering::Relaxed);
        self.min_ns.store(u64::MAX, Ordering::Relaxed);
    }
}

/// 查询延迟直方图（专用）
pub struct LatencyHistogram {
    /// 基础直方图
    histogram: Histogram,
    /// 默认百分位数
    default_percentiles: Vec<f64>,
    /// Prometheus histogram 桶上界（秒），升序排列
    bucket_upper_bounds: Vec<f64>,
    /// 每个桶的累计计数（仅增，clear 时归零）
    bucket_counts: Vec<AtomicU64>,
}

impl LatencyHistogram {
    /// 创建新的延迟直方图
    pub fn new(
        name: String,
        max_samples: usize,
        default_percentiles: Vec<f64>,
        bucket_bounds_sec: Vec<f64>,
    ) -> Self {
        let bucket_counts = (0..bucket_bounds_sec.len())
            .map(|_| AtomicU64::new(0))
            .collect::<Vec<_>>();
        Self {
            histogram: Histogram::new(name, max_samples),
            default_percentiles,
            bucket_upper_bounds: bucket_bounds_sec,
            bucket_counts,
        }
    }

    /// 记录查询延迟
    #[allow(clippy::indexing_slicing)] // i < bucket_bounds_sec.len() == bucket_counts.len()，恒在界内
    pub fn record_latency(&self, latency: Duration) {
        self.histogram.record(latency);
        let sec = latency.as_secs_f64();
        for (i, bound) in self.bucket_upper_bounds.iter().enumerate() {
            if sec <= *bound {
                self.bucket_counts[i].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// 获取默认百分位数
    pub fn percentiles(&self) -> Vec<(f64, u64)> {
        self.default_percentiles
            .iter()
            .filter_map(|p| {
                self.histogram
                    .percentile(*p)
                    .map(|duration| (*p, duration.as_micros() as u64))
            })
            .collect()
    }

    /// 清空数据
    pub fn clear(&self) {
        self.histogram.clear();
        for c in &self.bucket_counts {
            c.store(0, Ordering::Relaxed);
        }
    }

    /// 返回 Prometheus histogram 桶：`(上界标签, 累计计数)`。
    ///
    /// `record_latency` 已对每次观测递增所有 `bound >= latency` 的桶，
    /// 因此 `bucket_counts[i]` 直接就是 Prometheus 需要的 cumulative count。
    pub fn bucket_counts(&self) -> Vec<(String, u64)> {
        let mut result = Vec::with_capacity(self.bucket_upper_bounds.len() + 1);
        for (bound, count) in self
            .bucket_upper_bounds
            .iter()
            .zip(self.bucket_counts.iter())
        {
            result.push((format!("le=\"{bound}\""), count.load(Ordering::Relaxed)));
        }
        // +Inf 桶 = 全量样本
        let total_count = self.histogram.sample_count();
        result.push(("le=\"+Inf\"".to_string(), total_count));
        result
    }

    /// 获取最大延迟（O(1)）
    pub fn max_latency(&self) -> Option<Duration> {
        self.histogram.max()
    }

    /// 获取最小延迟（O(1)）
    pub fn min_latency(&self) -> Option<Duration> {
        self.histogram.min()
    }

    /// 获取平均延迟
    pub fn mean_latency(&self) -> Option<Duration> {
        self.histogram.mean()
    }

    /// 获取样本数
    pub fn sample_count(&self) -> u64 {
        self.histogram.sample_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_histogram_percentile() {
        let histogram = Histogram::new("test".to_string(), 1000);

        // 插入一些测试数据
        histogram.record(Duration::from_micros(100));
        histogram.record(Duration::from_micros(200));
        histogram.record(Duration::from_micros(300));
        histogram.record(Duration::from_micros(400));
        histogram.record(Duration::from_micros(500));

        // 测试 P50 (中位数)
        let p50 = histogram.percentile(0.5);
        assert_eq!(p50, Some(Duration::from_micros(300)));

        // 测试 P95
        let p95 = histogram.percentile(0.95);
        assert!(p95.is_some() && p95.unwrap() >= Duration::from_micros(400));
    }

    #[test]
    fn test_latency_histogram() {
        let latency_hist = LatencyHistogram::new(
            "query_latency".to_string(),
            10000,
            vec![0.5, 0.95, 0.99],
            vec![0.001, 0.01, 0.1, 1.0, 10.0],
        );

        // 记录一些延迟数据
        for i in 1..=100 {
            latency_hist.record_latency(Duration::from_micros(i * 10));
        }

        let percentiles = latency_hist.percentiles();
        assert_eq!(percentiles.len(), 3);

        // 检查 P50 大约在 500微秒左右
        let p50 = percentiles.iter().find(|(p, _)| *p == 0.5).map(|(_, v)| *v);
        assert!(p50.is_some() && p50.unwrap() > 400 && p50.unwrap() < 600);
    }
}
