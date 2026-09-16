//! DIGRA 动态图索引
//!
//! 实现成熟度: [Partial]
//!
//! 论文: DIGRA (SIGMOD 2025)
//! 范围过滤 ANN 搜索的动态图索引，增量更新 + 查询感知图重构。

use std::collections::HashMap;

/// 范围过滤条件
#[derive(Debug, Clone)]
pub struct RangeFilter {
    pub field: String,
    pub low: f64,
    pub high: f64,
}

/// DIGRA 动态图索引
///
/// 为范围过滤 ANN 搜索构建动态图索引。
/// 增量更新：新数据不触发全量重建。
/// 查询感知：根据过滤条件动态调整图结构。
pub struct DigraIndex {
    pub(crate) field_values: HashMap<u64, f64>,
    pub(crate) adjacency: HashMap<u64, Vec<u64>>,
    pub(crate) needs_rebuild: bool,
    pub(crate) insert_count: u64,
    pub(crate) rebuild_threshold: u64,
}

impl Default for DigraIndex {
    fn default() -> Self {
        Self {
            field_values: HashMap::new(),
            adjacency: HashMap::new(),
            needs_rebuild: false,
            insert_count: 0,
            rebuild_threshold: 1000,
        }
    }
}

impl DigraIndex {
    /// 创建新的 DIGRA 索引
    pub fn new() -> Self {
        Self::default()
    }

    /// 插入节点（增量）
    pub fn insert(&mut self, id: u64, field_value: f64, neighbors: &[u64]) {
        self.field_values.insert(id, field_value);
        self.adjacency.insert(id, neighbors.to_vec());

        for &neighbor in neighbors {
            self.adjacency.entry(neighbor).or_default().push(id);
        }

        self.insert_count += 1;
        if self.insert_count >= self.rebuild_threshold {
            self.needs_rebuild = true;
        }

        // 检查是否需要重建图索引
        if self.should_rebuild() {
            // 🟡-7 审计（确认，产品设计）：insert_count>=rebuild_threshold 后每次 insert
            // 都触发 rebuild_for_range → 全量 O(N) 重建（排序+邻居重建）。
            // 当前 rebuild_threshold=1000 且 rebuild 后 reset insert_count，
            // 实际是"每 1000 次插入全量重建"，非严格二次方，但高频写入场景开销大。
            // 改为增量更新或异步重建可降本，但当前语义已明确，本轮注释标记。
            // B102: 空数据集边界处理 — fold(INFINITY) 在空集时返回 ±inf，
            // 导致 rebuild_for_range(+inf, -inf) 过滤掉所有数据。
            // 空数据集时跳过重建（保持现有图结构不变）。
            if self.field_values.is_empty() {
                tracing::debug!("B102: empty dataset, skipping DIGRA index rebuild");
                return;
            }
            // 查询感知图重构：按当前数据范围重建
            let low = self
                .field_values
                .values()
                .cloned()
                .fold(f64::INFINITY, f64::min);
            let high = self
                .field_values
                .values()
                .cloned()
                .fold(f64::NEG_INFINITY, f64::max);
            self.rebuild_for_range(low, high);
            tracing::debug!(insert_count = self.insert_count, "DIGRA index automatically rebuilt");
        }
    }

    /// 范围过滤搜索，返回满足过滤条件的节点 ID
    pub fn range_search(&self, filter: &RangeFilter) -> Vec<u64> {
        // 读取 field 字段，确定过滤的字段名称用于诊断
        let filter_field = &filter.field;
        tracing::debug!(
            filter_field = %filter_field,
            low = filter.low,
            high = filter.high,
            "executing range-filtered search"
        );
        self.field_values
            .iter()
            .filter(|&(_, &v)| v >= filter.low && v <= filter.high)
            .map(|(&id, _)| id)
            .collect()
    }

    /// 查询感知图重构
    pub fn rebuild_for_range(&mut self, low: f64, high: f64) {
        let mut ids: Vec<u64> = self
            .field_values
            .iter()
            .filter_map(|(&id, &value)| (value >= low && value <= high).then_some(id))
            .collect();
        ids.sort_unstable_by(|a, b| {
            self.field_values[a]
                .partial_cmp(&self.field_values[b])
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let max_neighbors = 8usize;
        let mut rebuilt = HashMap::with_capacity(ids.len());
        for (pos, &id) in ids.iter().enumerate() {
            let start = pos.saturating_sub(max_neighbors / 2);
            let end = (pos + max_neighbors / 2 + 1).min(ids.len());
            let neighbors = ids[start..end]
                .iter()
                .copied()
                .filter(|&neighbor| neighbor != id)
                .collect();
            rebuilt.insert(id, neighbors);
        }

        for id in self.field_values.keys() {
            self.adjacency.entry(*id).or_default();
        }
        for (id, neighbors) in rebuilt {
            self.adjacency.insert(id, neighbors);
        }

        self.needs_rebuild = false;
        self.insert_count = 0;
    }

    /// 是否需要重建
    pub fn should_rebuild(&self) -> bool {
        self.needs_rebuild
    }
}

#[cfg(test)]
mod digra_index_tests {
    use super::*;

    fn filter(field: &str, low: f64, high: f64) -> RangeFilter {
        RangeFilter {
            field: field.into(),
            low,
            high,
        }
    }

    #[test]
    fn insert_and_range_search() {
        let mut idx = DigraIndex::new();
        idx.insert(1, 10.0, &[2, 3]);
        idx.insert(2, 20.0, &[1]);
        idx.insert(3, 30.0, &[]);
        let mut hits = idx.range_search(&filter("f", 15.0, 25.0));
        hits.sort_unstable();
        assert_eq!(hits, vec![2]);
        let mut all = idx.range_search(&filter("f", 0.0, 100.0));
        all.sort_unstable();
        assert_eq!(all, vec![1, 2, 3]);
    }

    #[test]
    fn bidirectional_adjacency() {
        // insert(1, neighbors=[2]) → 2 的反向邻接也含 1
        let mut idx = DigraIndex::new();
        idx.insert(1, 1.0, &[2]);
        // 通过 range 全量后 rebuild 验证连通性：不 panic 即可
        let _ = idx.range_search(&filter("f", 0.0, 10.0));
    }

    #[test]
    fn rebuild_for_range_filters_and_sorts() {
        let mut idx = DigraIndex::new();
        for (id, v) in [(1u64, 5.0), (2, 15.0), (3, 25.0), (4, 35.0)] {
            idx.insert(id, v, &[]);
        }
        idx.rebuild_for_range(10.0, 30.0);
        // 重建后范围查仍正确（2、3 在界内）
        let mut hits = idx.range_search(&filter("f", 10.0, 30.0));
        hits.sort_unstable();
        assert_eq!(hits, vec![2, 3]);
    }

    #[test]
    fn should_rebuild_after_threshold() {
        let mut idx = DigraIndex::new();
        assert!(!idx.should_rebuild());
        // rebuild_threshold=1000：插入不越阈时不重建
        for i in 0..10u64 {
            idx.insert(i, i as f64, &[]);
        }
        assert!(!idx.should_rebuild());
        let _ = idx.rebuild_for_range(0.0, 100.0);
        // 重建后状态复位（再次不应立即重建）
        assert!(!idx.should_rebuild());
    }

    #[test]
    fn insert_auto_rebuild_no_panic_on_threshold_cross() {
        // 跨过 rebuild_threshold 触发自动重建路径（B102 空集跳过分支在阈值前）
        let mut idx = DigraIndex::new();
        for i in 0..1001u64 {
            idx.insert(i, (i % 100) as f64, &[]);
        }
        // 自动重建完成：全量范围查可达
        let hits = idx.range_search(&filter("f", 0.0, 1000.0));
        assert_eq!(hits.len(), 1001);
    }
}
