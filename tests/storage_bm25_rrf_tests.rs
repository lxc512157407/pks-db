#![cfg(feature = "fulltext")]
//! storage::bm25::rrf 覆盖率驱动测试
//!
//! 对标源文件：src/storage/bm25/rrf.rs
//! 覆盖目标：100%（RrfParams::default + reciprocal_rank_fusion + auto_select_mode
//!   全 4 分支：keywords+vector selectivity<0.3 / keywords+vector selectivity>=0.3 /
//!   keywords only / vector only / neither）。
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::bm25::{HybridMode, RrfParams, auto_select_mode, reciprocal_rank_fusion};

// ====================================================================
// RrfParams::default
// ====================================================================

/// Default 参数为 k=60, sparse_weight=1.0, dense_weight=1.0（RRF 论文默认）。
#[test]
fn rrf_params_default_values() {
    // Act
    let params = RrfParams::default();

    // Assert
    assert_eq!(params.k, 60, "k 默认应为 60（论文推荐值）");
    assert!((params.sparse_weight - 1.0).abs() < f64::EPSILON);
    assert!((params.dense_weight - 1.0).abs() < f64::EPSILON);
}

// ====================================================================
// reciprocal_rank_fusion — 基础正确性
// ====================================================================

/// fusion 排序：高分在前（降序）。
#[test]
fn rrf_fusion_orders_descending_by_score() {
    // Arrange
    let sparse = vec![(1u64, 0.9f32), (2u64, 0.5f32), (3u64, 0.1f32)];
    let dense: Vec<(u64, f32)> = vec![];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 降序排列，rank=1 贡献最大
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].0, 1, "rank=1 的 id 应排首位");
    assert!(result[0].1 > result[1].1);
    assert!(result[1].1 > result[2].1);
}

/// fusion 两边都空 → 返回空 Vec。
#[test]
fn rrf_fusion_empty_inputs_returns_empty() {
    // Act
    let result = reciprocal_rank_fusion(&[], &[], &RrfParams::default());

    // Assert
    assert!(result.is_empty());
}

/// fusion 两边都含同一 id → 分数累加（推荐场景）。
#[test]
fn rrf_fusion_same_id_accumulates_score() {
    // Arrange
    let sparse = vec![(1u64, 0.9f32)];
    let dense = vec![(1u64, 0.8f32)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 单个 id，分数 = 1/(60+0+1) + 1/(60+0+1) = 2/61
    assert_eq!(result.len(), 1);
    let expected = 2.0 / 61.0;
    assert!(
        (result[0].1 - expected).abs() < 1e-12,
        "分数应为 2/61 ≈ {}, 实际 {}",
        expected,
        result[0].1
    );
}

/// fusion 不重叠的稀疏+稠密结果 → 全部保留。
#[test]
fn rrf_fusion_disjoint_sets_kept_all() {
    // Arrange
    let sparse = vec![(1u64, 0.9f32), (3u64, 0.5f32)];
    let dense = vec![(2u64, 0.8f32), (4u64, 0.4f32)];
    let params = RrfParams::default();

    // Act
    let result = reciprocal_rank_fusion(&sparse, &dense, &params);

    // Assert — 4 个不同 id 全部保留
    assert_eq!(result.len(), 4);
}

/// fusion 不同权重 → sparse_weight 翻倍时 sparse 项分数翻倍。
#[test]
fn rrf_fusion_weight_affects_score_proportionally() {
    // Arrange
    let sparse = vec![(1u64, 0.9f32)];
    let _dense: Vec<(u64, f32)> = vec![];
    let params_default = RrfParams::default();
    let params_double = RrfParams {
        k: 60,
        sparse_weight: 2.0,
        dense_weight: 1.0,
    };

    // Act
    let score_default = reciprocal_rank_fusion(&sparse, &[], &params_default)[0].1;
    let score_double = reciprocal_rank_fusion(&sparse, &[], &params_double)[0].1;

    // Assert — 双权重分数应为默认的 2 倍
    assert!(
        (score_double - 2.0 * score_default).abs() < 1e-12,
        "sparse_weight=2.0 应使分数翻倍：{} vs 2×{}",
        score_double,
        score_default
    );
}

// ====================================================================
// auto_select_mode — 4 个匹配分支
// ====================================================================

/// keywords+vector 且 selectivity<0.3 → PostFilter。
#[test]
fn auto_select_keywords_vector_low_selectivity_returns_post_filter() {
    // Act & Assert — selectivity=0.1 < 0.3
    let mode = auto_select_mode(0.1, true, true);
    assert_eq!(mode, HybridMode::PostFilter, "低选择性应走 PostFilter");
}

/// keywords+vector 且 selectivity>=0.3 → Fusion。
#[test]
fn auto_select_keywords_vector_high_selectivity_returns_fusion() {
    // Act & Assert — selectivity=0.5 ≥ 0.3
    let mode = auto_select_mode(0.5, true, true);
    assert_eq!(mode, HybridMode::Fusion, "高选择性应走 Fusion");
}

/// keywords+vector 且 selectivity 恰为边界 0.3 → Fusion（≥ 0.3 走 else 分支）。
#[test]
fn auto_select_keywords_vector_boundary_selectivity_returns_fusion() {
    let mode = auto_select_mode(0.3, true, true);
    assert_eq!(
        mode,
        HybridMode::Fusion,
        "selectivity=0.3 应走 Fusion（else 分支）"
    );
}

/// keywords only (no vector) → PreFilter。
#[test]
fn auto_select_keywords_only_returns_pre_filter() {
    let mode = auto_select_mode(0.5, true, false);
    assert_eq!(mode, HybridMode::PreFilter, "纯关键词应走 PreFilter");
}

/// vector only (no keywords) → PostFilter。
#[test]
fn auto_select_vector_only_returns_post_filter() {
    let mode = auto_select_mode(0.5, false, true);
    assert_eq!(mode, HybridMode::PostFilter, "纯向量应走 PostFilter");
}

/// neither keywords nor vector → Fusion（默认）。
#[test]
fn auto_select_neither_returns_fusion() {
    let mode = auto_select_mode(0.5, false, false);
    assert_eq!(mode, HybridMode::Fusion, "默认应走 Fusion");
}
