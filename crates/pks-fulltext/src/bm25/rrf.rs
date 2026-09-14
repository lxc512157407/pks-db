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

#[cfg(test)]
mod tests {
    use super::*;

    // === reciprocal_rank_fusion ===

    #[test]
    fn rrf_empty_inputs_empty_output() {
        let out = reciprocal_rank_fusion(&[], &[], &RrfParams::default());
        assert!(out.is_empty());
    }

    #[test]
    fn rrf_single_list_ranks_descending() {
        let sparse = vec![(1u64, 9.0f32), (2, 5.0), (3, 1.0)];
        let out = reciprocal_rank_fusion(&sparse, &[], &RrfParams::default());
        // 只有稀疏侧：rank 0 > rank 1 > rank 2
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].0, 1);
        assert_eq!(out[1].0, 2);
        assert_eq!(out[2].0, 3);
        assert!(out[0].1 > out[1].1 && out[1].1 > out[2].1);
    }

    #[test]
    fn rrf_single_list_scores_formula() {
        // k=60：rank r 的贡献 = 1/(60 + r + 1)。双榜重叠的排序语义由
        // rrf_asymmetric_overlap_ranks_correctly 覆盖（对称构造下两 doc
        // 数学上同分，无法断言严格不等）。
        let sparse = vec![(1u64, 1.0f32), (2, 0.9)];
        let out = reciprocal_rank_fusion(&sparse, &[], &RrfParams::default());
        assert_eq!(out.len(), 2);
        assert!((out[0].1 - 1.0 / 61.0).abs() < 1e-9, "rank0 贡献 = 1/61");
        assert!((out[1].1 - 1.0 / 62.0).abs() < 1e-9, "rank1 贡献 = 1/62");
    }

    #[test]
    fn rrf_asymmetric_overlap_ranks_correctly() {
        // doc 9：稀疏 rank0 + 稠密 rank0 → 最高
        // doc 8：稀疏 rank1（无稠密）
        // doc 7：稠密 rank1（无稀疏）
        let sparse = vec![(9u64, 1.0f32), (8, 0.5)];
        let dense = vec![(9, 1.0), (7, 0.5)];
        let out = reciprocal_rank_fusion(&sparse, &dense, &RrfParams::default());
        assert_eq!(out[0].0, 9, "双榜首的 doc 必须第一");
        assert_eq!(out.len(), 3);
        // doc8（稀疏 rank1，1/62）与 doc7（稠密 rank1，1/62）对称同分
        let (id2, s2) = out[1];
        let (id3, s3) = out[2];
        assert!((s2 - s3).abs() < 1e-12, "rank1 单侧得分应相等：{s2} vs {s3}");
        assert!({ id2 == 8 && id3 == 7 } || { id2 == 7 && id3 == 8 });
    }

    #[test]
    fn rrf_weights_scale_contributions() {
        // sparse_weight=10、dense_weight=0 → 等价纯稀疏榜
        let sparse = vec![(1u64, 1.0f32)];
        let dense = vec![(2, 1.0)];
        let params = RrfParams { k: 60, sparse_weight: 10.0, dense_weight: 0.0 };
        let out = reciprocal_rank_fusion(&sparse, &dense, &params);
        // dense 权 0：doc2 得 0 分但仍在结果里（HashMap 已插入 0.0）
        let score1 = out.iter().find(|(id, _)| *id == 1).unwrap().1;
        let score2 = out.iter().find(|(id, _)| *id == 2).unwrap().1;
        assert!((score1 - 10.0 / 61.0).abs() < 1e-9);
        assert_eq!(score2, 0.0);
    }

    #[test]
    fn rrf_k_parameter_affects_scores() {
        let sparse = vec![(1u64, 1.0f32)];
        let small_k = reciprocal_rank_fusion(&sparse, &[], &RrfParams { k: 1, ..Default::default() });
        let big_k = reciprocal_rank_fusion(&sparse, &[], &RrfParams { k: 1000, ..Default::default() });
        assert!(small_k[0].1 > big_k[0].1, "k 越小 rank 贡献越大");
    }

    // === auto_select_mode 路由矩阵 ===

    #[test]
    fn mode_both_signals_low_selectivity_postfilter() {
        assert_eq!(auto_select_mode(0.1, true, true), HybridMode::PostFilter);
    }

    #[test]
    fn mode_both_signals_high_selectivity_fusion() {
        assert_eq!(auto_select_mode(0.5, true, true), HybridMode::Fusion);
        assert_eq!(auto_select_mode(0.3, true, true), HybridMode::Fusion, "边界 0.3 走 Fusion");
    }

    #[test]
    fn mode_keyword_only_prefilter() {
        assert_eq!(auto_select_mode(0.9, true, false), HybridMode::PreFilter);
        assert_eq!(auto_select_mode(0.1, true, false), HybridMode::PreFilter, "纯关键词不看选择性");
    }

    #[test]
    fn mode_vector_only_postfilter() {
        assert_eq!(auto_select_mode(0.9, false, true), HybridMode::PostFilter);
    }

    #[test]
    fn mode_no_signals_defaults_fusion() {
        assert_eq!(auto_select_mode(0.5, false, false), HybridMode::Fusion);
    }
}
