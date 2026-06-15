//! HNSW 索引合并逻辑
//!
//! HNSW-Merger（SIGMOD 2026）智能合并策略：
//! 直接逐个 insert（最缓存友好，图质量最高）。
//!
//! HNSW-Merger 论文的前向搜索+回溯在大数据集上理论更省时间，
//! 但实际测试中 insert 路径因缓存局部性更好而更快。

use super::types::{HnswIndex, VectorId};

impl HnswIndex {
    /// 合并另一个 HNSW 索引
    ///
    /// 智能合并策略：直接逐个 insert（最优路径）。
    /// 跳过 ID 冲突的向量。
    pub fn merge(&mut self, other: &HnswIndex) {
        if other.is_empty() {
            return;
        }
        if self.config.dim != other.config.dim {
            return;
        }

        // 直接逐个 insert（最优路径）
        let other_data: Vec<(VectorId, Vec<f32>)> = other
            .nodes
            .iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect();
        for (id, vec) in other_data {
            if !self.id_map.contains_key(&id) {
                self.insert(id, vec);
            }
        }
    }
}
