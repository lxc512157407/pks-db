//! vector::hnsw::search_adaptive 覆盖率驱动集成测试
//!
//! 对标源文件：src/storage/vector/hnsw/search_adaptive.rs
//!
//! 通过 public API（search_dabs / search_dabs_filtered）间接覆盖全部私有方法：
//! - descend_to_layer0 / dabs_search_layer / dabs_init_heaps
//! - should_terminate_by_distance / dabs_process_neighbors / dabs_adjust_ef
//! - init_filtered_result / filtered_should_terminate / filtered_process_neighbors
//! - filtered_push_neighbor / filtered_adjust_ef / collect_dabs_results
//!
//! DABS = 停滞自适应束搜索（Stagnation Adaptive Beam Search）。

use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

/// 构造指定 dim 的最小可用 HnswConfig（L2 度量）。
fn cfg(dim: usize) -> HnswConfig {
    HnswConfig {
        dim,
        metric: DistanceMetric::L2,
        ..Default::default()
    }
}

// ====================================================================
// search_dabs — 标准 DABS 搜索
// ====================================================================

/// 空索引搜索返回空（entry_point=None 分支）。
#[test]
fn search_dabs_empty_index_returns_empty() {
    // Arrange
    let idx = HnswIndex::new(cfg(4));

    // Act
    let results = idx.search_dabs(&[1.0, 0.0, 0.0, 0.0], 1);

    // Assert
    assert!(results.is_empty(), "空索引搜索应返回空");
}

/// 单元素索引返回该元素。
#[test]
fn search_dabs_single_element_returns_it() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);

    // Act
    let results = idx.search_dabs(&[1.0, 0.0, 0.0, 0.0], 1);

    // Assert
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1, "应返回唯一元素 id=1");
}

/// 多元素索引返回最近邻。
#[test]
fn search_dabs_multiple_elements_returns_nearest() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    idx.insert(3, vec![0.0, 0.0, 1.0, 0.0]);

    // Act — 查询 [1,0,0,0]，最近邻是 id=1
    let results = idx.search_dabs(&[1.0, 0.0, 0.0, 0.0], 2);

    // Assert
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].0, 1, "最近邻应为 id=1（距离=0）");
}

/// k 大于索引元素数时返回全部（不超过元素数）。
#[test]
fn search_dabs_k_exceeds_index_size() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    // Act — k=10 远大于元素数 2
    let results = idx.search_dabs(&[1.0, 0.0, 0.0, 0.0], 10);

    // Assert
    assert!(results.len() <= 2, "结果不应超过索引元素数");
    assert!(!results.is_empty(), "应返回至少 1 个结果");
}

/// 大索引搜索触发自适应束宽调整和停滞检测。
#[test]
fn search_dabs_large_index_triggers_adaptive_adjustment() {
    // Arrange — 50 个向量，足以触发 dabs_adjust_ef 的各分支
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..50u64 {
        idx.insert(i, vec![i as f32 * 0.1, (i as f32 * 0.1) + 1.0]);
    }

    // Act
    let results = idx.search_dabs(&[2.5, 3.5], 5);

    // Assert
    assert!(!results.is_empty(), "大索引应返回结果");
    assert!(results.len() <= 5, "结果数不应超过 k=5");
}

/// 搜索结果按距离升序排列。
#[test]
fn search_dabs_results_sorted_by_distance() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..20u64 {
        idx.insert(i, vec![i as f32, i as f32 * 2.0]);
    }

    // Act
    let results = idx.search_dabs(&[5.0, 10.0], 5);

    // Assert — 结果应按距离升序
    for w in results.windows(2) {
        assert!(
            w[0].1 <= w[1].1,
            "结果应按距离升序，但 {} > {}",
            w[0].1,
            w[1].1
        );
    }
}

// ====================================================================
// search_dabs_filtered — DABS + 结构化过滤
// ====================================================================

/// 过滤搜索：空索引返回空。
#[test]
fn search_dabs_filtered_empty_index_returns_empty() {
    // Arrange
    let idx = HnswIndex::new(cfg(4));

    // Act
    let results = idx.search_dabs_filtered(&[1.0, 0.0, 0.0, 0.0], 1, |_| true);

    // Assert
    assert!(results.is_empty(), "空索引过滤搜索应返回空");
}

/// 过滤搜索：所有元素通过过滤。
#[test]
fn search_dabs_filtered_all_pass() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    // Act
    let results = idx.search_dabs_filtered(&[1.0, 0.0, 0.0, 0.0], 2, |_| true);

    // Assert
    assert_eq!(results.len(), 2, "所有元素通过过滤应返回全部");
}

/// 过滤搜索：无元素通过过滤。
#[test]
fn search_dabs_filtered_none_pass() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0, 0.0]);

    // Act
    let results = idx.search_dabs_filtered(&[1.0, 0.0, 0.0, 0.0], 2, |_| false);

    // Assert
    assert!(results.is_empty(), "无元素通过过滤应返回空");
}

/// 过滤搜索：部分元素通过过滤。
#[test]
fn search_dabs_filtered_partial_pass() {
    // Arrange
    let mut idx = HnswIndex::new(cfg(4));
    idx.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    idx.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    idx.insert(3, vec![0.0, 0.0, 1.0, 0.0]);

    // Act — 只允许 id=2
    let results = idx.search_dabs_filtered(&[0.0, 1.0, 0.0, 0.0], 1, |id| id == 2);

    // Assert
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 2, "过滤应只返回 id=2");
}

/// 过滤搜索：大索引 + 条件过滤触发自适应调整。
#[test]
fn search_dabs_filtered_large_index_conditional() {
    // Arrange — 30 个向量，只允许偶数 id
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..30u64 {
        idx.insert(i, vec![i as f32, i as f32 * 2.0]);
    }

    // Act
    let results = idx.search_dabs_filtered(&[10.0, 20.0], 5, |id| id % 2 == 0);

    // Assert
    assert!(!results.is_empty(), "应返回结果");
    for (id, _) in &results {
        assert_eq!(id % 2, 0, "过滤应只返回偶数 id，但返回了 {id}");
    }
}

/// 过滤搜索：入口点不通过过滤时仍能遍历图。
#[test]
fn search_dabs_filtered_entry_point_excluded_still_traverses() {
    // Arrange — 入口点（id=0）被过滤排除，但图仍连通
    let mut idx = HnswIndex::new(cfg(2));
    for i in 0..15u64 {
        idx.insert(i, vec![i as f32, i as f32 + 1.0]);
    }

    // Act — 排除 id=0（可能是入口点）
    let results = idx.search_dabs_filtered(&[5.0, 6.0], 3, |id| id != 0);

    // Assert — 应仍返回非 0 的结果
    assert!(!results.is_empty(), "入口点被排除后仍应返回结果");
    for (id, _) in &results {
        assert_ne!(*id, 0, "id=0 应被过滤排除");
    }
}
