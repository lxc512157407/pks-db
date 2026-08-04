//! 实现成熟度: [Full]
//!
/// RRF 融合算法 + 混合查询模式选择
///
/// RRF (Reciprocal Rank Fusion) 是混合检索的 SOTA 融合方法
/// 参考：Cormack et al., SIGIR 2009
///
/// 包含：
/// - RrfParams: RRF 融合参数
/// - reciprocal_rank_fusion: RRF 融合算法实现
/// - HybridMode: 混合查询模式（Pre-filter / Post-filter / Fusion）
/// - HybridResult: 混合搜索结果
/// - auto_select_mode: 自动选择混合模式
use std::cmp::Ordering;
use std::collections::HashMap;

// ========================================================================
// RRF — Reciprocal Rank Fusion（混合融合）
// ========================================================================

/// RRF 融合参数
pub struct RrfParams {
    /// k 参数（通常 60）
    pub k: u32,
    /// 稀疏结果权重
    pub sparse_weight: f64,
    /// 稠密结果权重
    pub dense_weight: f64,
}

impl Default for RrfParams {
    fn default() -> Self {
        Self {
            k: 60,
            sparse_weight: 1.0,
            dense_weight: 1.0,
        }
    }
}

/// RRF 融合：合并稀疏(BM25)和稠密(HNSW)检索结果
///
/// score(d) = w_sparse × Σ 1/(k + rank_sparse(d))
///          + w_dense  × Σ 1/(k + rank_dense(d))
pub fn reciprocal_rank_fusion(
    sparse_results: &[(u64, f32)],
    dense_results: &[(u64, f32)],
    params: &RrfParams,
) -> Vec<(u64, f64)> {
    let mut scores: HashMap<u64, f64> = HashMap::new();

    for (rank, (id, _)) in sparse_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.sparse_weight / (params.k as f64 + rank as f64 + 1.0);
    }

    for (rank, (id, _)) in dense_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.dense_weight / (params.k as f64 + rank as f64 + 1.0);
    }

    let mut result: Vec<(u64, f64)> = scores.into_iter().collect();
    result.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
    result
}

// ========================================================================
// 自适应混合路由（Pre-filter / Post-filter / Fusion）
// ========================================================================

/// 混合查询模式
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HybridMode {
    /// 先结构化过滤，再向量搜索过滤后子集
    PreFilter,
    /// 先向量搜索 top-K，再结构化过滤
    PostFilter,
    /// 分别独立检索，RRF 融合
    Fusion,
}

/// 混合搜索结果
#[derive(Debug, Clone)]
pub struct HybridResult {
    pub id: u64,
    pub score: f64,
    pub sparse_rank: Option<usize>,
    pub dense_rank: Option<usize>,
}

/// 根据估计的选择性自动选择混合模式
pub fn auto_select_mode(
    selectivity: f32,
    query_has_keywords: bool,
    query_has_vector: bool,
) -> HybridMode {
    match (query_has_keywords, query_has_vector) {
        (true, true) => {
            // 同时有关键词和向量 → Fusion
            if selectivity < 0.3 {
                HybridMode::PostFilter // 过滤比例低，先向量搜索再过滤
            } else {
                HybridMode::Fusion // 通用场景，融合最稳定
            }
        }
        (true, false) => HybridMode::PreFilter,  // 纯关键词
        (false, true) => HybridMode::PostFilter, // 纯向量
        (false, false) => HybridMode::Fusion,    // 默认
    }
}
