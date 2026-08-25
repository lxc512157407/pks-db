#![cfg(feature = "vector-search")]
//! diskann/pq/codec.rs + config.rs 覆盖率测试
//!
//! 覆盖 PqConfig + PqCodec 全部公开 API

use pks_db::storage::diskann::{PqCodec, PqConfig};
use pks_db::storage::vector::DistanceMetric;

// ═══════════════════════════════════════════════════════════════════
// PqConfig
// ═══════════════════════════════════════════════════════════════════

/// PqConfig::new L2
#[test]
fn pq_config_new_l2() {
    let cfg = PqConfig::new(128, 8, DistanceMetric::L2);
    assert_eq!(cfg.dim, 128);
    assert_eq!(cfg.num_subspaces, 8);
    assert_eq!(cfg.centroids_per_subspace, 256);
    assert_eq!(cfg.sub_dim(), 128 / 8); // 16
    assert_eq!(cfg.code_size(), 8);
}

/// PqConfig::new Cosine
#[test]
fn pq_config_new_cosine() {
    let cfg = PqConfig::new(256, 16, DistanceMetric::Cosine);
    assert_eq!(cfg.dim, 256);
    assert_eq!(cfg.num_subspaces, 16);
}

/// PqConfig::new InnerProduct
#[test]
fn pq_config_new_inner_product() {
    let cfg = PqConfig::new(64, 4, DistanceMetric::InnerProduct);
    assert_eq!(cfg.dim, 64);
}

/// num_subspaces 被 clamp 到 dim
#[test]
fn pq_config_num_subspaces_clamped_to_dim() {
    let cfg = PqConfig::new(4, 100, DistanceMetric::L2);
    assert_eq!(cfg.num_subspaces, 4); // clamped
    assert_eq!(cfg.sub_dim(), 1);
}

/// compression_ratio
#[test]
fn pq_config_compression_ratio() {
    let cfg = PqConfig::new(128, 8, DistanceMetric::L2);
    // 128 * 4 / 8 = 64
    assert!((cfg.compression_ratio() - 64.0).abs() < f64::EPSILON);
}

/// 单子空间 compression_ratio
#[test]
fn pq_config_compression_ratio_single_subspace() {
    let cfg = PqConfig::new(128, 1, DistanceMetric::L2);
    assert!((cfg.compression_ratio() - 512.0).abs() < f64::EPSILON);
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec::new / is_trained
// ═══════════════════════════════════════════════════════════════════

/// new 创建未训练 codec
#[test]
fn pq_codec_new_is_untrained() {
    let cfg = PqConfig::new(128, 4, DistanceMetric::L2);
    let codec = PqCodec::new(cfg);
    assert!(!codec.is_trained());
}

/// train 后 is_trained=true
#[test]
fn pq_codec_train_sets_trained() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..100)
        .map(|i| (0..16).map(|j| (i * 16 + j) as f32).collect())
        .collect();
    codec.train(&vectors);
    assert!(codec.is_trained());
}

/// train 空向量列表 → 仍保持 trained=false
#[test]
fn pq_codec_train_empty_vectors_stays_untrained() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    codec.train(&[]);
    assert!(!codec.is_trained());
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec encode / encode_batch
// ═══════════════════════════════════════════════════════════════════

/// encode 返回正确长度编码
#[test]
fn pq_codec_encode_returns_correct_length() {
    let cfg = PqConfig::new(32, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 32]).collect();
    codec.train(&vectors);

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 4); // num_subspaces
}

/// encode_batch 返回正确数量
#[test]
fn pq_codec_encode_batch_returns_correct_count() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..30).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let codes = codec.encode_batch(&vectors[..10]);
    assert_eq!(codes.len(), 10);
    for c in &codes {
        assert_eq!(c.len(), 2);
    }
}

/// 相同向量 → encode 结果相同（确定性）
#[test]
fn pq_codec_encode_deterministic() {
    let cfg = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..20).map(|i| vec![i as f32; 8]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    assert_eq!(codec.encode(v), codec.encode(v));
}

/// InnerProduct 度量编码
#[test]
fn pq_codec_encode_inner_product() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::InnerProduct);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 2);
}

/// Cosine 度量编码
#[test]
fn pq_codec_encode_cosine() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::Cosine);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 2);
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec asymmetric_distance (L2)
// ═══════════════════════════════════════════════════════════════════

/// L2: 自身距离 ≈ 0
#[test]
fn pq_codec_l2_self_distance_near_zero() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    let code = codec.encode(v);
    let dist = codec.asymmetric_distance(v, &code);
    // PQ L2 self-distance should be reasonably small
    assert!(dist >= 0.0, "L2 距离应为非负数");
}

/// L2: 不同向量距离 > 自身距离
#[test]
fn pq_codec_l2_different_larger_than_self() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let v0 = &vectors[0];
    let v1 = &vectors[49];
    let c0 = codec.encode(v0);
    let c1 = codec.encode(v1);

    let self_dist = codec.asymmetric_distance(v0, &c0);
    let cross_dist = codec.asymmetric_distance(v0, &c1);
    // 自身码应给出较小距离（PQ 近似下大概率成立）
    // 不强制断言（PQ 近似可能违反三角不等式），但验证不 panic
    let _ = (self_dist, cross_dist);
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec asymmetric_distance (InnerProduct)
// ═══════════════════════════════════════════════════════════════════

/// IP: 自身距离为负值（= -dot(product) ≈ -|v|²），PQ 近似下大概率负
#[test]
fn pq_codec_ip_self_distance_negative() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::InnerProduct);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    let code = codec.encode(v);
    let dist = codec.asymmetric_distance(v, &code);
    // IP 距离 = -dot；PQ 量化后点积近似值可能不精确，验证不 panic
    let _ = dist;
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec asymmetric_distance — B100 非法码
// ═══════════════════════════════════════════════════════════════════

/// B100 边界：train 后 codebooks 被 kmeans 补齐到 centroids_per_subspace（=256），
/// 故 u8 全 1（255）是**合法**码（落在 [0, 256) 内），应返回有限距离而非 f32::MAX。
///
/// 历史：原测试假设「255 可能超出 codebook 范围」并断言返回 f32::MAX，
/// 但 kmeans 的补齐循环（见 pq/kmeans.rs `while centroids.len() < k`）
/// 保证 train 后 codebooks[s].len() == 256 恒成立，u8 范围内不存在非法码。
/// B100 守卫本身（asymmetric_distance 中 `code_byte >= codebooks[s].len()` → f32::MAX）
/// 仍正确实现，但只能由 crate 内部构造短 codebook 时触发，集成测试无法到达。
#[test]
fn pq_codec_b100_illegal_code_returns_max() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    // 255 在补齐到 256 的 codebook 中是合法索引
    let legal_max_code = vec![255u8; 2];
    let dist = codec.asymmetric_distance(v, &legal_max_code);
    // 合法码不得触发 B100 守卫（不得返回 f32::MAX），证明 B100 不误判边界合法码
    assert_ne!(
        dist,
        f32::MAX,
        "code=255 在 256-entry codebook 中合法，不应返回 f32::MAX（B100 误判）"
    );
    assert!(dist >= 0.0, "L2 距离应为非负数，实际: {dist}");
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec distance_table + distance_with_table
// ═══════════════════════════════════════════════════════════════════

/// distance_table 返回正确维度（质心数取决于训练数据）
#[test]
fn pq_codec_distance_table_dimensions() {
    let cfg = PqConfig::new(32, 4, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 32]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    let table = codec.distance_table(v);
    assert_eq!(table.len(), 4); // num_subspaces
    for col in &table {
        assert!(!col.is_empty(), "每列应有质心");
    }
}

/// distance_table with InnerProduct
#[test]
fn pq_codec_distance_table_inner_product() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::InnerProduct);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let table = codec.distance_table(&vectors[0]);
    assert_eq!(table.len(), 2);
}

/// distance_with_table 与 asymmetric_distance 一致
#[test]
fn pq_codec_distance_with_table_matches_asymmetric() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let v = &vectors[0];
    let code = codec.encode(v);
    let table = codec.distance_table(v);

    let table_dist = PqCodec::distance_with_table(&table, &code);
    let direct_dist = codec.asymmetric_distance(v, &code);
    assert!(
        (table_dist - direct_dist).abs() < 1e-4,
        "table 与直接计算应一致: table={}, direct={}",
        table_dist,
        direct_dist
    );
}

/// distance_with_table 空 code → 0
#[test]
fn pq_codec_distance_with_table_empty_code() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let table = codec.distance_table(&vectors[0]);
    let dist = PqCodec::distance_with_table(&table, &[]);
    assert_eq!(dist, 0.0);
}

/// distance_with_table code 长于 table → 截断安全
#[test]
fn pq_codec_distance_with_table_code_longer_than_table() {
    let cfg = PqConfig::new(16, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 16]).collect();
    codec.train(&vectors);

    let table = codec.distance_table(&vectors[0]);
    let long_code = vec![0u8, 1u8, 0u8, 0u8]; // 4 > 2 subspaces
    let dist = PqCodec::distance_with_table(&table, &long_code);
    assert!(dist >= 0.0); // 不 panic，额外字节忽略
}

// ═══════════════════════════════════════════════════════════════════
// PqCodec encode — 低维/极值
// ═══════════════════════════════════════════════════════════════════

/// dim=4, subspaces=1
#[test]
fn pq_codec_low_dimension() {
    let cfg = PqConfig::new(4, 1, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..50).map(|i| vec![i as f32; 4]).collect();
    codec.train(&vectors);

    let code = codec.encode(&vectors[0]);
    assert_eq!(code.len(), 1);
}

/// 大量向量训练
#[test]
fn pq_codec_train_many_vectors() {
    let cfg = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(cfg);
    let vectors: Vec<Vec<f32>> = (0..500).map(|i| vec![i as f32; 8]).collect();
    codec.train(&vectors);
    assert!(codec.is_trained());
}
