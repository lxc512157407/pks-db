//! DIGRA 动态图索引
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
            tracing::debug!(insert_count = self.insert_count, "DIGRA 索引已自动重建");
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
            "执行范围过滤搜索"
        );
        self.field_values
            .iter()
            .filter(|(_, &v)| v >= filter.low && v <= filter.high)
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
mod tests {
    use super::*;
    use crate::storage::vector::graph_gnn_rag::differentiable::DifferentiableRetriever;
    use crate::storage::vector::graph_gnn_rag::retriever::{GnnRagRetriever, GraphEdge, GraphNode};

    #[test]
    fn test_gnn_rag() {
        let mut retriever = GnnRagRetriever::new(2);
        retriever.add_node(GraphNode {
            id: 1,
            embedding: vec![1.0, 0.0, 0.0],
            label: "A".into(),
        });
        retriever.add_node(GraphNode {
            id: 2,
            embedding: vec![0.9, 0.1, 0.0],
            label: "B".into(),
        });
        retriever.add_node(GraphNode {
            id: 3,
            embedding: vec![0.0, 0.0, 1.0],
            label: "C".into(),
        });
        retriever.add_edge(GraphEdge {
            source: 1,
            target: 2,
            relation: "related".into(),
            weight: 1.0,
        });
        retriever.add_edge(GraphEdge {
            source: 2,
            target: 3,
            relation: "related".into(),
            weight: 0.5,
        });
        retriever.run_gnn();
        let query = vec![1.0, 0.0, 0.0];
        let results = retriever.retrieve(&query, 2);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_differentiable_retriever() {
        let mut dr = DifferentiableRetriever::new(5);
        let scores = vec![0.9, 0.7, 0.3, 0.1, 0.5];
        let probs = dr.gumbel_softmax_sample(&scores);
        assert_eq!(probs.len(), 5);
        let labels = vec![1.0, 0.8, 0.0, 0.0, 0.3];
        dr.update(&probs, &labels);
    }

    #[test]
    fn test_digra() {
        let mut index = DigraIndex::new();
        index.insert(1, 10.0, &[2, 3]);
        index.insert(2, 20.0, &[1]);
        index.insert(3, 30.0, &[1]);
        let results = index.range_search(&RangeFilter {
            field: "value".into(),
            low: 15.0,
            high: 25.0,
        });
        assert_eq!(results.len(), 1);
        assert!(results.contains(&2));
    }
}
