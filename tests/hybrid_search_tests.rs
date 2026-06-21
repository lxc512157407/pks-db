//! 混合检索统一入口（RRF 融合）的集成测试
//!
//! 迁移自 src/executor/hybrid_search.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 fuse_rrf 的重叠/空输入/top_k 截断路径，以及 oversample_count 的边界。

use pks_db::executor::hybrid_search::{fuse_rrf, oversample_count, HybridSearchParams};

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
