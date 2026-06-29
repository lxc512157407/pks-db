//! hybrid_search.rs 专项覆盖测试
//!
//! 覆盖目标：HybridSearchParams + Default + HybridSearchResult + fuse_rrf + oversample_count
//! 全部 public API，含空/单侧/disjoint/同 id 累加/top_k 截断/自定义 rrf_k/溢出饱和

use pks_db::executor::hybrid_search::{
    HybridSearchParams, HybridSearchResult, fuse_rrf, oversample_count,
};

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

    // Act
    let cloned = params.clone();
    let debug = format!("{:?}", params);

    // Assert
    assert_eq!(cloned.top_k, 50);
    assert_eq!(cloned.rrf_k, 30);
    assert_eq!(cloned.oversample, 5);
    assert!(debug.contains("HybridSearchParams"), "Debug 含类型名");
}

/// HybridSearchResult 构造 + PartialEq + Debug
#[test]
fn hybrid_search_result_construction_eq_debug() {
    // Arrange
    let r1 = HybridSearchResult {
        id: 42,
        score: 0.95,
    };
    let r2 = HybridSearchResult {
        id: 42,
        score: 0.95,
    };
    let r3 = HybridSearchResult {
        id: 42,
        score: 0.90,
    };

    // Act
    let debug = format!("{:?}", r1);

    // Assert — PartialEq 语义
    assert_eq!(r1, r2, "相同 id+score 应相等");
    assert_ne!(r1, r3, "不同 score 应不等");
    assert!(debug.contains("HybridSearchResult"), "Debug 含类型名");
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

    // Assert — 仅 1 个 id（去重+累加）
    assert_eq!(result.len(), 1, "相同 id 应合并为 1 个");
    // RRF 分数 = 1/(60+1) + 1/(60+1) = 2/61 ≈ 0.0328
    let expected = 2.0 / 61.0;
    assert!(
        (result[0].score - expected).abs() < 1e-10,
        "RRF 累加分 {} 应 ≈ {}",
        result[0].score,
        expected
    );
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
    let result = fuse_rrf(&sparse, &[], &params);

    // Assert — 只返回前 2 个
    assert_eq!(result.len(), 2, "top_k=2 应截断为 2 个");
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
    let params_k1 = HybridSearchParams {
        rrf_k: 1,
        top_k: 10,
        oversample: 3,
    };

    // Act
    let r60 = fuse_rrf(&sparse, &[], &params_k60);
    let r1 = fuse_rrf(&sparse, &[], &params_k1);

    // Assert — rrf_k=1 时分数 = 1/(1+1) = 0.5；rrf_k=60 时 = 1/61 ≈ 0.0164
    let score_k60 = 1.0 / 61.0;
    let score_k1 = 1.0 / 2.0;
    assert!(
        (r60[0].score - score_k60).abs() < 1e-10,
        "k=60 分数应 ≈ {}",
        score_k60
    );
    assert!(
        (r1[0].score - score_k1).abs() < 1e-10,
        "k=1 分数应 ≈ {}",
        score_k1
    );
    assert!(r1[0].score > r60[0].score, "k 越小分数越大");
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

    // Assert — 4 个不同 id（id=2 出现在两端合并为 1 个）
    assert_eq!(result.len(), 4, "去重后应 4 个");
    // 结果按 RRF 分数降序（id=2 在两端都 rank 靠前，分数最高）
    assert_eq!(result[0].id, 2, "id=2 双端命中应排第一");
    // 验证降序
    for i in 1..result.len() {
        assert!(
            result[i - 1].score >= result[i].score,
            "结果应按分数降序排列"
        );
    }
}
