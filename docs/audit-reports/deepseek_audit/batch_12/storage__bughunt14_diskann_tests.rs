//! ROUND-BugHunt-14：DiskANN + VamanaGraph + PQ Codec 边界/异常 bug 猎杀

use crate::storage::diskann::{
    DiskAnnIndex, PqCodec, PqConfig, VamanaConfig, VamanaGraph, VectorIndexType, select_index_type,
};
use crate::storage::vector::DistanceMetric;

fn make_config(dim: usize) -> VamanaConfig {
    VamanaConfig::new(dim, 16, 2, 1.2, DistanceMetric::L2)
}

fn make_vectors(n: usize, dim: usize) -> Vec<(u64, Vec<f32>)> {
    (0..n)
        .map(|i| (i as u64, (0..dim).map(|d| (i * dim + d) as f32).collect()))
        .collect()
}

// ──────────────────────────────────────────────
// 1. DiskAnnIndex 构建与搜索
// ──────────────────────────────────────────────

#[test]
fn diskann_build_search_basic() {
    let mut idx = DiskAnnIndex::new_in_memory(make_config(16));
    let vectors = make_vectors(100, 16);
    idx.build(&vectors);
    assert!(!idx.is_empty());
    assert_eq!(idx.len(), 100);

    let query: Vec<f32> = (0..16).map(|i| (i * 10) as f32).collect();
    let results = idx.search(&query, 5);
    assert_eq!(results.len(), 5);
}

#[test]
fn diskann_build_empty_vectors() {
    let mut idx = DiskAnnIndex::new_in_memory(make_config(16));
    idx.build(&[]);
    assert!(idx.is_empty());
    let results = idx.search(&[1.0; 16], 5);
    assert!(results.is_empty());
}

#[test]
fn diskann_search_k_zero() {
    let mut idx = DiskAnnIndex::new_in_memory(make_config(16));
    idx.build(&make_vectors(50, 16));
    let results = idx.search(&[1.0; 16], 0);
    assert!(results.is_empty());
}

#[test]
fn diskann_rerank_with_oversample() {
    let mut idx = DiskAnnIndex::new_in_memory(make_config(8));
    idx.build(&make_vectors(100, 8));
    let results = idx.search_and_rerank(&[5.0; 8], 5, 4);
    assert_eq!(results.len(), 5);
}

#[test]
fn diskann_rerank_disk_mode_no_vectors() {
    let mut idx = DiskAnnIndex::new_disk(make_config(8));
    idx.build(&make_vectors(50, 8));
    let results = idx.search_and_rerank(&[5.0; 8], 5, 2);
    // 磁盘模式下使用 PQ 近似结果截断
    assert!(!results.is_empty());
}

#[test]
fn diskann_memory_usage() {
    let mut idx = DiskAnnIndex::new_in_memory(make_config(8));
    idx.build(&make_vectors(20, 8));
    let usage = idx.memory_usage();
    assert!(usage > 0);
}

// ──────────────────────────────────────────────
// 2. VamanaGraph 边界
// ──────────────────────────────────────────────

#[test]
fn vamana_build_single_vector() {
    // BugHunt-14 BUG-1: n=1 时 max_degree.min(n-1)=0，邻居为空，应不 panic
    let config = make_config(8);
    let pq = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    let mut graph = VamanaGraph::new(config, pq);
    let vectors = vec![(42u64, vec![1.0f32; 8])];
    graph.build(&vectors);
    assert_eq!(graph.len(), 1);
    let results = graph.search(&[1.0; 8], 5);
    assert!(!results.is_empty());
}

#[test]
fn vamana_build_empty_vectors() {
    let config = make_config(8);
    let pq = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    let mut graph = VamanaGraph::new(config, pq);
    graph.build(&[]);
    assert!(graph.is_empty());
}

#[test]
fn vamana_search_empty_graph() {
    let config = make_config(8);
    let pq = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    let graph = VamanaGraph::new(config, pq);
    assert!(graph.search(&[1.0; 8], 5).is_empty());
}

#[test]
fn vamana_memory_usage() {
    let config = make_config(8);
    let pq = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    let mut graph = VamanaGraph::new(config, pq);
    graph.build(&make_vectors(30, 8));
    assert!(graph.memory_usage() > 0);
}

// ──────────────────────────────────────────────
// 3. PqCodec 边界
// ──────────────────────────────────────────────

#[test]
fn pq_encode_untrained_returns_empty() {
    let codec = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    assert!(codec.encode(&[1.0; 8]).is_empty());
}

#[test]
fn pq_train_encode_roundtrip() {
    let mut codec = PqCodec::new(PqConfig::new(16, 4, DistanceMetric::L2));
    let vectors: Vec<Vec<f32>> = make_vectors(100, 16).into_iter().map(|(_, v)| v).collect();
    codec.train(&vectors);
    assert!(codec.is_trained());

    let code = codec.encode(&[5.0; 16]);
    assert_eq!(code.len(), 4); // num_subspaces = 4

    let dist = codec.asymmetric_distance(&[5.0; 16], &code);
    assert!(dist >= 0.0 && dist.is_finite());
}

#[test]
fn pq_encode_insufficient_dim_returns_empty() {
    let mut codec = PqCodec::new(PqConfig::new(16, 4, DistanceMetric::L2));
    let vectors: Vec<Vec<f32>> = make_vectors(100, 16).into_iter().map(|(_, v)| v).collect();
    codec.train(&vectors);
    // 向量维度不足
    assert!(codec.encode(&[1.0; 8]).is_empty());
}

#[test]
fn pq_distance_table_untrained_returns_empty() {
    let codec = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    assert!(codec.distance_table(&[1.0; 8]).is_empty());
}

#[test]
fn pq_asymmetric_distance_untrained_returns_max() {
    let codec = PqCodec::new(PqConfig::new(8, 2, DistanceMetric::L2));
    let d = codec.asymmetric_distance(&[1.0; 8], &[0, 0]);
    assert_eq!(d, f32::MAX);
}

// ──────────────────────────────────────────────
// 4. select_index_type 边界
// ──────────────────────────────────────────────

#[test]
fn select_index_bruteforce_small() {
    assert_eq!(select_index_type(0), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(9999), VectorIndexType::BruteForce);
}

#[test]
fn select_index_hnsw_medium() {
    assert_eq!(select_index_type(10000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(999999), VectorIndexType::Hnsw);
}

#[test]
fn select_index_diskann_large() {
    assert_eq!(select_index_type(1000000), VectorIndexType::DiskAnn);
    assert_eq!(select_index_type(10000000), VectorIndexType::DiskAnn);
}

// ──────────────────────────────────────────────
// 5. 压缩比验证
// ──────────────────────────────────────────────

#[test]
fn pq_compression_ratio() {
    let config = PqConfig::new(128, 32, DistanceMetric::L2);
    // ratio = (128 * 4) / 32 = 16.0
    assert!((config.compression_ratio() - 16.0).abs() < 0.01);

    let config2 = PqConfig::new(64, 0, DistanceMetric::L2);
    assert_eq!(config2.compression_ratio(), 0.0);
}

#[test]
fn diskann_compression_ratio() {
    let mut idx =
        DiskAnnIndex::new_in_memory(VamanaConfig::new(16, 16, 2, 1.2, DistanceMetric::L2));
    idx.build(&make_vectors(20, 16));
    assert!(idx.compression_ratio() > 0.0);
}
