//! PKS-DB 基础监控埋点 — 实例级查询指标统计
//!
//! 职责：
//! 1. 统计查询数（成功/失败）
//! 2. 累计查询延迟（微秒）
//! 3. 通过 DSQP `metrics` 操作暴露快照
//!
//! 设计原则（对标铁律 14 智能适配器 + 铁律 1 二进制优先）：
//! - 实例级隔离：每个 DsqpExecutor 持有独立 PksMetrics，多实例不串扰
//! - 无锁热路径：使用 AtomicU64 + Relaxed 序，埋点不阻塞业务
//! - 非侵入：埋点仅在 execute() 入口/出口，不深入各操作处理器
//!
//! Tier 1 范围：仅计数与延迟累计；直方图/Prometheus exporter 属 Tier 2（见 Plan 10 §10.4）。

use std::sync::atomic::{AtomicU64, Ordering};

/// 查询指标快照（瞬时值，多字段读取期间可能有轻微漂移）
///
/// 用于序列化输出给 DSQP `metrics` 操作的调用方。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricsSnapshot {
    /// 累计处理的查询总数（含成功与失败）
    pub query_count: u64,
    /// 失败查询数（execute 返回 Err）
    pub error_count: u64,
    /// 累计查询延迟（微秒）
    pub total_latency_us: u64,
}

impl MetricsSnapshot {
    /// 平均延迟（微秒）；无查询时返回 0 避免除零
    pub fn avg_latency_us(&self) -> u64 {
        if self.query_count == 0 {
            0
        } else {
            self.total_latency_us / self.query_count
        }
    }
}

/// PKS-DB 基础监控计数器（实例级，线程安全）
///
/// 不实现 Clone：计数器语义上唯一，克隆会导致双份计数。
/// 多实例共享需通过 `Arc<PksMetrics>`，而非 Clone。
pub struct PksMetrics {
    query_count: AtomicU64,
    error_count: AtomicU64,
    total_latency_us: AtomicU64,
}

impl PksMetrics {
    /// 创建全零计数器
    pub fn new() -> Self {
        Self {
            query_count: AtomicU64::new(0),
            error_count: AtomicU64::new(0),
            total_latency_us: AtomicU64::new(0),
        }
    }

    /// 记录一次查询完成
    ///
    /// 参数：
    /// - `success`：execute 是否成功返回（Err 视为失败）
    /// - `latency_us`：本次查询耗时（微秒）
    pub fn record_query(&self, success: bool, latency_us: u64) {
        self.query_count.fetch_add(1, Ordering::Relaxed);
        if !success {
            self.error_count.fetch_add(1, Ordering::Relaxed);
        }
        // 延迟累加放最后：即使 latency 溢出也不影响前两个计数器
        self.total_latency_us
            .fetch_add(latency_us, Ordering::Relaxed);
    }

    /// 获取当前指标快照
    ///
    /// 注意：三个字段分别读取，非原子一致。监控场景可接受，
    /// 不应用于强一致的事务判断。
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            query_count: self.query_count.load(Ordering::Relaxed),
            error_count: self.error_count.load(Ordering::Relaxed),
            total_latency_us: self.total_latency_us.load(Ordering::Relaxed),
        }
    }
}

impl Default for PksMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PksMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let snap = self.snapshot();
        f.debug_struct("PksMetrics")
            .field("query_count", &snap.query_count)
            .field("error_count", &snap.error_count)
            .field("total_latency_us", &snap.total_latency_us)
            .finish()
    }
}
