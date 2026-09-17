//! 混合检索统一入口 — 向量 + 文本 RRF 融合的核心算法
//!
//! 实现成熟度: [Full]
//!
//! Plan 8 Phase 2 P2.3：统一混合搜索算法核心。
//! - 生产 DSQP 路径（executor/vector_ops/text_hybrid_ops.rs）后续将调用本模块
//! - bm25/hybrid.rs 备用实现可复用本模块
//! - 核心算法（RRF 融合）从两处实现中提取，避免规则漂移（铁律 22）
//! - 全 API 覆盖见 tests/hybrid_search_coverage_tests.rs + tests/hybrid_search_tests.rs

#![allow(dead_code)]

/// 混合搜索统一参数
#[derive(Debug, Clone)]
pub struct HybridSearchParams {
    /// 返回结果数
    pub top_k: usize,
    /// RRF 平滑常数（默认 60）
    pub rrf_k: u32,
    /// 过采样倍数（补偿融合损失，默认 3x）
    pub oversample: usize,
}

impl Default for HybridSearchParams {
    fn default() -> Self {
        Self {
            top_k: 10,
            rrf_k: 60,
            oversample: 3,
        }
    }
}

/// 混合搜索结果项
#[derive(Debug, Clone, PartialEq)]
pub struct HybridSearchResult {
    pub id: u64,
    pub score: f64,
}

/// RRF 融合 — 统一的核心算法
///
/// 输入：稀疏检索（BM25）和稠密检索（向量）的结果列表
/// 输出：融合排序后的 top-K 结果
///
/// 公式：score(d) = Σ 1/(rrf_k + rank_i(d))
pub fn fuse_rrf(
    sparse: &[(u64, f32)],
    dense: &[(u64, f32)],
    params: &HybridSearchParams,
) -> Vec<HybridSearchResult> {
    crate::storage::bm25::reciprocal_rank_fusion(
        sparse,
        dense,
        &crate::storage::bm25::RrfParams {
            k: params.rrf_k,
            ..Default::default()
        },
    )
    .into_iter()
    .take(params.top_k)
    .map(|(id, score)| HybridSearchResult { id, score })
    .collect()
}

/// 计算过采样大小（用于补偿 RRF 融合时的精度损失）
pub fn oversample_count(k: usize, oversample: usize) -> usize {
    k.saturating_mul(oversample)
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod hybrid_search_tests {
    use super::*;

    /// RRF 融合：双列表共有 id 得分高于单列表
    #[test]
    fn rrf_both_lists_rank_higher() {
        let sparse = vec![(1u64, 0.9f32), (2, 0.8)];
        let dense = vec![(2u64, 0.95f32), (3, 0.7)];
        let out = fuse_rrf(&sparse, &dense, &HybridSearchParams::default());
        assert!(!out.is_empty());
        // id=2 出现在两列表 → 融合后应排第一
        assert_eq!(out[0].id, 2, "双命中 id 应居首");
        // 分数 = 1/(k+1) + 1/(k+1) > 单列表任意项
        assert!(out[0].score > out[1].score);
    }

    /// RRF 空输入 → 空输出
    #[test]
    fn rrf_empty_inputs() {
        let out = fuse_rrf(&[], &[], &HybridSearchParams::default());
        assert!(out.is_empty());
    }

    /// top_k 截断
    #[test]
    fn rrf_top_k_truncates() {
        let sparse: Vec<(u64, f32)> = (0..20).map(|i| (i, 1.0 - i as f32 * 0.01)).collect();
        let out = fuse_rrf(&sparse, &[], &HybridSearchParams { top_k: 5, ..Default::default() });
        assert_eq!(out.len(), 5);
    }

    /// oversample_count：乘积 + saturating
    #[test]
    fn oversample_count_mul() {
        assert_eq!(oversample_count(10, 3), 30);
        assert_eq!(oversample_count(0, 3), 0);
        assert_eq!(oversample_count(usize::MAX, 2), usize::MAX, "饱和不溢出");
    }
}
