//! 表级统计收集接口。

use std::sync::atomic::{AtomicU64, Ordering};

/// 表级统计快照。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TableStats {
    pub reads: u64,
    pub writes: u64,
}

/// 统计收集器接口。
pub trait StatsCollector: Send + Sync {
    fn record_read(&self);
    fn record_write(&self);
    fn snapshot(&self) -> TableStats;
}

/// 默认统计收集器。
#[derive(Debug, Default)]
pub struct NoopStatsCollector {
    reads: AtomicU64,
    writes: AtomicU64,
}

impl StatsCollector for NoopStatsCollector {
    fn record_read(&self) {
        self.reads.fetch_add(1, Ordering::Relaxed);
    }

    fn record_write(&self) {
        self.writes.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> TableStats {
        TableStats {
            reads: self.reads.load(Ordering::Relaxed),
            writes: self.writes.load(Ordering::Relaxed),
        }
    }
}
