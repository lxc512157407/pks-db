//! Timestamp Oracle — 简化 MVCC 时间戳管理（方案 C）
//!
//! 成熟度: [Full]
//!
//! 提供 monotonic 时间戳生成 + 活跃事务追踪，支撑 Snapshot Isolation 语义：
//! - `begin()`: 分配新 ts，登记为活跃事务
//! - `commit(ts)`: 从活跃集合移除
//! - `min_active_ts()`: 返回最早活跃事务的 ts（用于 GC 安全判断）
//!
//! 不做版本链，仅提供时间戳基础设施。可见性判断由读路径基于 commit_ts 决定。

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

/// 时间戳预言机：monotonic counter + 活跃事务集合
pub struct TimestampOracle {
    counter: AtomicU64,
    active_txns: RwLock<HashSet<u64>>,
}

impl TimestampOracle {
    pub fn new() -> Self {
        Self {
            counter: AtomicU64::new(1),
            active_txns: RwLock::new(HashSet::new()),
        }
    }

    /// 开启事务：分配新 ts 并登记为活跃
    pub fn begin(&self) -> u64 {
        let ts = self.counter.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut active) = self.active_txns.write() {
            active.insert(ts);
        }
        ts
    }

    /// 提交事务：从活跃集合移除，返回 commit_ts
    pub fn commit(&self, begin_ts: u64) -> u64 {
        let commit_ts = self.counter.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut active) = self.active_txns.write() {
            active.remove(&begin_ts);
        }
        commit_ts
    }

    /// 回滚事务：从活跃集合移除（不分配 commit_ts）
    pub fn rollback(&self, begin_ts: u64) {
        if let Ok(mut active) = self.active_txns.write() {
            active.remove(&begin_ts);
        }
    }

    /// 判断某 begin_ts 对应的事务是否仍活跃
    pub fn is_active(&self, ts: u64) -> bool {
        self.active_txns
            .read()
            .map(|active| active.contains(&ts))
            .unwrap_or(false)
    }

    /// 返回最早活跃事务的 ts（无活跃事务返回 u64::MAX）
    pub fn min_active_ts(&self) -> u64 {
        self.active_txns
            .read()
            .map(|active| active.iter().copied().min().unwrap_or(u64::MAX))
            .unwrap_or(u64::MAX)
    }

    /// 当前活跃事务数
    pub fn active_count(&self) -> usize {
        self.active_txns
            .read()
            .map(|active| active.len())
            .unwrap_or(0)
    }
}

impl Default for TimestampOracle {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn begin_returns_monotonic_ts() {
        let oracle = TimestampOracle::new();
        let t1 = oracle.begin();
        let t2 = oracle.begin();
        assert!(t2 > t1);
    }

    #[test]
    fn commit_removes_from_active() {
        let oracle = TimestampOracle::new();
        let ts = oracle.begin();
        assert!(oracle.is_active(ts));
        let commit_ts = oracle.commit(ts);
        assert!(!oracle.is_active(ts));
        assert!(commit_ts > ts);
    }

    #[test]
    fn rollback_removes_from_active() {
        let oracle = TimestampOracle::new();
        let ts = oracle.begin();
        oracle.rollback(ts);
        assert!(!oracle.is_active(ts));
    }

    #[test]
    fn min_active_ts_tracks_oldest() {
        let oracle = TimestampOracle::new();
        let t1 = oracle.begin();
        let _t2 = oracle.begin();
        assert_eq!(oracle.min_active_ts(), t1);
        assert_eq!(oracle.active_count(), 2);
        oracle.commit(t1);
        assert_eq!(oracle.active_count(), 1);
    }
}
