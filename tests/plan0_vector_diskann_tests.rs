//! Plan 0 S0.12 — DiskANN 模块功能点补测试
//!
//! 覆盖功能点 #95-126（save/load、memory_usage、compression_ratio、
//! PqConfig/PqCodec 方法、select_index_type 自适应索引选择）
//! 基准来源：baseline/original/src/storage/diskann.rs
use pks_db::storage::diskann::{
    select_index_type, DiskAnnIndex, PqCodec, PqConfig, VamanaConfig, VectorIndexType,
};
use pks_db::storage::vector::DistanceMetric;

// ═══════════════════════════════════════════════════════════
//  PqConfig 功能点 (#95-98)
// ═══════════════════════════════════════════════════════════

/// PqConfig::sub_dim() 返回每个子空间的维度
#[test]
fn pq_config_sub_dim_returns_correct_value() {
    let config = PqConfig::new(128, 16, DistanceMetric::L2);
    assert_eq!(config.sub_dim(), 8, "128/16 = 8");
}

/// PqConfig::code_size() 返回编码后的字节数
#[test]
fn pq_config_code_size_equals_num_subspaces() {
    let config = PqConfig::new(64, 8, DistanceMetric::Cosine);
    assert_eq!(config.code_size(), 8, "code_size = num_subspaces");
}

/// PqConfig::compression_ratio() 返回压缩比
#[test]
fn pq_config_compression_ratio_calculation() {
    let config = PqConfig::new(128, 16, DistanceMetric::L2);
    let expected = (128 * 4) as f64 / 16.0;
    assert!(
        (config.compression_ratio() - expected).abs() < f64::EPSILON,
        "compression_ratio 应为 (dim*4)/num_subspaces"
    );
}

/// PqConfig num_subspaces 被 dim 截断
#[test]
fn pq_config_num_subspaces_clamped_to_dim() {
    let config = PqConfig::new(8, 32, DistanceMetric::L2);
    assert_eq!(config.num_subspaces, 8, "num_subspaces 不能超过 dim");
}

// ═══════════════════════════════════════════════════════════
//  PqCodec 功能点 (#99-104)
// ═══════════════════════════════════════════════════════════

/// PqCodec::new() 创建未训练的 codec
#[test]
fn pq_codec_new_is_untrained() {
    let config = PqConfig::new(64, 8, DistanceMetric::L2);
    let codec = PqCodec::new(config);
    assert!(!codec.is_trained(), "新创建的 codec 应未训练");
}

/// PqCodec::encode_batch() 批量编码返回与输入等长的结果
#[test]
fn pq_codec_encode_batch_returns_correct_count() {
    let config = PqConfig::new(16, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    // 训练 codec（encode 要求 trained 状态，否则 panic）
    let train_vecs: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&train_vecs);

    let vectors = vec![vec![1.0f32; 16], vec![2.0f32; 16], vec![3.0f32; 16]];
    let codes = codec.encode_batch(&vectors);
    assert_eq!(codes.len(), 3, "批量编码结果数 = 输入向量数");
    for code in &codes {
        assert_eq!(code.len(), 4, "每个编码长度 = num_subspaces");
    }
}

/// PqCodec::distance_table() 返回查找表
#[test]
fn pq_codec_distance_table_dimensions() {
    let config = PqConfig::new(16, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    // 训练 codec（distance_table 要求 trained 状态，否则 panic）
    // 注：kmeans 内部 k=k.min(n)，训练数据需 >= 256 才能达到 centroids_per_subspace=256
    let train_vecs: Vec<Vec<f32>> = (0..300).map(|i| vec![i as f32; 16]).collect();
    codec.train(&train_vecs);

    let query = vec![1.0f32; 16];
    let table = codec.distance_table(&query);
    assert_eq!(table.len(), 4, "查找表行数 = num_subspaces");
    for row in &table {
        assert_eq!(row.len(), 256, "每行 = centroids_per_subspace");
    }
}

/// PqCodec::distance_with_table() 用查找表计算距离
#[test]
fn pq_codec_distance_with_table_returns_finite() {
    let config = PqConfig::new(16, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    // 训练 codec（distance_table 要求 trained 状态，否则 panic）
    let train_vecs: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&train_vecs);

    let query = vec![0.5f32; 16];
    let table = codec.distance_table(&query);
    let code = codec.encode(&query);
    let dist = PqCodec::distance_with_table(&table, &code);
    assert!(
        dist.is_finite(),
        "distance_with_table 应返回有限值，实际: {}",
        dist
    );
}

// ═══════════════════════════════════════════════════════════
//  DiskAnnIndex 功能点 (#113-126)
// ═══════════════════════════════════════════════════════════

/// DiskAnnIndex::new_in_memory() 创建空索引
#[test]
fn diskann_new_in_memory_is_empty() {
    let config = VamanaConfig::new(64, 32, 4, 1.2, DistanceMetric::L2);
    let index = DiskAnnIndex::new_in_memory(config);
    assert_eq!(index.len(), 0, "新索引应为空");
    assert!(index.is_empty());
}

/// DiskAnnIndex::memory_usage() build 后返回正数（含 codebook + 图结构占用）
#[test]
fn diskann_memory_usage_positive_after_creation() {
    let config = VamanaConfig::new(64, 32, 4, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    // 空索引 memory_usage 为 0（VamanaGraph 仅统计 nodes 占用）
    assert_eq!(index.memory_usage(), 0, "空索引无节点，memory_usage 应为 0");

    // build 后才有 codebook + 图结构占用
    let vectors: Vec<(u64, Vec<f32>)> = (0..20).map(|i| (i, vec![i as f32; 64])).collect();
    index.build(&vectors);
    assert!(
        index.memory_usage() > 0,
        "build 后 memory_usage 应为正值（图结构 + 向量占用）"
    );
}

/// DiskAnnIndex::compression_ratio() 返回压缩比
#[test]
fn diskann_compression_ratio_positive() {
    let config = VamanaConfig::new(64, 32, 4, 1.2, DistanceMetric::L2);
    let index = DiskAnnIndex::new_in_memory(config);
    assert!(index.compression_ratio() > 0.0, "压缩比应为正数");
}

/// DiskAnnIndex::save() + load() 往返一致性（#123-124 P0 风险）
///
/// build → save → 新实例 load → search，top-k id 序列与距离必须与原索引逐项一致。
/// 验证持久化契约：重启后查询结果必须可复现，任何漂移都意味着序列化丢失了
/// 图结构或 PQ 码本。
#[test]
fn diskann_save_load_roundtrip_preserves_data() {
    let dir = tempfile::tempdir().expect("创建临时目录失败");
    let path = dir.path().join("diskann_test.json");

    let config = VamanaConfig::new(16, 16, 4, 1.2, DistanceMetric::L2);
    let mut index = DiskAnnIndex::new_in_memory(config);
    let vectors: Vec<(u64, Vec<f32>)> = (0..20).map(|i| (i, vec![i as f32 * 0.1; 16])).collect();
    index.build(&vectors);

    // 记录原索引的 search 结果作为基线
    let query = vec![1.5f32; 16];
    let k = 5;
    let baseline: Vec<(u64, f32)> = index.search(&query, k);

    // Save
    index.save(&path).expect("save 应成功");

    // Load 到新实例
    let loaded = DiskAnnIndex::load(&path).expect("load 应成功");
    assert_eq!(loaded.len(), 20, "加载后向量数应一致");

    // Assert — search 结果（top-k）必须与原索引一致
    let after: Vec<(u64, f32)> = loaded.search(&query, k);
    assert_eq!(
        baseline.len(),
        after.len(),
        "save/load 前后 top-k 数量应一致"
    );
    let ids_before: Vec<u64> = baseline.iter().map(|(id, _)| *id).collect();
    let ids_after: Vec<u64> = after.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        ids_before, ids_after,
        "save/load 后 top-k id 序列应逐项一致"
    );
    for ((_, d_before), (_, d_after)) in baseline.iter().zip(after.iter()) {
        assert!(
            (d_before - d_after).abs() < 1e-5,
            "save/load 后距离应稳定，差值过大: {} vs {}",
            d_before,
            d_after
        );
    }
}

/// DiskAnnIndex::new_disk() 创建磁盘模式索引
#[test]
fn diskann_new_disk_mode_keeps_no_vectors() {
    let config = VamanaConfig::new(64, 32, 4, 1.2, DistanceMetric::L2);
    let index = DiskAnnIndex::new_disk(config);
    assert!(index.is_empty(), "磁盘模式索引初始也为空");
}

// ═══════════════════════════════════════════════════════════
//  select_index_type 自适应索引选择 (#126)
// ═══════════════════════════════════════════════════════════

/// 少量数据选择暴力搜索
#[test]
fn select_index_type_bruteforce_for_small_dataset() {
    assert_eq!(
        select_index_type(100),
        VectorIndexType::BruteForce,
        "< 10000 应选 BruteForce"
    );
}

/// 中等数据选择 HNSW
#[test]
fn select_index_type_hnsw_for_medium_dataset() {
    assert_eq!(
        select_index_type(50_000),
        VectorIndexType::Hnsw,
        "10000 ~ 1000000 应选 Hnsw"
    );
}

/// 大规模数据选择 DiskANN
#[test]
fn select_index_type_diskann_for_large_dataset() {
    assert_eq!(
        select_index_type(2_000_000),
        VectorIndexType::DiskAnn,
        ">= 1000000 应选 DiskAnn"
    );
}

/// 边界值：9999 选 BruteForce，10000 选 Hnsw
#[test]
fn select_index_type_boundary_at_10k() {
    assert_eq!(select_index_type(9_999), VectorIndexType::BruteForce);
    assert_eq!(select_index_type(10_000), VectorIndexType::Hnsw);
}
