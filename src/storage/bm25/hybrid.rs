/// 混合搜索引擎：BM25 + HNSW + RRF 备用实现
///
/// 实现成熟度: [Partial]
/// - 当前仅被 bm25 内部 bench/tests 直接使用。
/// - 生产 DSQP HybridSearch 路径由 executor/vector_ops/text_hybrid_ops.rs 实现。
/// - 后续 Plan 8 Phase 2 统一混合搜索实现前，本模块保留为 BM25 组件级备用实现。
///
/// 架构：
///   TextIndex ──→ BM25 评分 ──→ top-K 稀疏结果
///   HNSW Index ──→ 向量搜索 ──→ top-K 稠密结果
///   HybridSearcher ──→ RRF 融合 ──→ 最终结果
///
/// 特性：
/// - 过采样 3x 以补偿融合损失
/// - 自适应调参（每 20 次查询）
/// - 支持带结构化过滤的混合搜索
use std::collections::HashMap;

use super::index::TextPostingIndex;
use super::rrf::{HybridResult, RrfParams, reciprocal_rank_fusion};
use crate::storage::vector::VectorStore;

/// 混合搜索引擎：BM25 + HNSW + RRF 备用实现
pub struct HybridSearcher {
    /// BM25 全文索引
    bm25: TextPostingIndex,
    /// HNSW 向量索引
    vector: VectorStore,
    /// RRF 参数
    rrf_params: RrfParams,
    /// 查询负载预测窗口大小
    #[allow(dead_code)]
    prediction_window: usize,
}

impl HybridSearcher {
    /// 创建新的混合搜索引擎
    pub fn new(vector_dim: usize) -> Self {
        Self {
            bm25: TextPostingIndex::new(),
            vector: VectorStore::new(vector_dim),
            rrf_params: RrfParams::default(),
            prediction_window: 10,
        }
    }

    /// 插入文档（文本 + 向量）
    pub fn insert(&mut self, id: u64, text: &str, vector: Vec<f32>, meta: Option<String>) {
        self.bm25.insert_doc(id, text);
        self.vector.insert(id, vector, meta);
    }

    /// 纯 BM25 搜索
    pub fn search_bm25(&self, query: &str, k: usize) -> Vec<(u64, f32)> {
        self.bm25.search(query, k)
    }

    /// 纯向量搜索
    pub fn search_vector(&mut self, query_vector: &[f32], k: usize) -> Vec<(u64, f32)> {
        self.vector
            .search(query_vector, k)
            .into_iter()
            .map(|r| (r.id, r.score))
            .collect()
    }

    /// 混合搜索（BM25 + HNSW → RRF 融合）
    pub fn search_hybrid(
        &mut self,
        query_text: &str,
        query_vector: &[f32],
        k: usize,
    ) -> Vec<HybridResult> {
        // BugHunt-R2 FIX (BUG-14): k * 3 在 k > usize::MAX/3 时溢出，改为 saturating_mul。
        // 过采样 3x 以补偿融合损失
        let oversample = k.saturating_mul(3);
        // 1. BM25 搜索
        let sparse = self.bm25.search(query_text, oversample);
        // 2. HNSW 搜索
        let dense = self.search_vector(query_vector, oversample);
        // 3. RRF 融合
        let fused = reciprocal_rank_fusion(&sparse, &dense, &self.rrf_params);

        // 4. 构建结果
        let sparse_map: HashMap<u64, usize> = sparse
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();
        let dense_map: HashMap<u64, usize> = dense
            .iter()
            .enumerate()
            .map(|(i, (id, _))| (*id, i))
            .collect();

        let results = fused
            .into_iter()
            .take(k)
            .map(|(id, score)| HybridResult {
                id,
                score,
                sparse_rank: sparse_map.get(&id).copied(),
                dense_rank: dense_map.get(&id).copied(),
            })
            .collect();

        // 5. 自适应调参（每 20 次查询）
        if self.bm25.history_len().is_multiple_of(20) {
            self.bm25.auto_tune();
        }

        results
    }

    /// 带结构化过滤的混合搜索
    pub fn search_hybrid_filtered<F>(
        &mut self,
        query_text: &str,
        query_vector: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<HybridResult>
    where
        F: Fn(u64) -> bool,
    {
        // BugHunt-R2 FIX (BUG-14): k * 3 溢出保护
        let oversample = k.saturating_mul(3);
        let results = self.search_hybrid(query_text, query_vector, oversample);
        results
            .into_iter()
            .filter(|r| filter(r.id))
            .take(k)
            .collect()
    }

    /// 获取文档数量
    pub fn doc_count(&self) -> u64 {
        self.bm25.doc_count()
    }
}
