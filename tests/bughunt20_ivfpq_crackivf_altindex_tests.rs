//! ROUND-BugHunt-20：IVF-PQ + CrackIVF + ALT-Index 边界/异常 bug 猎杀
//!
//! 覆盖模块：
//! - vector::ivf_pq（IvfPqConfig / IvfPqIndex / kmeans / kmeans_public）
//! - vector::crack_ivf（CrackIvfConfig / CrackIvfIndex / partitioning / search）
//! - alt_index（ART / GPL / AltIndex / AltIndexManager）

use pks_db::storage::alt_index::art::ArtNode;
use pks_db::storage::alt_index::{
    AltIndex, AltIndexConfig, AltIndexManager, LinearSegment, gpl_segment,
};
use pks_db::storage::vector::{
    CrackIvfConfig, CrackIvfIndex, DistanceMetric, IvfPqConfig, IvfPqIndex,
};

// ═══════════════════════════════════════════════════════════════
// 1. IVF-PQ 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn ivfpq_config_default() {
    let config = IvfPqConfig::default();
    assert_eq!(config.nlist, 256);
    assert_eq!(config.nprobe, 8);
    assert_eq!(config.m, 8);
    assert_eq!(config.dim, 128);
}

#[test]
fn ivfpq_new_with_invalid_config() {
    // dim 不能被 m 整除 → 不 panic
    let config = IvfPqConfig {
        dim: 10,
        m: 3,
        ..Default::default()
    };
    let index = IvfPqIndex::new(config);
    assert!(!index.is_trained());
    assert_eq!(index.len(), 0);
    assert!(index.is_empty());
}

#[test]
fn ivfpq_train_nlist_zero() {
    // nlist=0 → 不 panic，不 trained
    let config = IvfPqConfig {
        nlist: 0,
        dim: 8,
        m: 4,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..10).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    assert!(!index.is_trained());
}

#[test]
fn ivfpq_train_insufficient_data() {
    // 训练数据 < nlist → 不 panic，不 trained
    let config = IvfPqConfig {
        nlist: 16,
        dim: 8,
        m: 4,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..5).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    assert!(!index.is_trained());
}

#[test]
fn ivfpq_train_dim_not_divisible() {
    // dim 不能整除 m → 不 panic，不 trained
    let config = IvfPqConfig {
        nlist: 4,
        dim: 10,
        m: 3,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..100).map(|i| vec![i as f32; 10]).collect();
    index.train(&data);
    assert!(!index.is_trained());
}

#[test]
fn ivfpq_train_empty_data() {
    // 空训练数据 → 不 panic
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    index.train(&[]);
    assert!(!index.is_trained());
}

#[test]
fn ivfpq_train_then_insert_search() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);

    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    assert!(index.is_trained());

    // 插入训练数据中的向量
    for (i, v) in data.iter().enumerate() {
        assert!(index.insert(i as u64, v.clone()));
    }
    assert_eq!(index.len(), 40);

    // 搜索
    let results = index.search(&vec![5.0; 8], 3);
    assert!(!results.is_empty());
    assert!(results.len() <= 3);
}

#[test]
fn ivfpq_insert_before_train() {
    let config = IvfPqConfig::default();
    let mut index = IvfPqIndex::new(config);
    assert!(!index.insert(0, vec![1.0; 128]));
    assert_eq!(index.len(), 0);
}

#[test]
fn ivfpq_insert_wrong_dim() {
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);

    assert!(!index.insert(0, vec![1.0; 4])); // 维度错误
    assert!(!index.insert(0, vec![1.0; 16])); // 维度错误
    assert_eq!(index.len(), 0);
}

#[test]
fn ivfpq_search_before_train() {
    let config = IvfPqConfig::default();
    let index = IvfPqIndex::new(config);
    assert!(index.search(&vec![1.0; 128], 5).is_empty());
}

#[test]
fn ivfpq_search_k_zero() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    for (i, v) in data.iter().enumerate() {
        index.insert(i as u64, v.clone());
    }
    let results = index.search(&vec![5.0; 8], 0);
    assert!(results.is_empty());
}

#[test]
fn ivfpq_batch_search() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    for (i, v) in data.iter().enumerate() {
        index.insert(i as u64, v.clone());
    }
    let queries = vec![vec![1.0; 8], vec![10.0; 8], vec![20.0; 8]];
    let results = index.batch_search(&queries, 3);
    assert_eq!(results.len(), 3);
}

#[test]
fn ivfpq_search_tribase() {
    let config = IvfPqConfig {
        nlist: 4,
        nprobe: 2,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    for (i, v) in data.iter().enumerate() {
        index.insert(i as u64, v.clone());
    }
    let results = index.search_tribase(&vec![5.0; 8], 3);
    assert!(!results.is_empty());
    assert!(results.len() <= 3);
}

#[test]
fn ivfpq_search_tribase_before_train() {
    let config = IvfPqConfig::default();
    let index = IvfPqIndex::new(config);
    assert!(index.search_tribase(&vec![1.0; 128], 5).is_empty());
}

#[test]
fn ivfpq_search_tribase_empty() {
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    // 不插入任何向量
    assert!(index.search_tribase(&vec![5.0; 8], 3).is_empty());
}

#[test]
fn ivfpq_remove() {
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    for (i, v) in data.iter().enumerate() {
        index.insert(i as u64, v.clone());
    }
    assert_eq!(index.len(), 40);
    assert!(index.remove(0));
    assert_eq!(index.len(), 39);
    assert!(!index.remove(999)); // 不存在的 ID
}

#[test]
fn ivfpq_set_nprobe() {
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    index.set_nprobe(16);
    // 不应 panic
}

#[test]
fn ivfpq_set_nprobe_zero() {
    let config = IvfPqConfig::default();
    let mut index = IvfPqIndex::new(config);
    index.set_nprobe(0); // 0 被忽略
}

#[test]
fn ivfpq_check_quake_actions() {
    let config = IvfPqConfig {
        nlist: 4,
        dim: 8,
        m: 4,
        kmeans_iters: 5,
        ..Default::default()
    };
    let mut index = IvfPqIndex::new(config);
    let data: Vec<Vec<f32>> = (0..40).map(|i| vec![i as f32; 8]).collect();
    index.train(&data);
    let actions = index.check_quake_actions();
    // 返回 Vec，不 panic
    let _ = actions.len();
}

// kmeans_public 是 pub(crate)，外部无法测试 — 已移除

// ═══════════════════════════════════════════════════════════════
// 2. CrackIVF 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn crackivf_config_default() {
    let config = CrackIvfConfig::default();
    assert_eq!(config.dim, 128);
    assert_eq!(config.max_partitions, 256);
    assert_eq!(config.split_threshold, 100);
    assert_eq!(config.nprobe, 8);
}

#[test]
fn crackivf_new() {
    let config = CrackIvfConfig {
        dim: 4,
        ..Default::default()
    };
    let index = CrackIvfIndex::new(config);
    assert_eq!(index.len(), 0);
    assert!(index.is_empty());
    assert_eq!(index.num_partitions(), 0);
    assert_eq!(index.query_count(), 0);
}

#[test]
fn crackivf_insert_first_vector() {
    let config = CrackIvfConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = CrackIvfIndex::new(config);
    index.insert(0, vec![1.0, 2.0, 3.0, 4.0]);
    assert_eq!(index.len(), 1);
    assert!(!index.is_empty());
    assert_eq!(index.num_partitions(), 1);
}

#[test]
fn crackivf_insert_wrong_dim() {
    let config = CrackIvfConfig {
        dim: 4,
        ..Default::default()
    };
    let mut index = CrackIvfIndex::new(config);
    index.insert(0, vec![1.0, 2.0]); // 维度错误
    assert_eq!(index.len(), 0);
    assert_eq!(index.num_partitions(), 0);
}

#[test]
fn crackivf_insert_multiple() {
    let config = CrackIvfConfig {
        dim: 4,
        split_threshold: 10,
        max_partitions: 16,
        ..Default::default()
    };
    let mut index = CrackIvfIndex::new(config);
    for i in 0..20u64 {
        index.insert(i, vec![i as f32; 4]);
    }
    assert_eq!(index.len(), 20);
    assert!(index.num_partitions() >= 1);
}

// ═══════════════════════════════════════════════════════════════
// 3. ART 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn art_insert_lookup_single() {
    let mut node = ArtNode::new();
    node.insert(42, 100, 0);
    assert_eq!(node.lookup(42, 0), Some(100));
    assert_eq!(node.lookup(99, 0), None);
}

#[test]
fn art_insert_overwrite() {
    let mut node = ArtNode::new();
    node.insert(42, 100, 0);
    node.insert(42, 200, 0);
    assert_eq!(node.lookup(42, 0), Some(200));
}

#[test]
fn art_multiple_keys_creates_inner() {
    let mut node = ArtNode::new();
    node.insert(0, 10, 0); // bytes: [0,0,0,0,0,0,0,0]
    node.insert(256, 20, 0); // bytes: [0,0,0,0,0,0,1,0]
    assert_eq!(node.lookup(0, 0), Some(10));
    assert_eq!(node.lookup(256, 0), Some(20));
}

#[test]
fn art_lookup_empty_node() {
    let node = ArtNode::new();
    assert_eq!(node.lookup(42, 0), None);
}

#[test]
fn art_insert_large_range() {
    let mut node = ArtNode::new();
    for i in 0..100i64 {
        node.insert(i, i as usize, 0);
    }
    for i in 0..100i64 {
        assert_eq!(node.lookup(i, 0), Some(i as usize));
    }
    assert_eq!(node.lookup(100, 0), None);
}

#[test]
fn art_insert_max_values() {
    let mut node = ArtNode::new();
    node.insert(i64::MIN, 1, 0);
    node.insert(i64::MAX, 2, 0);
    node.insert(0, 3, 0);
    assert_eq!(node.lookup(i64::MIN, 0), Some(1));
    assert_eq!(node.lookup(i64::MAX, 0), Some(2));
    assert_eq!(node.lookup(0, 0), Some(3));
}

#[test]
fn art_insert_duplicate_under_inner() {
    // 测试 inner 节点下 leaf 覆盖
    let mut node = ArtNode::new();
    node.insert(0x0100, 10, 0);
    node.insert(0x0101, 20, 0);
    // 覆盖第一个 key
    node.insert(0x0100, 30, 0);
    assert_eq!(node.lookup(0x0100, 0), Some(30));
    assert_eq!(node.lookup(0x0101, 0), Some(20));
}

// ═══════════════════════════════════════════════════════════════
// 4. GPL 分段线性模型边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn gpl_segment_empty() {
    let result = gpl_segment(&[], 10);
    assert!(result.is_empty());
}

#[test]
fn gpl_segment_single_point() {
    let data = vec![(42i64, 0usize)];
    let result = gpl_segment(&data, 10);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].start_key, 42);
    assert_eq!(result[0].end_key, 42);
}

#[test]
fn gpl_segment_linear() {
    let data: Vec<(i64, usize)> = (0..100i64).map(|i| (i * 2, i as usize)).collect();
    let result = gpl_segment(&data, 1);
    // 线性数据应在误差阈值内用很少的段拟合
    assert!(!result.is_empty());
    assert!(result.len() <= 5);
}

#[test]
fn gpl_segment_max_error_zero() {
    // 误差阈值=0 → 每两个点一段
    let data = vec![(0i64, 0usize), (1, 0), (2, 1), (3, 1)];
    let result = gpl_segment(&data, 0);
    assert!(!result.is_empty());
}

#[test]
fn gpl_segment_constant_positions() {
    // 所有 y 值相同 → 应拟合为一条水平线
    let data: Vec<(i64, usize)> = (0..10i64).map(|i| (i, 5usize)).collect();
    let result = gpl_segment(&data, 0);
    assert!(!result.is_empty());
    for seg in &result {
        assert!(seg.slope.abs() < 1e-6);
    }
}

// ═══════════════════════════════════════════════════════════════
// 5. LinearSegment 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn linear_segment_predict_basic() {
    let seg = LinearSegment {
        start_key: 0,
        end_key: 100,
        slope: 1.0,
        intercept: 0.0,
        max_error: 0,
    };
    assert_eq!(seg.predict(50), 50);
    assert_eq!(seg.predict(0), 0);
    assert_eq!(seg.predict(100), 100);
}

#[test]
fn linear_segment_predict_negative_key() {
    let seg = LinearSegment {
        start_key: 50,
        end_key: 100,
        slope: 2.0,
        intercept: 10.0,
        max_error: 0,
    };
    // key < start_key → delta 为负 → pos 可能 < 0 → clamp 到 0
    let pos = seg.predict(0);
    assert_eq!(pos, 0); // max(0, 2.0*(-50) + 10) = max(0, -90) = 0
}

#[test]
fn linear_segment_from_two_points() {
    let seg = LinearSegment::from_two_points(0, 0, 100, 200);
    assert!((seg.slope - 2.0).abs() < 1e-6);
    assert!((seg.intercept - 0.0).abs() < 1e-6);
    assert_eq!(seg.predict(50), 100);
}

#[test]
fn linear_segment_from_two_same_points() {
    // start_key == end_key → key_range=0 → slope=0
    let seg = LinearSegment::from_two_points(50, 10, 50, 100);
    assert!(seg.slope.abs() < 1e-6);
    assert_eq!(seg.predict(50), 10);
}

#[test]
fn linear_segment_predict_i64_boundaries() {
    let seg = LinearSegment {
        start_key: i64::MIN,
        end_key: i64::MAX,
        slope: 0.0,
        intercept: 42.0,
        max_error: 0,
    };
    // 不应 panic（i128 防溢出）
    let pos = seg.predict(i64::MAX);
    assert_eq!(pos, 42);
}

// ═══════════════════════════════════════════════════════════════
// 6. AltIndex + AltIndexManager
// ═══════════════════════════════════════════════════════════════

#[test]
fn alt_index_create() {
    let config = AltIndexConfig::default();
    let _index = AltIndex::new(config);
}

#[test]
fn alt_index_manager_create_get() {
    let mut mgr = AltIndexManager::new();
    let config = AltIndexConfig::default();
    let _idx = mgr.get_or_create("test", config);
    assert!(mgr.get("test").is_some());
    assert!(mgr.get("nonexistent").is_none());
}

#[test]
fn alt_index_manager_list() {
    let mut mgr = AltIndexManager::new();
    let config = AltIndexConfig::default();
    mgr.get_or_create("a", config.clone());
    mgr.get_or_create("b", config.clone());
    mgr.get_or_create("c", config);
    let names = mgr.list();
    assert_eq!(names.len(), 3);
}

#[test]
fn alt_index_manager_get_or_create_idempotent() {
    let mut mgr = AltIndexManager::new();
    let config = AltIndexConfig::default();
    mgr.get_or_create("idx", config.clone());
    mgr.get_or_create("idx", config); // 重复创建 → 返回已有
    let names = mgr.list();
    assert_eq!(names.len(), 1);
}

#[test]
fn alt_index_manager_get_mut() {
    let mut mgr = AltIndexManager::new();
    let config = AltIndexConfig::default();
    mgr.get_or_create("test", config);
    assert!(mgr.get_mut("test").is_some());
    assert!(mgr.get_mut("missing").is_none());
}
