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

use pks_fulltext::bm25::TextPostingIndex;
use pks_fulltext::bm25::{HybridResult, RrfParams, reciprocal_rank_fusion};
use crate::storage::vector::VectorStore;

/// 混合搜索引擎：BM25 + HNSW + RRF 备用实现
#[allow(dead_code)]
pub struct HybridSearcher {
    /// BM25 全文索引
    bm25: TextPostingIndex,
    /// HNSW 向量索引
    vector: VectorStore,
    /// RRF 参数
    rrf_params: RrfParams,
}

impl HybridSearcher {
    /// 创建新的混合搜索引擎
    pub fn new(vector_dim: usize) -> Self {
        Self {
            bm25: TextPostingIndex::new(),
            vector: VectorStore::new(vector_dim),
            rrf_params: RrfParams::default(),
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
        // plan61 §四.1：limit-aware 预算分配（与 executor/hybrid_search 同一
        // 规则——小 k 稠密 4x/稀疏 6x、中 k 3x/3x、大 k 稀疏 2x/稠密 k+512），
        // 替代固定 3x。本模块无 pks-executor 依赖（反向），故在此复制规则常量
        // 并用下方单元测试锚定两处一致（改规则须双侧同步，测试会抓漂移）。
        let (sparse_k, dense_k) = self.limit_aware_budgets(k);
        // 1. BM25 搜索
        let sparse = self.bm25.search(query_text, sparse_k);
        // 2. HNSW 搜索
        let dense = self.search_vector(query_vector, dense_k);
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
        // 过采样走 limit-aware 内层规则（search_hybrid 已替换 3x；此处外层
        // 扩池仍用保守 3x 饱和乘——filtered 语义是"过滤后还够 k 个"，
        // 高选择率过滤需要比融合更大的候选池，倍数模型合理）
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

    /// limit-aware 预算规则（与 pks-executor hybrid_search::per_way_budgets
    /// 同一公式，复制原因见 search_hybrid 注释；一致性由 tests.rs
    /// budget_rule_matches_executor 锚定）。
    pub(crate) fn limit_aware_budgets(&self, k: usize) -> (usize, usize) {
        const SAT: usize = usize::MAX / 8;
        match k {
            0 => (0, 0),
            1..=32 => {
                let s = k.saturating_mul(6).min(SAT);
                let d = k.saturating_mul(4).min(SAT);
                (s, d)
            }
            33..=256 => (k.saturating_mul(3).min(SAT), k.saturating_mul(3).min(SAT)),
            _ => (k.saturating_mul(2).min(SAT), k.saturating_add(512).min(SAT)),
        }
    }
}
