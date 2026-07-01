//! HNSW 持久化集成测试（从 src/storage/hnsw_persist.rs 迁出，铁律 16）
//!
//! 覆盖：
//! - save_vectors / load_vectors 往返一致性
//! - rebuild_hnsw_from_vectors 重建后检索自身为最近邻
//! - 50 条向量的 save → load → rebuild → search 端到端路径

use pks_db::storage::hnsw_persist::{
    load_hnsw, load_vectors, rebuild_hnsw_from_vectors, save_hnsw, save_vectors,
};
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};
use tempfile::TempDir;

/// save/load 向量往返：维度、度量、数量与首条向量均应一致
#[test]
fn hnsw_persist_save_load_vectors_roundtrip() {
    let dir = TempDir::new().expect("创建临时目录失败");
    let path = dir.path().join("vectors.vec");

    let vectors = vec![
        (1u64, vec![1.0, 0.0, 0.0, 0.0f32]),
        (2u64, vec![0.0, 1.0, 0.0, 0.0f32]),
        (3u64, vec![0.0, 0.0, 1.0, 0.0f32]),
        (4u64, vec![0.0, 0.0, 0.0, 1.0f32]),
        (5u64, vec![1.0, 1.0, 0.0, 0.0f32]),
    ];

    save_vectors(&vectors, 4, DistanceMetric::Cosine, &path).expect("写入向量失败");

    let (loaded, dim, metric) = load_vectors(&path).expect("读取向量失败");
    assert_eq!(dim, 4);
    assert_eq!(metric, DistanceMetric::Cosine);
    assert_eq!(loaded.len(), 5);
    assert_eq!(loaded[0].0, 1);
    assert_eq!(loaded[0].1, vec![1.0, 0.0, 0.0, 0.0]);
}

/// rebuild 后搜索自身应作为最近邻返回
#[test]
fn hnsw_persist_rebuild_returns_self_as_nearest() {
    let vectors = vec![
        (1u64, vec![1.0, 0.0, 0.0, 0.0f32]),
        (2u64, vec![0.0, 1.0, 0.0, 0.0f32]),
        (3u64, vec![0.0, 0.0, 1.0, 0.0f32]),
        (4u64, vec![0.0, 0.0, 0.0, 1.0f32]),
        (5u64, vec![1.0, 1.0, 0.0, 0.0f32]),
    ];

    let index = rebuild_hnsw_from_vectors(&vectors, 4, DistanceMetric::Cosine);
    assert_eq!(index.len(), 5);

    let results = index.search(&[1.0, 0.0, 0.0, 0.0], 3);
    assert!(!results.is_empty());
    assert_eq!(results[0].0, 1); // 最近邻是自身
}

/// 50 条向量的端到端 save → load → rebuild → search 路径
#[test]
fn hnsw_persist_save_load_rebuild_roundtrip_50_vectors() {
    let dir = TempDir::new().expect("创建临时目录失败");
    let path = dir.path().join("roundtrip.vec");

    let vectors: Vec<(u64, Vec<f32>)> = (0..50)
        .map(|i| {
            let mut v = vec![0.0f32; 4];
            v[i as usize % 4] = 1.0;
            (i, v)
        })
        .collect();

    save_vectors(&vectors, 4, DistanceMetric::Cosine, &path).expect("写入向量失败");
    let (loaded, dim, metric) = load_vectors(&path).expect("读取向量失败");
    let index = rebuild_hnsw_from_vectors(&loaded, dim, metric);

    assert_eq!(index.len(), 50);

    // 搜索应该找到距离最近的向量（[1,0,0,0] 最近的距离应接近0）
    let results = index.search(&[1.0, 0.0, 0.0, 0.0], 5);
    assert!(!results.is_empty());
    assert!(
        results[0].1 < 0.1,
        "closest dist should be near 0, got {}",
        results[0].1
    );
}

/// save_hnsw/load_hnsw 应保留完整 HnswConfig，而不是只恢复 dim/metric。
#[test]
fn hnsw_persist_save_load_hnsw_preserves_full_config() {
    let dir = TempDir::new().expect("创建临时目录失败");
    let path = dir.path().join("full_config.hnsw");
    let config = HnswConfig {
        m: 7,
        m0: 11,
        ef_construction: 31,
        ef_search: 17,
        level_mult: 0.42,
        metric: DistanceMetric::L2,
        dim: 3,
        pq_m: 2,
        search_patience: 9,
    };
    let mut index = HnswIndex::new(config.clone());
    index.insert(10, vec![1.0, 0.0, 0.0]);
    index.insert(20, vec![0.0, 1.0, 0.0]);

    save_hnsw(&index, &path).expect("保存 HNSW 失败");
    let loaded = load_hnsw(&path).expect("加载 HNSW 失败");
    let loaded_config = loaded.config();

    assert_eq!(loaded_config.m, config.m);
    assert_eq!(loaded_config.m0, config.m0);
    assert_eq!(loaded_config.ef_construction, config.ef_construction);
    assert_eq!(loaded_config.ef_search, config.ef_search);
    assert_eq!(loaded_config.level_mult, config.level_mult);
    assert_eq!(loaded_config.metric, config.metric);
    assert_eq!(loaded_config.dim, config.dim);
    assert_eq!(loaded_config.pq_m, config.pq_m);
    assert_eq!(loaded_config.search_patience, config.search_patience);
    assert_eq!(loaded.len(), 2);
}
