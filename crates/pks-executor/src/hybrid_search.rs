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

/// limit-aware 每路检索预算（plan61 §四.1，差异化三件套收口件）
///
/// 问题：过采样固定 3x **不感知 limit**——top_k=10 时 3x 重税合理（融合
/// 截断损失为主）；top_k=1000 时每路只搜 3000，RRF 融合后截 1000 的候选
/// 池太小（召回欠采样）；top_k=1 时搜 3 个候选几乎必然丢双路命中。
///
/// 分配策略（两路不对称：BM25 候选池深且便宜，HNSW 图搜索贵）：
/// - 小 k（≤32）：稠密 4x / 稀疏 6x——融合截断主导，双路命中靠候选密度；
/// - 中 k（≤256）：稠密 3x / 稀疏 3x——现行基线；
/// - 大 k（>256）：稠密 `k + 512` 上限化增量 / 稀疏 2x——图搜索边际成本
///   高，欠采样用绝对增量而非倍数兜（k=1000 时稠密 1512 vs 旧 3000 反而
///   更省——倍数模型在大 k 是浪费，绝对量模型才是预算）。
///
/// 返回 (sparse_budget, dense_budget)。纯函数、O(1)、双实现共享（铁律 22：
/// 从两处提取，防规则漂移）。
pub fn per_way_budgets(k: usize) -> (usize, usize) {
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

/// limit-aware 单路预算（旧 API 兼容：只取稠密侧）
pub fn limit_aware_oversample(k: usize) -> usize {
    per_way_budgets(k).1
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

    /// limit-aware 预算分档（plan61 §四.1）
    #[test]
    fn per_way_budgets_tiers() {
        // 小 k：稠密 4x / 稀疏 6x
        assert_eq!(per_way_budgets(10), (60, 40));
        assert_eq!(per_way_budgets(1), (6, 4));
        // 中 k：3x/3x（旧基线）
        assert_eq!(per_way_budgets(100), (300, 300));
        assert_eq!(per_way_budgets(256), (768, 768));
        // 大 k：稀疏 2x / 稠密 k+512（绝对增量，非倍数）
        assert_eq!(per_way_budgets(1000), (2000, 1512));
        assert_eq!(per_way_budgets(10_000), (20_000, 10_512));
        // 边界：k=0 双零；超大 k 饱和不 panic
        assert_eq!(per_way_budgets(0), (0, 0));
        let (s, d) = per_way_budgets(usize::MAX / 2);
        assert!(s > 0 && d > 0, "饱和路径仍产出正预算");
    }

    /// 与旧固定 3x 的对照：小 k 候选更多（top-1 双命中不再丢）、
    /// 大 k 更省（1000 档稠密 1512 < 3000）
    #[test]
    fn per_way_budgets_vs_fixed_3x() {
        let (_, d1) = per_way_budgets(1);
        assert!(d1 > 1 * 3, "k=1 时 4 候选 > 旧 3 候选");
        let (_, d1000) = per_way_budgets(1000);
        assert!(d1000 < 1000 * 3, "k=1000 时稠密预算 < 旧 3000");
    }
}
