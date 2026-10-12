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
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};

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
    ///
    /// 🟠-3 修复（审计报告 24）：`fetch_add` 与 `insert` 现在在同一把写锁内完成，
    /// 消除"ts 已分配并返回给调用方、但尚未注册进 active_txns"的窗口——此前并发
    /// `min_active_ts()` 可能漏看刚分配的事务；若 GC 接通此值，会在该窗口内
    /// 回收该事务仍需的版本。
    /// 锁中毒时通过 `into_inner()` 恢复守卫：`HashSet<u64>` 不存在危险的半完成
    /// 状态，中毒仅表示持锁线程 panic，数据本身仍可用。
    pub fn begin(&self) -> u64 {
        let mut active = self.active_txns.write().unwrap_or_else(|p| p.into_inner());
        let ts = self.counter.fetch_add(1, Ordering::SeqCst);
        active.insert(ts);
        ts
    }

    /// 提交事务：从活跃集合移除，返回 commit_ts
    pub fn commit(&self, begin_ts: u64) -> u64 {
        let commit_ts = self.counter.fetch_add(1, Ordering::SeqCst);
        let mut active = self.active_txns.write().unwrap_or_else(|p| p.into_inner());
        active.remove(&begin_ts);
        commit_ts
    }

    /// 回滚事务：从活跃集合移除（不分配 commit_ts）
    pub fn rollback(&self, begin_ts: u64) {
        let mut active = self.active_txns.write().unwrap_or_else(|p| p.into_inner());
        active.remove(&begin_ts);
    }

    /// 判断某 begin_ts 对应的事务是否仍活跃
    pub fn is_active(&self, ts: u64) -> bool {
        let active = self.active_txns.read().unwrap_or_else(|p| p.into_inner());
        active.contains(&ts)
    }

    /// 返回最早活跃事务的 ts（无活跃事务返回 u64::MAX）。
    ///
    /// 🟠-2 修复（审计报告 24）：锁中毒时原实现 `unwrap_or(u64::MAX)`，而 u64::MAX
    /// 的语义是"无活跃事务=一切可回收"——若 GC 消费此值会回收活跃事务的版本。
    /// 改为 `into_inner()` 恢复守卫读取真实集合，避免假"全可回收"。
    pub fn min_active_ts(&self) -> u64 {
        let active = self.active_txns.read().unwrap_or_else(|p| p.into_inner());
        active.iter().copied().min().unwrap_or(u64::MAX)
    }

    /// 当前活跃事务数
    pub fn active_count(&self) -> usize {
        let active = self.active_txns.read().unwrap_or_else(|p| p.into_inner());
        active.len()
    }

    /// 当前 counter 快照（已分配的最大 ts；不分配新值）。
    ///
    /// plan64：快照采集的提交水位——登记后 `counter ≤ watermark` 的写都
    /// 已包含在本代基线内（采集与登记同线程串行），AS OF(ts ≤ watermark)
    /// 选此代。**仅单调读**：不 bump，热路径零成本。
    pub fn current_ts(&self) -> u64 {
        self.counter.load(Ordering::SeqCst)
    }

    /// 分配一个新 ts（counter bump），不登记活跃集。
    ///
    /// plan64：autocommit 写路径的行戳打点。显式事务的行戳也走这里——
    /// 事务首写时戳即定（早于 commit_ts 分配），对 AS OF 语义安全：戳 ≤
    /// 真实提交序 ⇒ 回溯宁可晚收该行（下代基线兜底），不会把未提交数据
    /// 提前暴露成"已提交时点"（回滚行物理删除，无残留面）。
    pub fn next_ts(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst)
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

// ═══════════════════════════════════════════════════════════════════════
// R6 补缺批（plan41-coverage-closure，2026-09-17）：commit 单调分配 /
// 全清后 min_active=MAX / 🟠-3 原子登记锚 / 混合生命周期计数归零。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod timestamp_deep_tests {
    use super::*;

    #[test]
    fn commit_ts_also_monotonic_and_distinct() {
        let o = TimestampOracle::new();
        let t1 = o.begin();
        let t2 = o.begin();
        let c1 = o.commit(t1);
        let c2 = o.commit(t2);
        assert!(c1 > t2, "commit_ts 在 begin 之后分配");
        assert!(c2 > c1, "commit_ts 单调");
        assert_eq!(o.active_count(), 0, "全部终态后活跃清零");
    }

    #[test]
    fn min_active_ts_empty_is_max() {
        let o = TimestampOracle::new();
        assert_eq!(o.min_active_ts(), u64::MAX, "无活跃事务 = 全可回收（GC 语义）");
        let ts = o.begin();
        assert_eq!(o.min_active_ts(), ts);
        o.rollback(ts);
        assert_eq!(o.min_active_ts(), u64::MAX);
    }

    #[test]
    fn begin_registers_atomically_visible_immediately() {
        // 🟠-3 锚：begin 返回即 is_active（fetch_add+insert 同锁，无窗口）
        let o = TimestampOracle::new();
        let ts = o.begin();
        assert!(o.is_active(ts), "begin 返回即登记（无 GC 误回收窗口）");
        assert_eq!(o.min_active_ts(), ts);
    }

    #[test]
    fn mixed_lifecycle_count_math() {
        let o = TimestampOracle::new();
        let a = o.begin();
        let b = o.begin();
        let c = o.begin();
        o.commit(a);
        o.rollback(b);
        assert_eq!(o.active_count(), 1);
        assert!(o.is_active(c));
        assert!(!o.is_active(a) && !o.is_active(b));
    }
}
