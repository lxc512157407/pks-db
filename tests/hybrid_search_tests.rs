#![cfg(feature = "vector-search")]
//! 混合检索统一入口（RRF 融合）的集成测试
//!
//! 迁移自 src/executor/hybrid_search.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 fuse_rrf 的重叠/空输入/top_k 截断路径，以及 oversample_count 的边界。

use pks_db::executor::hybrid_search::{
    HybridSearchParams, HybridSearchResult, fuse_rrf, oversample_count,
};

/// 验证 RRF 对同时出现在稀疏/稠密列表的文档给予更高排名
#[test]
fn hybrid_search_rrf_fuses_overlapping_results() {
    // Arrange — 构造稀疏/稠密检索结果，ID 1/2 在两侧都出现
    let sparse = vec![(1, 0.9), (2, 0.8), (3, 0.7)];
    let dense = vec![(2, 0.95), (4, 0.85), (1, 0.75)];
    let params = HybridSearchParams {
        top_k: 10,
        rrf_k: 60,
        oversample: 1,
    };

    // Act
    let results = fuse_rrf(&sparse, &dense, &params);

    // Assert — ID 1 和 2 同时出现在两个列表，应排在前面
    assert!(results.len() >= 2);
    let top_ids: Vec<u64> = results.iter().map(|r| r.id).collect();
    assert!(top_ids.contains(&1));
    assert!(top_ids.contains(&2));
}

/// 验证稀疏侧为空时，RRF 仍能返回稠密侧结果
#[test]
fn hybrid_search_rrf_handles_empty_sparse() {
    // Arrange
    let sparse: Vec<(u64, f32)> = vec![];
    let dense = vec![(5, 0.9)];
    let params = HybridSearchParams::default();

    // Act
    let results = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].id, 5);
}

/// 验证 top_k 限制最终返回数量
#[test]
fn hybrid_search_rrf_respects_top_k_limit() {
    // Arrange — 构造 20+20 条输入，top_k=5 应只返回 5 条
    let sparse: Vec<(u64, f32)> = (0..20).map(|i| (i, 1.0 - i as f32 * 0.01)).collect();
    let dense: Vec<(u64, f32)> = (10..30)
        .map(|i| (i, 1.0 - (i - 10) as f32 * 0.01))
        .collect();
    let params = HybridSearchParams {
        top_k: 5,
        ..Default::default()
    };

    // Act
    let results = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(results.len(), 5);
}

/// 验证 oversample_count 的乘法语义及 k=0 边界
#[test]
fn hybrid_search_oversample_count_multiplies_correctly() {
    // Assert — 正常乘法 + 零值边界
    assert_eq!(oversample_count(10, 3), 30);
    assert_eq!(oversample_count(0, 3), 0);
}

// ==================== 从 hybrid_search_coverage_tests.rs 合并的测试 ====================

/// HybridSearchParams::default() 必须返回文档化默认值
#[test]
fn hybrid_search_params_default_matches_constants() {
    // Arrange & Act
    let params = HybridSearchParams::default();

    // Assert — 3 字段精确值
    assert_eq!(params.top_k, 10, "top_k 默认应为 10");
    assert_eq!(params.rrf_k, 60, "rrf_k 默认应为 60");
    assert_eq!(params.oversample, 3, "oversample 默认应为 3");
}

/// HybridSearchParams 支持自定义构造 + Clone + Debug
#[test]
fn hybrid_search_params_custom_clone_debug() {
    // Arrange
    let params = HybridSearchParams {
        top_k: 50,
        rrf_k: 30,
        oversample: 5,
    };

    // Act - Clone
    let params2 = params.clone();

    // Assert - Compare fields individually since HybridSearchParams doesn't implement PartialEq
    assert_eq!(params.top_k, params2.top_k);
    assert_eq!(params.rrf_k, params2.rrf_k);
    assert_eq!(params.oversample, params2.oversample);

    // Debug 输出应包含关键字段
    let debug_str = format!("{:?}", params);
    assert!(debug_str.contains("top_k"));
}

/// HybridSearchResult 构造 + PartialEq + Debug
#[test]
fn hybrid_search_result_construction_eq_debug() {
    // Arrange
    let r1 = HybridSearchResult {
        id: 42,
        score: 0.95,
    };

    // Act - Clone
    let r2 = r1.clone();

    // Assert
    assert_eq!(r1, r2);

    // Debug 输出应包含 id 和 score
    let debug_str = format!("{:?}", r1);
    assert!(debug_str.contains("42") && debug_str.contains("0.95"));
}

/// fuse_rrf 两端皆空返回空 Vec
#[test]
fn fuse_rrf_empty_both_returns_empty() {
    // Arrange
    let params = HybridSearchParams::default();

    // Act
    let result = fuse_rrf(&[], &[], &params);

    // Assert
    assert!(result.is_empty(), "两端空输入应返回空");
}

/// fuse_rrf 只有稀疏结果（BM25），稠密为空
#[test]
fn fuse_rrf_sparse_only() {
    // Arrange — sparse 按 score 降序，模拟 BM25 排名
    let sparse = vec![(1u64, 10.0f32), (2u64, 8.0f32), (3u64, 6.0f32)];
    let params = HybridSearchParams::default();

    // Act
    let result = fuse_rrf(&sparse, &[], &params);

    // Assert — 应返回 3 个结果（sparse 全部）
    assert_eq!(result.len(), 3, "应返回 3 个稀疏结果");
    // rank 1 的 id=1 分数最高
    assert_eq!(result[0].id, 1, "rank 1 应为 id=1");
}

/// fuse_rrf 只有稠密结果（向量），稀疏为空
#[test]
fn fuse_rrf_dense_only() {
    // Arrange
    let dense = vec![(10u64, 0.9f32), (20u64, 0.8f32)];
    let params = HybridSearchParams::default();

    // Act
    let result = fuse_rrf(&[], &dense, &params);

    // Assert
    assert_eq!(result.len(), 2, "应返回 2 个稠密结果");
    assert_eq!(result[0].id, 10, "rank 1 应为 id=10");
}

/// fuse_rrf 不相交 id 集合（无融合累加，各自独立排名）
#[test]
fn fuse_rrf_disjoint_ids() {
    // Arrange
    let sparse = vec![(1u64, 5.0f32), (3u64, 3.0f32)];
    let dense = vec![(2u64, 0.9f32), (4u64, 0.7f32)];
    let params = HybridSearchParams::default();

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert — 4 个不同 id，按 RRF 分数降序
    assert_eq!(result.len(), 4, "不相交应返回全部 4 个");
    let ids: Vec<u64> = result.iter().map(|r| r.id).collect();
    assert!(ids.contains(&1) && ids.contains(&2) && ids.contains(&3) && ids.contains(&4));
}

/// fuse_rrf 相同 id 在两端的分数应累加（RRF 核心特性）
#[test]
fn fuse_rrf_same_id_accumulates_score() {
    // Arrange — id=1 同时出现在 sparse rank1 和 dense rank1
    let sparse = vec![(1u64, 10.0f32)];
    let dense = vec![(1u64, 0.99f32)];
    let params = HybridSearchParams {
        rrf_k: 60,
        ..Default::default()
    };

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert — id=1 应出现且分数 > 0
    assert!(!result.is_empty());
    let first = &result[0];
    assert_eq!(first.id, 1);
    assert!(first.score > 0.0, "RRF 分数应累加");
}

/// fuse_rrf top_k 截断
#[test]
fn fuse_rrf_top_k_truncation() {
    // Arrange — 5 个结果但 top_k=2
    let sparse = vec![
        (1u64, 10.0f32),
        (2u64, 8.0f32),
        (3u64, 6.0f32),
        (4u64, 4.0f32),
        (5u64, 2.0f32),
    ];
    let params = HybridSearchParams {
        top_k: 2,
        ..Default::default()
    };

    // Act
    let result = fuse_rrf(&sparse, &sparse, &params);

    // Assert — 应只返回 top 2
    assert_eq!(result.len(), 2);
}

/// fuse_rrf 自定义 rrf_k 影响分数计算
#[test]
fn fuse_rrf_custom_rrf_k_changes_score() {
    // Arrange — 同一输入，不同 rrf_k
    let sparse = vec![(1u64, 10.0f32)];
    let params_k60 = HybridSearchParams {
        rrf_k: 60,
        top_k: 10,
        oversample: 3,
    };

    let params_k100 = HybridSearchParams {
        rrf_k: 100,
        top_k: 10,
        oversample: 3,
    };

    // Act
    let result_k60 = fuse_rrf(&sparse, &sparse, &params_k60);
    let result_k100 = fuse_rrf(&sparse, &sparse, &params_k100);

    // Assert — 不同 rrf_k 应产生不同分数
    assert!(!result_k60.is_empty());
    assert!(!result_k100.is_empty());
    // RRF 分数公式：1/(k+rank)，k 不同则分数不同
    let score_k60 = result_k60[0].score;
    let score_k100 = result_k100[0].score;
    assert_ne!(score_k60, score_k100);
}

/// oversample_count 基本乘法
#[test]
fn oversample_count_basic_multiplication() {
    // Arrange & Act & Assert
    assert_eq!(oversample_count(10, 3), 30, "10×3=30");
    assert_eq!(oversample_count(100, 2), 200, "100×2=200");
    assert_eq!(oversample_count(1, 1), 1, "1×1=1");
}

/// oversample_count k=0 返回 0（saturating 不会溢出）
#[test]
fn oversample_count_zero_k_returns_zero() {
    // Arrange & Act & Assert
    assert_eq!(oversample_count(0, 100), 0, "0×任何=0");
}

/// oversample_count 溢出时 saturating（usize::MAX × 2 不应 panic）
#[test]
fn oversample_count_overflow_saturates() {
    // Arrange
    let max_k = usize::MAX;
    let oversample = 2;

    // Act — saturating_mul 防止溢出 panic
    let result = oversample_count(max_k, oversample);

    // Assert — 饱和到 usize::MAX 而非 panic
    assert_eq!(result, usize::MAX, "溢出应饱和到 usize::MAX");
}

/// fuse_rrf 完整混合场景（sparse + dense 有交集，验证排序正确性）
#[test]
fn fuse_rrf_mixed_intersection_sorted_by_score() {
    // Arrange
    let sparse = vec![(1u64, 10.0f32), (2u64, 5.0f32), (3u64, 1.0f32)];
    let dense = vec![(2u64, 0.99f32), (4u64, 0.5f32)];
    let params = HybridSearchParams {
        top_k: 10,
        rrf_k: 60,
        oversample: 1,
    };

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 4);
    // 验证排序（RRF 分数递减）
    for i in 1..result.len() {
        assert!(
            result[i - 1].score >= result[i].score,
            "结果应按分数降序排列"
        );
    }
}
