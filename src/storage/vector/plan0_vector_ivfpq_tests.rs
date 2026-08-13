//! Plan 0 S0.12 — IVF-PQ 错误路径补测试
//!
//! 覆盖功能点 #46-57（train 断言、insert 未训练/维度错误、
//! search 空索引、batch_search、remove）
//! 基准来源：baseline/original/src/storage/vector/ivf_pq.rs
use crate::storage::vector::{DistanceMetric, IvfPqConfig, IvfPqIndex};

/// 构造测试用 IVF-PQ 索引（dim=16, nlist=4, m=4）
fn make_config() -> IvfPqConfig {
    IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        m: 4,
        dim: 16,
        metric: DistanceMetric::L2,
        kmeans_iters: 3,
    }
}

/// 构造训练数据（nlist*4 条 16 维向量，保证 ≥ nlist）
fn make_training_data() -> Vec<Vec<f32>> {
    (0..16).map(|i| vec![i as f32 * 0.1; 16]).collect()
}

// ═══════════════════════════════════════════════════════════
//  #49: insert 未训练时返回 false
// ═══════════════════════════════════════════════════════════

/// 未训练时 insert 返回 false
#[test]
fn ivfpq_insert_untrained_returns_false() {
    let mut index = IvfPqIndex::new(make_config());
    let result = index.insert(0, vec![1.0f32; 16]);
    assert!(!result, "未训练时 insert 应返回 false");
}

// ═══════════════════════════════════════════════════════════
//  #50: insert 维度不匹配返回 false
// ═══════════════════════════════════════════════════════════

/// 训练后插入维度不匹配的向量返回 false
#[test]
fn ivfpq_insert_wrong_dim_returns_false() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());

    let result = index.insert(0, vec![1.0f32; 8]);
    assert!(!result, "维度不匹配应返回 false");
}

/// 训练后插入正确维度返回 true
#[test]
fn ivfpq_insert_correct_dim_returns_true() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());

    let result = index.insert(0, vec![1.0f32; 16]);
    assert!(result, "维度匹配且已训练应返回 true");
}

// ═══════════════════════════════════════════════════════════
//  #52: search 未训练/空索引返回空
// ═══════════════════════════════════════════════════════════

/// 未训练时 search 返回空
#[test]
fn ivfpq_search_untrained_returns_empty() {
    let index = IvfPqIndex::new(make_config());
    let results = index.search(&[1.0f32; 16], 5);
    assert!(results.is_empty(), "未训练时 search 应返回空");
}

/// 训练后但无数据时 search 返回空
#[test]
fn ivfpq_search_empty_index_returns_empty() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    let results = index.search(&[1.0f32; 16], 5);
    assert!(results.is_empty(), "空索引 search 应返回空");
}

/// 插入数据后 search 返回非空
#[test]
fn ivfpq_search_with_data_returns_results() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    for i in 0..10 {
        index.insert(i, vec![i as f32 * 0.1; 16]);
    }
    let results = index.search(&[0.5f32; 16], 3);
    assert!(!results.is_empty(), "有数据时 search 应返回结果");
    assert!(results.len() <= 3, "k=3 时最多返回 3 条");
}

// ═══════════════════════════════════════════════════════════
//  #53: batch_search 批量查询
// ═══════════════════════════════════════════════════════════

/// batch_search 返回与查询数等长的结果
#[test]
fn ivfpq_batch_search_returns_correct_count() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    for i in 0..10 {
        index.insert(i, vec![i as f32 * 0.1; 16]);
    }
    let queries = vec![vec![0.5f32; 16], vec![1.0f32; 16], vec![0.0f32; 16]];
    let results = index.batch_search(&queries, 3);
    assert_eq!(results.len(), 3, "批量查询结果数 = 查询数");
}

// ═══════════════════════════════════════════════════════════
//  #54: remove 删除向量
// ═══════════════════════════════════════════════════════════

/// remove 已存在的向量返回 true
#[test]
fn ivfpq_remove_existing_returns_true() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    index.insert(5, vec![0.5f32; 16]);

    let removed = index.remove(5);
    assert!(removed, "删除存在的向量应返回 true");
}

/// remove 不存在的向量返回 false
#[test]
fn ivfpq_remove_nonexistent_returns_false() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());

    let removed = index.remove(999);
    assert!(!removed, "删除不存在的向量应返回 false");
}

/// remove 后 search 不返回已删除的 ID
#[test]
fn ivfpq_remove_then_search_excludes_id() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    for i in 0..10 {
        index.insert(i, vec![i as f32 * 0.1; 16]);
    }
    index.remove(5);

    let results = index.search(&[0.5f32; 16], 10);
    let ids: Vec<u64> = results.iter().map(|(id, _)| *id).collect();
    assert!(!ids.contains(&5), "已删除的 ID 5 不应出现在搜索结果中");
}

// ═══════════════════════════════════════════════════════════
//  审计19 🔴-3 回归：search 必须校验 query 维度
//  原代码 search 只校验 trained/total_inserted，不校验 query.len()==dim。
//  pq_distance 中 &query[start..end] (end 可达 dim)，短 query → OOB panic。
//  修复：query.len()!=dim 返回空 Vec（不 panic）。
// ═══════════════════════════════════════════════════════════

/// 短 query（长度 < dim）不得 panic，返回空结果
#[test]
fn ivfpq_search_short_query_returns_empty_not_panic() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    for i in 0..10 {
        index.insert(i, vec![i as f32 * 0.1; 16]);
    }
    // dim=16，传 8 维 query → 修复前 OOB panic，修复后空 Vec
    let results = index.search(&[0.5f32; 8], 5);
    assert!(
        results.is_empty(),
        "短 query（len<dim）必须返回空而非 panic"
    );
}

/// 空 query 不得 panic
#[test]
fn ivfpq_search_empty_query_returns_empty_not_panic() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    index.insert(0, vec![1.0f32; 16]);
    let results = index.search(&[], 5);
    assert!(results.is_empty(), "空 query 必须返回空而非 panic");
}

/// 长 query（len > dim）同样不得 panic
#[test]
fn ivfpq_search_long_query_returns_empty_not_panic() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    index.insert(0, vec![1.0f32; 16]);
    let results = index.search(&[0.5f32; 32], 5);
    assert!(
        results.is_empty(),
        "长 query（len>dim）必须返回空而非 panic"
    );
}

/// 正确维度 query 仍可搜索（守卫不误杀）
#[test]
fn ivfpq_search_correct_dim_query_works() {
    let mut index = IvfPqIndex::new(make_config());
    index.train(&make_training_data());
    for i in 0..10 {
        index.insert(i, vec![i as f32 * 0.1; 16]);
    }
    let results = index.search(&[0.5f32; 16], 5);
    assert!(!results.is_empty(), "正确维度 query 必须返回结果");
}
