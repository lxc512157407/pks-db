//! Quake 自适应分区管理器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: Quake (SIGMOD 2026)
//! 自适应向量索引 — 按查询负载自动 split/merge 分区。
//! 核心思想：频繁访问的大分区自动 split，冷门小分区自动 merge。

use std::collections::HashMap;

/// 分区统计信息
#[derive(Debug, Clone)]
pub struct PartitionStats {
    pub partition_id: usize,
    pub vector_count: usize,
    pub query_count: u64,
    pub last_query_time: u64,
    pub avg_distance: f32,
}

/// Quake 分区维护决策
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PartitionAction {
    /// 分区太大且被频繁访问 → 拆分
    Split,
    /// 分区太小且很少被访问 → 合并
    Merge,
    /// 保持不变
    Keep,
}

#[derive(Debug, Clone)]
pub(crate) struct PartitionStat {
    pub(crate) vector_count: usize,
    pub(crate) query_count: u64,
    pub(crate) last_access: u64,
}

/// Quake 自适应分区管理器
#[derive(Debug, Clone)]
pub struct QuakePartitionManager {
    pub(crate) partition_stats: HashMap<usize, PartitionStat>,
    pub(crate) split_size_threshold: usize,
    pub(crate) cold_query_threshold: u64,
    pub(crate) merge_size_threshold: usize,
    pub(crate) total_operations: u64,
}

impl Default for QuakePartitionManager {
    fn default() -> Self {
        Self {
            partition_stats: HashMap::new(),
            split_size_threshold: 10000,
            cold_query_threshold: 5,
            merge_size_threshold: 100,
            total_operations: 0,
        }
    }
}

impl QuakePartitionManager {
    /// 创建新的分区管理器
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录分区被查询
    pub fn record_query(&mut self, partition_id: usize, time_tick: u64) {
        self.total_operations += 1;
        let stat = self
            .partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat {
                vector_count: 0,
                query_count: 0,
                last_access: 0,
            });
        stat.query_count += 1;
        stat.last_access = time_tick;
    }

    /// 更新分区大小
    pub fn update_size(&mut self, partition_id: usize, size: usize) {
        let stat = self
            .partition_stats
            .entry(partition_id)
            .or_insert(PartitionStat {
                vector_count: 0,
                query_count: 0,
                last_access: 0,
            });
        stat.vector_count = size;
    }

    /// 为所有分区生成维护决策
    pub fn decide_actions(&self) -> Vec<(usize, PartitionAction)> {
        let mut actions = Vec::new();
        for (&id, stat) in &self.partition_stats {
            let action = if stat.vector_count > self.split_size_threshold && stat.query_count > 10 {
                PartitionAction::Split
            } else if stat.vector_count < self.merge_size_threshold
                && stat.query_count < self.cold_query_threshold
            {
                PartitionAction::Merge
            } else {
                PartitionAction::Keep
            };
            actions.push((id, action));
        }
        actions
    }

    /// 获取最热的分区（大分区中查询最多）
    ///
    /// 与 `coldest_partition` 对称：只考虑 `vector_count >= merge_size_threshold` 的分区，
    /// 即"足够大、值得维护高质量索引"的分区。当所有分区都是小分区时返回 None，
    /// 使 `select_partition_aware` 的冷分区降级分支可达。
    pub fn hottest_partition(&self) -> Option<usize> {
        self.partition_stats
            .iter()
            // 过滤掉小分区：只有大分区（达到 merge 阈值）才可能是"热分区"候选
            .filter(|(_, s)| s.vector_count >= self.merge_size_threshold)
            .max_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }

    /// 获取最冷的分区（查询最少）
    pub fn coldest_partition(&self) -> Option<usize> {
        self.partition_stats
            .iter()
            .filter(|(_, s)| s.vector_count < self.merge_size_threshold)
            .min_by_key(|(_, s)| s.query_count)
            .map(|(id, _)| *id)
    }

    /// 获取所有分区的公开统计信息
    ///
    /// 将内部 PartitionStat 转换为公开的 PartitionStats。
    pub fn partition_stats(&self) -> Vec<PartitionStats> {
        self.partition_stats
            .iter()
            .map(|(&id, stat)| PartitionStats {
                partition_id: id,
                vector_count: stat.vector_count,
                query_count: stat.query_count,
                last_query_time: stat.last_access,
                avg_distance: 0.0,
            })
            .collect()
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod partition_tests {
    use super::*;

    /// record_query/update_size：计数与最近访问时间推进
    #[test]
    fn record_and_size_tracking() {
        let mut m = QuakePartitionManager::new();
        m.record_query(1, 100);
        m.record_query(1, 200);
        m.update_size(1, 500);

        let st = m.partition_stats();
        assert_eq!(st.len(), 1);
        assert_eq!(st[0].query_count, 2);
        assert_eq!(st[0].last_query_time, 200, "last_access 取最新 tick");
        assert_eq!(st[0].vector_count, 500);
    }

    /// decide_actions 三分支矩阵：大而热 Split / 小而冷 Merge / 中间 Keep
    #[test]
    fn decide_actions_matrix() {
        let mut m = QuakePartitionManager::new();
        // Split：vector_count > 10000 且 query_count > 10
        m.update_size(0, 20000);
        for _ in 0..11 {
            m.record_query(0, 1);
        }
        // Merge：vector_count < 100 且 query_count < 5
        m.update_size(1, 50);
        m.record_query(1, 1);
        // Keep：中间态
        m.update_size(2, 5000);
        for _ in 0..8 {
            m.record_query(2, 1);
        }

        let actions: HashMap<usize, PartitionAction> = m.decide_actions().into_iter().collect();
        assert_eq!(actions[&0], PartitionAction::Split);
        assert_eq!(actions[&1], PartitionAction::Merge);
        assert_eq!(actions[&2], PartitionAction::Keep);
    }

    /// decide_actions 边界：大但冷 → Keep（拆分需双条件）；小但热 → Keep（合并需双条件）
    #[test]
    fn decide_actions_requires_both_conditions() {
        let mut m = QuakePartitionManager::new();
        // 大但冷（query=1 ≤ 10）
        m.update_size(0, 50000);
        m.record_query(0, 1);
        // 小但热（query=5 不 < 5）
        m.update_size(1, 10);
        for _ in 0..5 {
            m.record_query(1, 1);
        }
        let actions: HashMap<usize, PartitionAction> = m.decide_actions().into_iter().collect();
        assert_eq!(actions[&0], PartitionAction::Keep, "大而冷不拆");
        assert_eq!(actions[&1], PartitionAction::Keep, "小而热不合并");
    }

    /// hottest：只在大分区（≥ merge 阈值）中选查询最多者
    #[test]
    fn hottest_ignores_small_partitions() {
        let mut m = QuakePartitionManager::new();
        m.update_size(1, 50); // 小分区
        for _ in 0..100 {
            m.record_query(1, 1);
        }
        m.update_size(2, 500); // 大分区
        for _ in 0..3 {
            m.record_query(2, 1);
        }
        assert_eq!(m.hottest_partition(), Some(2), "小分区查询再多也不是热分区候选");
    }

    /// hottest：全小分区 → None（冷分区降级分支可达性）
    #[test]
    fn hottest_none_when_all_small() {
        let mut m = QuakePartitionManager::new();
        m.update_size(1, 10);
        m.record_query(1, 1);
        assert_eq!(m.hottest_partition(), None);
    }

    /// coldest：只在小分区中选查询最少者
    #[test]
    fn coldest_picks_min_query_small_partition() {
        let mut m = QuakePartitionManager::new();
        m.update_size(1, 10);
        m.record_query(1, 1);
        m.record_query(1, 1);
        m.update_size(2, 20);
        m.record_query(2, 1); // 1 次 → 最冷
        m.update_size(3, 500); // 大分区不参与
        for _ in 0..50 {
            m.record_query(3, 1);
        }
        assert_eq!(m.coldest_partition(), Some(2));
    }

    /// 空管理器：hottest/coldest 均 None
    #[test]
    fn empty_manager_none() {
        let m = QuakePartitionManager::new();
        assert_eq!(m.hottest_partition(), None);
        assert_eq!(m.coldest_partition(), None);
        assert!(m.decide_actions().is_empty());
        assert!(m.partition_stats().is_empty());
    }
}
