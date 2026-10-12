//! 混合检索算法参数 — limit-aware 预算分配（plan61 §四.1/§四.4）
//!
//! 实现成熟度: [Full]
//!
//! 历史与收敛（plan61 §四.4，2026-10-12）：
//! - 本模块曾是 Plan 8 的"统一混合搜索入口"（fuse_rrf/HybridSearchParams/
//!   oversample_count 等），但生产 DSQP 路径（vector_ops/text_hybrid_ops.rs）
//! 从未接入这些 API——RRF 融合直接用 pks_fulltext::bm25::reciprocal_rank_fusion
//!   （经 crate::storage::bm25 re-export），备用实现（pks-vector bm25/hybrid.rs）
//!   同源。死 API 已删，`#![allow(dead_code)]` 掩护的空转不复存在。
//! - RRF 融合本体**无重复实现**（唯一：pks-fulltext/src/bm25/rrf.rs）；
//!   §四.4 所指"双实现"实际是本模块死 API 与真实路径的并存。
//! - 现存唯一职责：`per_way_budgets(k)` limit-aware 预算规则的**权威定义**。
//!   生产路径（text_hybrid_ops.rs）直接调用；pks-vector 复制公式（反向依赖
//!   不可行），一致性由 bm25/tests.rs budget_rule_matches_executor 锚定。
//! - 预算语义与设计依据见 `per_way_budgets` 文档注释。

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
/// 返回 (sparse_budget, dense_budget)。纯函数、O(1)。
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

// ────────────────── 单元测试 ──────────────────

#[cfg(test)]
mod hybrid_search_tests {
    use super::*;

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
