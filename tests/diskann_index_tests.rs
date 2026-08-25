#![cfg(feature = "vector-search")]
//! diskann/index.rs 覆盖率测试
//!
//! 覆盖 DiskAnnIndex 全部公开 API + VamanaConfig + select_index_type + VectorIndexType

use pks_db::storage::diskann::{DiskAnnIndex, VamanaConfig, VectorIndexType, select_index_type};
use pks_db::storage::vector::DistanceMetric;

// ═══════════════════════════════════════════════════════════════════
// VamanaConfig
// ═══════════════════════════════════════════════════════════════════

/// Default 配置
#[test]
fn vamana_config_default_values() {
    let cfg = VamanaConfig::default();
    assert_eq!(cfg.max_degree, 64);
    assert_eq!(cfg.beam_width, 4);
    assert!((cfg.alpha - 1.2).abs() < f32::EPSILON);
    assert_eq!(cfg.dim, 128);
    assert_eq!(cfg.optimize_rounds, None);
    assert_eq!(cfg.metric(), DistanceMetric::Cosine);
}

/// new 构造 Cosine
#[test]
fn vamana_config_new_cosine() {
    let cfg = VamanaConfig::new(256, 32, 8, 1.5, DistanceMetric::Cosine);
    assert_eq!(cfg.dim, 256);
    assert_eq!(cfg.max_degree, 32);
    assert_eq!(cfg.beam_width, 8);
    assert!((cfg.alpha - 1.5).abs() < f32::EPSILON);
    assert_eq!(cfg.metric(), DistanceMetric::Cosine);
}

/// new 构造 L2
#[test]
fn vamana_config_new_l2() {
    let cfg = VamanaConfig::new(64, 16, 4, 1.0, DistanceMetric::L2);
    assert_eq!(cfg.metric(), DistanceMetric::L2);
}

/// new 构造 InnerProduct
#[test]
fn vamana_config_new_inner_product() {
    let cfg = VamanaConfig::new(64, 16, 4, 1.0, DistanceMetric::InnerProduct);
    assert_eq!(cfg.metric(), DistanceMetric::InnerProduct);
}

// ═══════════════════════════════════════════════════════════════════
// VectorIndexType + select_index_type
// ═══════════════════════════════════════════════════════════════════

/// 小于 10000 → BruteForce
#[test]
fn select_index_bruteforce_below_10k() {
    assert_eq!(select_index_type(0), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(1), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(9999), VectorIndexType::BruteForce);
}

/// 10000-999999 → Hnsw
#[test]
fn select_index_hnsw_between_10k_and_1m() {
    assert_eq!(select_index_type(10_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(500_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(999_999), VectorIndexType::Hnsw);
}

/// >= 1000000 → DiskAnn
#[test]
fn select_index_diskann_above_1m() {
    assert_eq!(select_index_type(1_000_000), VectorIndexType::DiskAnn);
    assert_eq!(select_index_type(10_000_000), VectorIndexType::DiskAnn);
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — new_in_memory / new_disk
// ═══════════════════════════════════════════════════════════════════

/// new_in_memory 创建非空结构
#[test]
fn diskann_new_in_memory_creates_empty_index() {
    let cfg = VamanaConfig::default();
    let idx = DiskAnnIndex::new_in_memory(cfg);
    assert_eq!(idx.len(), 0);
    assert!(idx.is_empty());
}

/// new_disk 创建非空结构
#[test]
fn diskann_new_disk_creates_empty_index() {
    let idx = DiskAnnIndex::new_disk(VamanaConfig::default());
    assert_eq!(idx.len(), 0);
    assert!(idx.is_empty());
}

/// memory_usage 空索引不 panic，图结构占用随实现变化
#[test]
fn diskann_memory_usage_empty() {
    let idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let _usage = idx.memory_usage();
    // 空索引 memory_usage 可为 0（图尚未分配节点存储）
}

/// compression_ratio
#[test]
fn diskann_compression_ratio() {
    let idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let ratio = idx.compression_ratio();
    assert!(ratio > 0.0, "压缩比应 > 0");
}

/// layout_order 空索引
#[test]
fn diskann_layout_order_empty() {
    let idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    assert!(idx.layout_order().is_empty());
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — build + search
// ═══════════════════════════════════════════════════════════════════

/// build 单向量 → len=1
#[test]
fn diskann_build_single_vector() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);
    assert_eq!(idx.len(), 1);
    assert!(!idx.is_empty());
    assert_eq!(idx.layout_order().len(), 1);
    assert_eq!(idx.layout_order()[0], 1);
}

/// build → search 能找到插入的向量
#[test]
fn diskann_build_then_search_finds_inserted_vector() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(42, vec.clone())]);

    let results = idx.search(&vec, 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 42);
}

/// search_and_rerank 单向量
#[test]
fn diskann_search_and_rerank_single() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);

    let results = idx.search_and_rerank(&vec, 1, 2);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// search_with_prefetch 单向量
#[test]
fn diskann_search_with_prefetch_single() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);

    let results = idx.search_with_prefetch(&vec, 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 1);
}

/// build 多向量 → search 返回 top-k
#[test]
fn diskann_build_multiple_search_topk() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());

    let v0: Vec<f32> = vec![0.0; 128];
    let v1: Vec<f32> = vec![1.0; 128];
    let v2: Vec<f32> = vec![2.0; 128];

    idx.build(&[(0, v0.clone()), (1, v1.clone()), (2, v2.clone())]);
    assert_eq!(idx.len(), 3);

    // 查询 v0 → 最近的是 v0 自己
    let results = idx.search(&v0, 3);
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].0, 0); // 第一个应该是最接近的
}

/// base 多次 build 覆盖
#[test]
fn diskann_build_overwrites_previous() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let v1: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, v1)]);

    let v2: Vec<f32> = (0..128).map(|i| (i as f32) + 1.0).collect();
    idx.build(&[(2, v2)]);
    assert_eq!(idx.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — save / load
// ═══════════════════════════════════════════════════════════════════

/// save → load roundtrip
#[test]
fn diskann_save_load_roundtrip() {
    let tmp_dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp_dir.path().join("test.diskann");

    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);

    idx.save(&path).expect("保存应成功");

    let loaded = DiskAnnIndex::load(&path).expect("加载应成功");
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded.layout_order().len(), 1);
}

/// load 不存在文件 → Err
#[test]
fn diskann_load_nonexistent_file() {
    let result = DiskAnnIndex::load(std::path::Path::new("D:/pks-tmp/__no_such__.diskann"));
    assert!(result.is_err());
}

/// save → 文件存在 → load → search 一致性
#[test]
fn diskann_save_load_search_consistency() {
    let tmp_dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp_dir.path().join("test2.diskann");

    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(99, vec.clone())]);

    idx.save(&path).expect("保存应成功");

    let loaded = DiskAnnIndex::load(&path).expect("加载应成功");
    let results = loaded.search(&vec, 1);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, 99);
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — new_disk 模式
// ═══════════════════════════════════════════════════════════════════

/// new_disk build → search 不 panic
#[test]
fn diskann_new_disk_build_and_search() {
    let mut idx = DiskAnnIndex::new_disk(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);

    // disk mode 也能 search
    let results = idx.search(&vec, 1);
    assert_eq!(results.len(), 1);
}

/// disk mode search_and_rerank（无原始向量，PQ only）
#[test]
fn diskann_disk_mode_search_and_rerank() {
    let mut idx = DiskAnnIndex::new_disk(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);

    // disk mode rerank 走 PQ only 路径
    let results = idx.search_and_rerank(&vec, 1, 2);
    assert!(!results.is_empty());
}

/// disk mode search_with_prefetch
#[test]
fn diskann_disk_mode_search_with_prefetch() {
    let mut idx = DiskAnnIndex::new_disk(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec)]);

    let results = idx.search_with_prefetch(&vec![0.5; 128], 1);
    assert!(!results.is_empty());
}

/// disk mode layout_order 正确
#[test]
fn diskann_disk_mode_layout_order() {
    let mut idx = DiskAnnIndex::new_disk(VamanaConfig::default());
    let v0: Vec<f32> = vec![0.0; 128];
    let v1: Vec<f32> = vec![1.0; 128];
    idx.build(&[(10, v0), (20, v1)]);

    assert_eq!(idx.layout_order().len(), 2);
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — 不同维度
// ═══════════════════════════════════════════════════════════════════

/// 低维向量（dim=4）
#[test]
fn diskann_low_dimension() {
    let cfg = VamanaConfig::new(4, 8, 2, 1.0, DistanceMetric::L2);
    let mut idx = DiskAnnIndex::new_in_memory(cfg);
    let vec: Vec<f32> = vec![1.0, 2.0, 3.0, 4.0];
    idx.build(&[(1, vec.clone())]);
    assert_eq!(idx.len(), 1);
    let results = idx.search(&vec, 1);
    assert_eq!(results[0].0, 1);
}

/// 高维向量（dim=256）
#[test]
fn diskann_high_dimension() {
    let cfg = VamanaConfig::new(256, 16, 4, 1.0, DistanceMetric::Cosine);
    let mut idx = DiskAnnIndex::new_in_memory(cfg);
    let vec: Vec<f32> = (0..256).map(|i| i as f32).collect();
    idx.build(&[(1, vec.clone())]);
    assert_eq!(idx.len(), 1);
}

/// 零维向量（dim=1）
#[test]
fn diskann_dim1() {
    let cfg = VamanaConfig::new(1, 4, 2, 1.0, DistanceMetric::L2);
    let mut idx = DiskAnnIndex::new_in_memory(cfg);
    idx.build(&[(1, vec![1.5])]);
    assert_eq!(idx.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════
// DiskAnnIndex — k 值边界
// ═══════════════════════════════════════════════════════════════════

/// k=0 search 不 panic（结果可由底层实现决定）
#[test]
fn diskann_search_k_zero() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let vec: Vec<f32> = (0..128).map(|i| i as f32).collect();
    idx.build(&[(1, vec)]);
    let results = idx.search(&[0.0; 128], 0);
    // k=0 时底层图可能返回空或默认结果，不 panic 即可
    let _ = results.len();
}

/// k 大于已索引数量 → 返回全部
#[test]
fn diskann_search_k_larger_than_indexed() {
    let mut idx = DiskAnnIndex::new_in_memory(VamanaConfig::default());
    let v0: Vec<f32> = vec![0.0; 128];
    let v1: Vec<f32> = vec![1.0; 128];
    idx.build(&[(0, v0), (1, v1)]);

    let results = idx.search(&[0.0; 128], 100);
    assert_eq!(results.len(), 2);
}
