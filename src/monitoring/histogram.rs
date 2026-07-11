//! 延迟直方图 - 支持 P50/P95/P99 百分位数统计
//!
//! 使用 HdrHistogram 算法的简化实现，提供高性能的延迟统计

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// 简化的直方图实现
#[derive(Debug)]
pub struct Histogram {
    /// 名称
    name: String,
    /// 观察值列表（简化实现，实际应使用更高效的算法）
    values: Arc<RwLock<Vec<Duration>>>,
    /// 采样计数
    sample_count: AtomicU64,
    /// 最大样本数（避免内存溢出）
    max_samples: usize,
}

impl Histogram {
    /// 创建新的直方图
    pub fn new(name: String, max_samples: usize) -> Self {
        Self {
            name,
            values: Arc::new(RwLock::new(Vec::with_capacity(max_samples))),
            sample_count: AtomicU64::new(0),
            max_samples,
        }
    }

    /// 记录一个观察值
    pub fn record(&self, value: Duration) {
        let count = self.sample_count.fetch_add(1, Ordering::Relaxed);

        // 简化策略：循环覆盖旧值，避免内存无限增长
        let index = (count as usize) % self.max_samples;
        if let Ok(mut values) = self.values.write() {
            if values.len() < self.max_samples {
                values.push(value);
            } else {
                values[index] = value;
            }
        }
    }

    /// 计算百分位数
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

    /// 获取样本数量
    pub fn sample_count(&self) -> u64 {
        self.sample_count.load(Ordering::Relaxed)
    }

    /// 清空所有样本
    pub fn clear(&self) {
        if let Ok(mut values) = self.values.write() {
            values.clear();
        }
        self.sample_count.store(0, Ordering::Relaxed);
    }
}

/// 查询延迟直方图（专用）
pub struct LatencyHistogram {
    /// 基础直方图
    histogram: Histogram,
    /// 默认百分位数
    default_percentiles: Vec<f64>,
}

impl LatencyHistogram {
    /// 创建新的延迟直方图
    pub fn new(name: String, max_samples: usize, default_percentiles: Vec<f64>) -> Self {
        Self {
            histogram: Histogram::new(name, max_samples),
            default_percentiles,
        }
    }

    /// 记录查询延迟
    pub fn record_latency(&self, latency: Duration) {
        self.histogram.record(latency);
    }

    /// 获取默认百分位数
    pub fn percentiles(&self) -> Vec<(f64, u64)> {
        self.default_percentiles
            .iter()
            .filter_map(|p| {
                self.histogram.percentile(*p).map(|duration| {
                    (*p, duration.as_micros() as u64)
                })
            })
            .collect()
    }

    /// 清空数据
    pub fn clear(&self) {
        self.histogram.clear();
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
