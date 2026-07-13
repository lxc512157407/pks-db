/// BugHunt-R2 第九轮测试：DiskANN PQ / Pipeline RLE / RegionMeta 边界异常
///
/// 目标：覆盖真实可达的公开 API 边界 bug，测试应表达修复后的期望行为：
/// - DiskANN PQ 对 dim=0 / num_subspaces=0 / 短向量不 panic，安全降级
/// - RLE 解压对畸形奇数字节压缩流返回 Err，而非越界 panic
/// - RegionMeta 对 stripe_size=0 和计数溢出不 panic，安全饱和或归一化
use pks_db::storage::diskann::{PqCodec, PqConfig};
use pks_db::storage::pipeline_core::compress::{Compressor, RleCompressor};
use pks_db::storage::region::RegionMeta;
use pks_db::storage::vector::DistanceMetric;

// ========== DiskANN PQ 边界测试 ==========

#[test]
fn bughunt_r9_pq_config_zero_dim_does_not_divide_by_zero() {
    let config = PqConfig::new(0, 8, DistanceMetric::L2);

    assert_eq!(config.dim, 0);
    assert_eq!(config.num_subspaces, 0);
    assert_eq!(config.sub_dim(), 0);
    assert_eq!(config.code_size(), 0);
    assert_eq!(config.compression_ratio(), 0.0);

    let codec = PqCodec::new(config);
    assert!(!codec.is_trained());
}

#[test]
fn bughunt_r9_pq_config_zero_subspaces_does_not_divide_by_zero() {
    let config = PqConfig::new(8, 0, DistanceMetric::L2);

    assert_eq!(config.dim, 8);
    assert_eq!(config.num_subspaces, 0);
    assert_eq!(config.sub_dim(), 0);
    assert_eq!(config.code_size(), 0);
    assert_eq!(config.compression_ratio(), 0.0);

    let codec = PqCodec::new(config);
    assert!(!codec.is_trained());
}

#[test]
fn bughunt_r9_pq_train_short_vector_safely_skips_training() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);

    // 向量长度 1 < dim 8，旧实现会在 train 中切片越界 panic。
    codec.train(&[vec![1.0]]);

    assert!(!codec.is_trained(), "短向量训练应安全跳过而非标记 trained");
}

#[test]
fn bughunt_r9_pq_train_mixed_short_vectors_safely_skips_training() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);

    codec.train(&[vec![0.0; 8], vec![1.0; 7]]);

    assert!(!codec.is_trained(), "任一训练向量维度不足时应拒绝训练");
}

#[test]
fn bughunt_r9_pq_encode_untrained_returns_empty_instead_of_panic() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let codec = PqCodec::new(config);

    let code = codec.encode(&[0.0; 8]);

    assert!(code.is_empty(), "未训练 codec encode 应安全返回空 code");
}

#[test]
fn bughunt_r9_pq_encode_short_vector_returns_empty_instead_of_panic() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let training = (0..256).map(|i| vec![i as f32; 8]).collect::<Vec<_>>();
    codec.train(&training);
    assert!(codec.is_trained());

    let code = codec.encode(&[1.0, 2.0]);

    assert!(code.is_empty(), "短向量 encode 应安全返回空 code");
}

#[test]
fn bughunt_r9_pq_distance_short_query_returns_max_instead_of_panic() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let training = (0..256).map(|i| vec![i as f32; 8]).collect::<Vec<_>>();
    codec.train(&training);
    let code = codec.encode(&[1.0; 8]);
    assert_eq!(code.len(), 2);

    let distance = codec.asymmetric_distance(&[1.0, 2.0], &code);

    assert_eq!(
        distance,
        f32::MAX,
        "短 query 应返回最大距离，避免 panic/误排前列"
    );
}

#[test]
fn bughunt_r9_pq_distance_table_short_query_returns_empty() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let training = (0..256).map(|i| vec![i as f32; 8]).collect::<Vec<_>>();
    codec.train(&training);

    let table = codec.distance_table(&[1.0, 2.0]);

    assert!(
        table.is_empty(),
        "短 query 的 distance_table 应安全返回空表"
    );
}

#[test]
fn bughunt_r9_pq_valid_roundtrip_still_works() {
    let config = PqConfig::new(8, 2, DistanceMetric::L2);
    let mut codec = PqCodec::new(config);
    let training = (0..256).map(|i| vec![i as f32; 8]).collect::<Vec<_>>();
    codec.train(&training);

    let code = codec.encode(&[42.0; 8]);
    let dist = codec.asymmetric_distance(&[42.0; 8], &code);
    let table = codec.distance_table(&[42.0; 8]);

    assert_eq!(code.len(), 2);
    assert!(dist.is_finite());
    assert_eq!(table.len(), 2);
}

// ========== Pipeline RLE 边界测试 ==========

#[test]
fn bughunt_r9_rle_decompress_odd_compressed_payload_returns_err() {
    let compressor = RleCompressor::new();

    let err = compressor.decompress(&[0x00, 3]).unwrap_err();

    assert!(err.to_string().contains("RLE") || err.to_string().contains("压缩"));
}

#[test]
fn bughunt_r9_rle_decompress_only_compressed_flag_returns_empty() {
    let compressor = RleCompressor::new();

    let out = compressor.decompress(&[0x00]).unwrap();

    assert!(out.is_empty());
}

#[test]
fn bughunt_r9_rle_valid_roundtrip_still_works() {
    let compressor = RleCompressor::new();
    let input = vec![7u8; 300];

    let compressed = compressor.compress(&input).unwrap();
    let decompressed = compressor.decompress(&compressed).unwrap();

    assert_eq!(decompressed, input);
}

// ========== RegionMeta 边界测试 ==========

#[test]
fn bughunt_r9_region_zero_stripe_size_is_normalized() {
    let region = RegionMeta::with_capacity(1, 10, 0);

    assert!(region.stripe_size > 0, "stripe_size=0 应被归一化为安全值");
    assert_eq!(region.stripe_for_record(0), 0);
    assert_eq!(region.stripe_for_record(region.stripe_size), 1);
}

#[test]
fn bughunt_r9_region_record_write_saturates_count_and_bytes() {
    let mut region = RegionMeta::with_capacity(1, u32::MAX, 64);
    region.record_count = u32::MAX;
    region.total_bytes = u64::MAX;

    let should_seal = region.record_write(u64::MAX);

    assert_eq!(region.record_count, u32::MAX);
    assert_eq!(region.total_bytes, u64::MAX);
    assert!(region.avg_value_size > 0);
    assert!(should_seal);
}

#[test]
fn bughunt_r9_region_record_dead_saturates() {
    let mut region = RegionMeta::new(1);
    region.dead_count = u32::MAX;

    region.record_dead();

    assert_eq!(region.dead_count, u32::MAX);
}

#[test]
fn bughunt_r9_region_valid_operations_still_work() {
    let mut region = RegionMeta::with_capacity(1, 2, 64);

    assert!(!region.record_write(10));
    assert!(region.record_write(20));
    region.record_dead();

    assert_eq!(region.record_count, 2);
    assert_eq!(region.total_bytes, 30);
    assert_eq!(region.avg_value_size, 15);
    assert_eq!(region.dead_count, 1);
    assert_eq!(region.stripe_for_record(63), 0);
    assert_eq!(region.stripe_for_record(64), 1);
}
