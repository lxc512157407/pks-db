//! executor/hybrid_search.rs coverage tests
//!
//! 覆盖 hybrid_search 模块的全部 pub API：
//! - HybridSearchParams::default() — 默认值 top_k=10/rrf_k=60/oversample=3
//! - fuse_rrf — 稀疏+稠密 RRF 融合，top_k 截断，空输入，单侧输入
//! - oversample_count — k*oversample 计算 + saturating_mul 溢出保护

use pks_db::executor::hybrid_search::{
    HybridSearchParams, HybridSearchResult, fuse_rrf, oversample_count,
};

// ============================================================
// HybridSearchParams::default
// ============================================================

/// 默认参数应为 top_k=10, rrf_k=60, oversample=3。
#[test]
fn default_params_have_expected_values() {
    let p = HybridSearchParams::default();

    assert_eq!(p.top_k, 10, "默认 top_k 应为 10");
    assert_eq!(p.rrf_k, 60, "默认 rrf_k 应为 60");
    assert_eq!(p.oversample, 3, "默认 oversample 应为 3");
}

// ============================================================
// fuse_rrf — 核心融合算法
// ============================================================

/// 空稀疏 + 空稠密 → 空结果。
#[test]
fn fuse_rrf_empty_inputs_returns_empty() {
    let params = HybridSearchParams::default();
    let result = fuse_rrf(&[], &[], &params);

    assert!(result.is_empty(), "空输入应返回空结果");
}

/// 仅稀疏侧有数据 → 仅含稀疏侧 id 的结果。
#[test]
fn fuse_rrf_sparse_only_returns_sparse_ids() {
    let params = HybridSearchParams {
        top_k: 10,
        ..Default::default()
    };
    let sparse = vec![(1u64, 0.9_f32), (2u64, 0.8_f32)];
    let dense: Vec<(u64, f32)> = vec![];

    let result = fuse_rrf(&sparse, &dense, &params);

    assert_eq!(result.len(), 2, "应返回 2 条结果");
    assert_eq!(result[0].id, 1, "第一条 id 应为 1");
    assert_eq!(result[1].id, 2, "第二条 id 应为 2");
    // score 应为正数（1/(60+rank) > 0）
    assert!(result[0].score > 0.0, "score 应为正数");
}

/// 仅稠密侧有数据 → 仅含稠密侧 id 的结果。
#[test]
fn fuse_rrf_dense_only_returns_dense_ids() {
    let params = HybridSearchParams::default();
    let sparse: Vec<(u64, f32)> = vec![];
    let dense = vec![(10u64, 0.95_f32), (20u64, 0.85_f32)];

    let result = fuse_rrf(&sparse, &dense, &params);

    assert_eq!(result.len(), 2);
    assert_eq!(result[0].id, 10);
    assert_eq!(result[1].id, 20);
}

/// 两侧都有数据且 id 重叠 → 重叠 id 的 score 更高（同时出现在两个列表）。
#[test]
fn fuse_rrf_overlapping_ids_get_higher_scores() {
    let params = HybridSearchParams {
        top_k: 10,
        rrf_k: 60,
        ..Default::default()
    };
    // id=1 同时出现在 sparse 和 dense 的 rank 0
    let sparse = vec![(1u64, 0.9_f32), (3u64, 0.5_f32)];
    let dense = vec![(1u64, 0.95_f32), (2u64, 0.7_f32)];

    let result = fuse_rrf(&sparse, &dense, &params);

    // id=1 应排第一（两个列表都出现，score = 1/61 + 1/61 ≈ 0.0328）
    assert_eq!(result[0].id, 1, "重叠 id 应排第一");
    let overlap_score = result[0].score;

    // 验证重叠 id 的 score 大于非重叠 id 的 score
    let non_overlap = result.iter().find(|r| r.id != 1).expect("应存在非重叠 id");
    assert!(
        overlap_score > non_overlap.score,
        "重叠 id score={} 应大于非重叠 id score={}",
        overlap_score,
        non_overlap.score
    );
}

/// top_k=1 → 仅返回 1 条结果（截断）。
#[test]
fn fuse_rrf_top_k_truncates_results() {
    let params = HybridSearchParams {
        top_k: 1,
        ..Default::default()
    };
    let sparse = vec![(1u64, 0.9_f32), (2u64, 0.8_f32), (3u64, 0.7_f32)];
    let dense = vec![(4u64, 0.6_f32), (5u64, 0.5_f32)];

    let result = fuse_rrf(&sparse, &dense, &params);

    assert_eq!(result.len(), 1, "top_k=1 应只返回 1 条");
}

/// top_k=0 → 返回空结果（take(0)）。
#[test]
fn fuse_rrf_top_k_zero_returns_empty() {
    let params = HybridSearchParams {
        top_k: 0,
        ..Default::default()
    };
    let sparse = vec![(1u64, 0.9_f32)];
    let dense = vec![(2u64, 0.8_f32)];

    let result = fuse_rrf(&sparse, &dense, &params);

    assert!(result.is_empty(), "top_k=0 应返回空");
}

/// 结果应按 score 降序排列（RRF 融合后排序）。
#[test]
fn fuse_rrf_results_sorted_by_score_desc() {
    let params = HybridSearchParams::default();
    let sparse = vec![(1u64, 0.9_f32), (2u64, 0.8_f32), (3u64, 0.7_f32)];
    let dense = vec![(3u64, 0.95_f32), (1u64, 0.85_f32), (2u64, 0.75_f32)];

    let result = fuse_rrf(&sparse, &dense, &params);

    for i in 1..result.len() {
        assert!(
            result[i - 1].score >= result[i].score,
            "结果应按 score 降序：[{}].score={} < [{}].score={}",
            i - 1,
            result[i - 1].score,
            i,
            result[i].score
        );
    }
}

/// rrf_k 影响score 大小但不影响排序（rrf_k 越大 score 越小）。
#[test]
fn fuse_rrf_larger_rrf_k_produces_smaller_scores() {
    let sparse = vec![(1u64, 0.9_f32)];
    let dense = vec![(1u64, 0.8_f32)];

    let params_small_k = HybridSearchParams {
        rrf_k: 1,
        ..Default::default()
    };
    let params_large_k = HybridSearchParams {
        rrf_k: 1000,
        ..Default::default()
    };

    let result_small = fuse_rrf(&sparse, &dense, &params_small_k);
    let result_large = fuse_rrf(&sparse, &dense, &params_large_k);

    assert!(
        result_small[0].score > result_large[0].score,
        "rrf_k=1 score={} 应大于 rrf_k=1000 score={}",
        result_small[0].score,
        result_large[0].score
    );
}

/// 返回类型为 HybridSearchResult，包含 id 和 score 字段。
#[test]
fn fuse_rrf_returns_hybrid_search_result_struct() {
    let params = HybridSearchParams::default();
    let sparse = vec![(42u64, 1.0_f32)];
    let dense: Vec<(u64, f32)> = vec![];

    let result = fuse_rrf(&sparse, &dense, &params);

    let first: &HybridSearchResult = &result[0];
    assert_eq!(first.id, 42u64);
    assert!(first.score > 0.0);
}

// ============================================================
// oversample_count
// ============================================================

/// k=10, oversample=3 → 30。
#[test]
fn oversample_count_basic_multiplication() {
    assert_eq!(oversample_count(10, 3), 30, "10*3 应为 30");
}

/// k=0 → 0（零乘以任何数为零）。
#[test]
fn oversample_count_zero_k_returns_zero() {
    assert_eq!(oversample_count(0, 5), 0, "0*5 应为 0");
}

/// oversample=0 → 0（k 乘以零为零）。
#[test]
fn oversample_count_zero_oversample_returns_zero() {
    assert_eq!(oversample_count(10, 0), 0, "10*0 应为 0");
}

/// 溢出时应使用 saturating_mul 返回 usize::MAX 而非 panic。
#[test]
fn oversample_count_overflow_saturates() {
    // usize::MAX / 2 + 1 * 2 会溢出
    let huge_k = usize::MAX / 2 + 1;
    let result = oversample_count(huge_k, 2);

    assert_eq!(
        result,
        usize::MAX,
        "溢出应 saturating 为 usize::MAX，实际：{}",
        result
    );
}

/// k=1, oversample=1 → 1（最小有效值）。
#[test]
fn oversample_count_minimal_values() {
    assert_eq!(oversample_count(1, 1), 1, "1*1 应为 1");
}
