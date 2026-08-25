#![cfg(feature = "vector-search")]
// Tests for DiskANN module - 使用私有 SimpleRng，已注释
// use pks_db::storage::diskann::pq::{kmeans, PqCodec, PqConfig};
// use pks_db::storage::diskann::helpers::SimpleRng;
// use pks_db::storage::diskann::vamana::{VamanaConfig, VamanaGraph};
// use pks_db::storage::diskann::index::{select_index_type, DiskAnnIndex, VectorIndexType};
// use pks_db::storage::vector::{normalize, DistanceMetric};
//
// fn random_vector(dim: usize, rng: &mut SimpleRng) -> Vec<f32> {
//     let mut v: Vec<f32> = (0..dim)
//         .map(|_| (rng.next_u64() as f64 / u64::MAX as f64) as f32)
//         .collect();
//     normalize(&mut v);
//     v
// }

use pks_db::storage::diskann::index::{DiskAnnIndex, VectorIndexType, select_index_type};
use pks_db::storage::diskann::pq::{PqCodec, PqConfig, kmeans};
use pks_db::storage::diskann::vamana::{VamanaConfig, VamanaGraph};
use pks_db::storage::vector::{DistanceMetric, normalize};
use rand::Rng;

fn random_vector(dim: usize, rng: &mut rand::rngs::ThreadRng) -> Vec<f32> {
    let mut v: Vec<f32> = (0..dim).map(|_| rng.gen_range(0.0..1.0)).collect();
    normalize(&mut v);
    v
}

#[test]
fn test_pq_codec_train_and_encode() {
    let dim = 16;
    let config = PqConfig::new(dim, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    assert!(!codec.is_trained());

    let mut rng = rand::thread_rng();
    let vectors: Vec<Vec<f32>> = (0..200).map(|_| random_vector(dim, &mut rng)).collect();
    codec.train(&vectors);
    assert!(codec.is_trained());

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 4);
    for &c in &code {
        let _ = c;
    }
}

#[test]
fn test_pq_compression_ratio() {
    let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
    assert!((config.compression_ratio() - 16.0).abs() < 0.1);
}

#[test]
fn test_pq_asymmetric_distance() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    let v1 = &vectors[0];
    let code2 = codec.encode(&vectors[1]);
    let pq_dist = codec.asymmetric_distance(v1, &code2);
    assert!(pq_dist >= 0.0 && pq_dist.is_finite());
}

#[test]
fn test_pq_distance_table() {
    let dim = 8;
    let config = PqConfig::new(dim, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let vectors: Vec<Vec<f32>> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            v
        })
        .collect();
    codec.train(&vectors);

    let query = &vectors[0];
    let code = codec.encode(&vectors[1]);
    let table = codec.distance_table(query);
    assert_eq!(table.len(), 2);
    assert!(table[0].len() <= 256);

    let table_dist = PqCodec::distance_with_table(&table, &code);
    let direct_dist = codec.asymmetric_distance(query, &code);
    assert!((table_dist - direct_dist).abs() < 0.01);
}

#[test]
fn test_vamana_graph_build_and_search() {
    let dim = 16;
    let pq_config = PqConfig::new(dim, 4, DistanceMetric::Cosine);
    let pq_codec = PqCodec::new(pq_config);
    let vamana_config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::Cosine);

    let mut graph = VamanaGraph::new(vamana_config, pq_codec);
    let mut rng = rand::thread_rng();
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    graph.build(&vectors);
    assert_eq!(graph.len(), 100);

    let results = graph.search(&vectors[0].1, 5);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_index_in_memory() {
    let dim = 16;
    let config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::Cosine);
    let mut index = DiskAnnIndex::new_in_memory(config);

    let mut rng = rand::thread_rng();
    let vectors: Vec<(u64, Vec<f32>)> = (0..200)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);
    assert_eq!(index.len(), 200);

    let results = index.search(&vectors[0].1, 5);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_search_and_rerank() {
    let dim = 16;
    let config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);

    let mut rng = rand::thread_rng();
    let vectors: Vec<(u64, Vec<f32>)> = (0..200)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);

    let results = index.search_and_rerank(&vectors[0].1, 5, 3);
    assert_eq!(results.len(), 5);
    assert_eq!(results[0].0, vectors[0].0);
}

#[test]
fn test_diskann_disk_mode() {
    let dim = 16;
    let config = VamanaConfig::new(dim, 8, 2, 1.2, DistanceMetric::Cosine);
    let mut index = DiskAnnIndex::new_disk(config);

    let mut rng = rand::thread_rng();
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);
    assert_eq!(index.len(), 100);

    let mem = index.memory_usage();
    assert!(mem > 0);

    let results = index.search_and_rerank(&vectors[0].1, 3, 2);
    assert!(!results.is_empty());
}

#[test]
fn test_diskann_save_load() {
    let dim = 8;
    let config = VamanaConfig::new(dim, 4, 2, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);

    let vectors: Vec<(u64, Vec<f32>)> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; dim];
            v[i % dim] = 1.0;
            (i as u64, v)
        })
        .collect();
    index.build(&vectors);

    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("diskann.json");
    index.save(&path).unwrap();

    let loaded = DiskAnnIndex::load(&path).unwrap();
    assert_eq!(loaded.len(), 50);
}

#[test]
fn test_select_index_type() {
    assert_eq!(select_index_type(100), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(10_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(100_000), VectorIndexType::Hnsw);
    assert_eq!(select_index_type(2_000_000), VectorIndexType::DiskAnn);
}

#[test]
fn test_pq_code_size() {
    let config = PqConfig::new(128, 32, DistanceMetric::Cosine);
    assert_eq!(config.code_size(), 32);
    assert_eq!(config.sub_dim(), 4);
}

#[test]
fn test_kmeans_basic() {
    let data: Vec<&[f32]> = vec![
        &[1.0, 0.0][..],
        &[0.9, 0.1][..],
        &[0.0, 1.0][..],
        &[0.1, 0.9][..],
    ];
    let centroids = kmeans(&data, 2, 2, 5);
    assert_eq!(centroids.len(), 2);
    assert_eq!(centroids[0].len(), 2);
}

#[test]
fn test_diskann_empty_search() {
    let config = VamanaConfig::new(8, 4, 2, 1.2, DistanceMetric::L2);
    let index = DiskAnnIndex::new_in_memory(config);
    assert!(
        index
            .search(&[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], 5)
            .is_empty()
    );
}

#[test]
fn test_diskann_memory_usage() {
    let dim = 16;
    let config = VamanaConfig::new(dim, 4, 2, 1.2, DistanceMetric::L2);
    let mut rng = rand::thread_rng();
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..100)
        .map(|i| (i, random_vector(dim, &mut rng)))
        .collect();
    index.build(&vectors);

    assert!(index.memory_usage() > 0);
    assert!(index.compression_ratio() > 1.0);
}
