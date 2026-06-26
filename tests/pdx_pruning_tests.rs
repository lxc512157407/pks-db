//! PDX 列式存储布局与剪枝搜索集成测试
//! （铁律 16 合规：从 src/storage/vector/pdx_layout/pruning.rs 迁移至 tests/）
//!
//! 覆盖 PdxBlock 列式布局、PDX-BOND 精确搜索、ADSampling 风格近似搜索。

use std::collections::HashSet;

use pks_db::storage::vector::pdx_layout::layout::{PdxBlock, PdxStore};

/// 验证 PdxBlock 列式布局：水平向量转列式存储后各维度切片正确
#[test]
fn pdx_block_columnar_layout() {
    // Arrange — 3 个 3 维向量
    let vectors = vec![
        (1u64, vec![1.0, 2.0, 3.0]),
        (2u64, vec![4.0, 5.0, 6.0]),
        (3u64, vec![7.0, 8.0, 9.0]),
    ];

    // Act — 构建列式 Block
    let block = PdxBlock::from_vectors(&vectors);

    // Assert — 维度切片按列存储：dim 0 = [1,4,7]，dim 1 = [2,5,8]，dim 2 = [3,6,9]
    assert_eq!(block.num_vectors, 3, "向量数量应为 3");
    assert_eq!(block.dimensions, 3, "维度数应为 3");
    assert_eq!(
        block.dimension_slice(0),
        &[1.0, 4.0, 7.0],
        "第 0 维切片错误"
    );
    assert_eq!(
        block.dimension_slice(1),
        &[2.0, 5.0, 8.0],
        "第 1 维切片错误"
    );
    assert_eq!(
        block.dimension_slice(2),
        &[3.0, 6.0, 9.0],
        "第 2 维切片错误"
    );
}

/// 验证 PDX-BOND 精确搜索：100 条向量中查询应返回 top-5，最近距离极小
#[test]
fn pdx_exact_search_returns_nearest() {
    // Arrange — 构造 100 条 3 维向量（线性分布）
    let mut store = PdxStore::new(3);
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| {
            let base = i as f32 * 0.1;
            (i, vec![base, base + 1.0, base + 2.0])
        })
        .collect();
    store.insert_batch(&vectors);

    // Act — 查询 [5,6,7] 的 top-5
    let query = vec![5.0, 6.0, 7.0];
    let results = store.search(&query, 5);

    // Assert — 返回 5 条结果，最近距离 < 0.5
    assert_eq!(results.len(), 5, "应返回 5 条最近邻");
    assert!(
        results[0].distance < 0.5,
        "最近邻距离应 < 0.5，实际: {}",
        results[0].distance
    );
}

/// 验证 ADSampling 风格近似搜索：与精确搜索结果应有显著重叠
#[test]
fn pdx_approx_search_overlaps_with_exact() {
    // Arrange — 构造 1000 条 128 维正弦分布向量
    let mut store = PdxStore::new(128);
    let vectors: Vec<(u64, Vec<f32>)> = (0..1000)
        .map(|i| {
            (
                i,
                (0..128)
                    .map(|d| (i as f32 * 0.01 + d as f32 * 0.001).sin())
                    .collect(),
            )
        })
        .collect();
    store.insert_batch(&vectors);

    // Act — 同一查询分别用精确/近似（采样 32 维）搜索 top-10
    let query: Vec<f32> = (0..128).map(|d| (5.0 + d as f32 * 0.001).sin()).collect();
    let exact = store.search(&query, 10);
    let approx = store.search_approx(&query, 10, 32);

    // Assert — 近似搜索返回 10 条，top-5 与精确搜索至少 2 个重叠
    assert_eq!(approx.len(), 10, "近似搜索应返回 10 条");
    let exact_ids: HashSet<u64> = exact.iter().take(5).map(|r| r.id).collect();
    let approx_ids: HashSet<u64> = approx.iter().take(5).map(|r| r.id).collect();
    let overlap = exact_ids.intersection(&approx_ids).count();
    assert!(
        overlap >= 2,
        "精确/近似 top-5 至少应有 2 个重叠，实际 {}",
        overlap
    );
}
