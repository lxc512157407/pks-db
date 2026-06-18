//! HNSW 索引合并逻辑
//!
//! HNSW-Merger（SIGMOD 2026）智能合并策略：
//! 直接逐个 insert（最缓存友好，图质量最高）。
//!
//! HNSW-Merger 论文的前向搜索+回溯在大数据集上理论更省时间，
//! 但实际测试中 insert 路径因缓存局部性更好而更快。

use super::types::HnswIndex;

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

        // 直接逐个 insert，避免先克隆所有向量到临时 Vec 导致双倍内存峰值
        for node_opt in &other.nodes {
            if let Some(n) = node_opt {
                if !self.id_map.contains_key(&n.id) {
                    self.insert(n.id, n.vector.clone());
                }
            }
        }
    }
}
