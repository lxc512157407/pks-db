//! IVF-PQ 错误路径 & 边界条件测试 — Plan 0 覆盖率补充
//!
//! 覆盖 P0 缺口：#49 untrained insert, #50 dim mismatch, #52 empty index search,
//! #46 dim/m assert, #47 too few train data, #53 batch_search, #54 remove

use pks_db::storage::vector::{IvfPqConfig, IvfPqIndex};

/// 构造一个适合测试的小 IvfPqConfig（nlist 小，确保 train 不会跳过）
fn small_config(dim: usize, m: usize) -> IvfPqConfig {
    IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        m,
        dim,
        metric: pks_db::storage::vector::DistanceMetric::L2,
        kmeans_iters: 5,
    }
}

// ============================================================================
// P0 #49: insert 未训练时返回 false
// ============================================================================

/// 未训练时 insert 应返回 false，且不 panic
#[test]
fn ivf_pq_insert_untrained_returns_false() {
    let config = small_config(128, 8);
    let mut index = IvfPqIndex::new(config);
    let result = index.insert(1, vec![1.0f32; 128]);
    assert!(!result, "未训练时 insert 应返回 false");
}

// ============================================================================
// P0 #50: insert 维度不匹配返回 false
// ============================================================================

/// 训练后，insert 维度不匹配应返回 false
#[test]
fn ivf_pq_insert_dimension_mismatch_returns_false() {
    let config = small_config(16, 4);
    let mut index = IvfPqIndex::new(config);

    // 训练：提供足量数据（≥ nlist=4）
    let data: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    index.train(&data);

    // 插入正确维度→成功
    assert!(index.insert(1, vec![1.0f32; 16]), "正确维度 insert 应成功");

    // 插入错误维度→失败
    let result = index.insert(2, vec![2.0f32; 32]);
    assert!(!result, "维度不匹配时 insert 应返回 false");
}

// ============================================================================
// P0 #52: search 未训练/空索引返回空
// ============================================================================

/// 未训练时 search 应返回空结果
#[test]
fn ivf_pq_search_untrained_returns_empty() {
    let config = small_config(128, 8);
    let index = IvfPqIndex::new(config);
    let results = index.search(&vec![1.0f32; 128], 10);
    assert!(results.is_empty(), "未训练时 search 应返回空");
}

/// 训练后但未插入数据时 search 应返回空
#[test]
fn ivf_pq_search_empty_index_returns_empty() {
    let config = small_config(16, 4);
    let mut index = IvfPqIndex::new(config);

    let data: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    index.train(&data);

    // 训练完成但 total_inserted=0
    let results = index.search(&[1.0f32; 16], 10);
    assert!(results.is_empty(), "空索引 search 应返回空");
}

// ============================================================================
// P0 #46: train 时 dim 不能被 m 整除（安全返回）
// ============================================================================

/// train 时 dim%m != 0 应安全返回（不 panic），不标记 trained
#[test]
fn ivf_pq_train_dim_not_divisible_by_m_does_not_panic() {
    let config = small_config(15, 8);
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..10).map(|i| vec![i as f32; 15]).collect();
    // 不应 panic，应安全返回
    index.train(&data);

    // train 被跳过 → trained=false → search 返回空
    let results = index.search(&[1.0f32; 15], 5);
    assert!(results.is_empty(), "dim%m!=0 时 train 被跳过，索引未训练");
}

// ============================================================================
// P0 #47: train 时训练数据量不足
// ============================================================================

/// train 时数据量 < nlist 应跳过训练（不 panic）
#[test]
fn ivf_pq_train_with_insufficient_data() {
    let mut config = small_config(16, 4);
    config.nlist = 20;
    let mut index = IvfPqIndex::new(config);

    // 只有 5 条数据，远少于 nlist=20
    let data: Vec<Vec<f32>> = (0..5).map(|i| vec![i as f32; 16]).collect();
    // 不应 panic
    index.train(&data);

    // 训练被跳过 → trained=false → search 返回空
    let results = index.search(&[1.0f32; 16], 3);
    assert!(results.is_empty(), "数据不足时 train 被跳过");
}

// ============================================================================
// remove 边界：删除不存在的 ID
// ============================================================================

/// 删除不存在的向量应返回 false
#[test]
fn ivf_pq_remove_nonexistent_returns_false() {
    let config = small_config(128, 8);
    let mut index = IvfPqIndex::new(config);
    let result = index.remove(999);
    assert!(!result, "删除不存在向量应返回 false");
}

// ============================================================================
// P1 #53: batch_search 批量查询
// ============================================================================

/// 训练+插入后 batch_search 应返回正确数量
#[test]
fn ivf_pq_batch_search_returns_correct_count() {
    let config = small_config(8, 4);
    let mut index = IvfPqIndex::new(config);

    let data: Vec<Vec<f32>> = (0..100).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);

    for i in 0..20 {
        index.insert(i, vec![i as f32; 8]);
    }

    let queries: Vec<Vec<f32>> = vec![vec![5.0f32; 8], vec![15.0f32; 8]];
    let results = index.batch_search(&queries, 3);
    assert_eq!(results.len(), 2, "批量搜索应返回与查询相同数量的结果组");
    assert!(results.iter().all(|r| r.len() <= 3), "每组结果数量应 ≤ k");
}

// ============================================================================
// 正常流程：train → insert → search → remove 端到端
// ============================================================================

/// 完整的 train → insert → search → remove 工作流
#[test]
fn ivf_pq_full_workflow_train_insert_search_remove() {
    let config = small_config(8, 4);
    let mut index = IvfPqIndex::new(config);

    // 训练
    let data: Vec<Vec<f32>> = (0..100).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);

    // 插入
    assert!(index.insert(10, vec![1.0f32; 8]));
    assert!(index.insert(20, vec![2.0f32; 8]));
    assert!(index.insert(30, vec![9.0f32; 8]));

    // 搜索（找与 [1.0f32;8] 最近的）
    let results = index.search(&[1.0f32; 8], 2);
    assert!(!results.is_empty(), "search 应返回结果");
    assert_eq!(results[0].0, 10, "最近邻应为 key=10");

    // 删除
    assert!(index.remove(10));
    assert!(!index.remove(10), "重复删除应返回 false");

    // 搜索：删除后 key=10 不应出现
    let after = index.search(&[1.0f32; 8], 3);
    assert!(
        after.iter().all(|(id, _)| *id != 10),
        "删除后 key=10 不应出现"
    );
}
