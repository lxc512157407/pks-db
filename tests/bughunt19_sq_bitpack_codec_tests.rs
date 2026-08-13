//! ROUND-BugHunt-19：SQ 标量量化 + id_compression/bitpack + binary_codec 边界/异常 bug 猎杀
//!
//! 覆盖模块：
//! - vector::SqCodec / SqConfig（标量量化）
//! - vector::id_compression::CompressedIdList / CompressedNeighborList / CompressedInvertedList
//! - vector::id_compression::bitpack（bitpack/bitunpack）
//! - binary_codec（encode_i64_ordered / compare_encoded / decode_batch_* / pks_codec）

use pks_db::storage::binary_codec::{
    compare_encoded, decode_batch_f64, decode_batch_i64, deserialize, deserialize_from_cursor,
    encode_i64_ordered, serialize,
};
use pks_db::storage::vector::id_compression::bitpack::{bitpack, bitunpack};
use pks_db::storage::vector::id_compression::{
    CompressedIdList, CompressedInvertedList, CompressedNeighborList,
};
use pks_db::storage::vector::{DistanceMetric, SqCodec, SqConfig};

// ═══════════════════════════════════════════════════════════════
// 1. SQ 标量量化边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn sq_encode_decode_roundtrip() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0, 2.0, 3.0], vec![-1.0, 0.5, 1.5, 2.5]]);

    // 使用训练范围内的值
    let original = vec![-0.5, 0.8, 1.8, 2.8];
    let code = codec.encode(&original).unwrap();
    assert_eq!(code.len(), 4);
    let decoded = codec.decode(&code).unwrap();
    assert_eq!(decoded.len(), 4);

    // 量化误差应小于维度范围 / 256 ≈ 0.004~0.02
    for (orig, dec) in original.iter().zip(decoded.iter()) {
        assert!(
            (orig - dec).abs() < 0.05,
            "error={} too large",
            (orig - dec).abs()
        );
    }
}

#[test]
fn sq_untrained_encode_returns_err() {
    let config = SqConfig::new(4, DistanceMetric::Cosine);
    let codec = SqCodec::new(config);
    assert!(!codec.is_trained());
    assert!(codec.encode(&[1.0, 2.0, 3.0, 4.0]).is_err());
}

#[test]
fn sq_untrained_decode_returns_err() {
    let config = SqConfig::new(4, DistanceMetric::Cosine);
    let codec = SqCodec::new(config);
    assert!(codec.decode(&[0, 128, 255, 64]).is_err());
}

#[test]
fn sq_train_empty_vectors() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[]);
    // 空训练后 codec 不应标记为 trained
    assert!(!codec.is_trained());
}

#[test]
fn sq_train_const_dimension() {
    // 某维度所有值相同 → range=0 → scale=0.0
    let config = SqConfig::new(3, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[
        vec![5.0, 10.0, 20.0],
        vec![5.0, 11.0, 20.0],
        vec![5.0, 12.0, 20.0],
    ]);
    assert!(codec.is_trained());

    let code = codec.encode(&[5.0, 10.0, 20.0]).unwrap();
    let decoded = codec.decode(&code).unwrap();
    // 常量维度应精确恢复
    assert!((decoded[0] - 5.0).abs() < 0.1);
    assert!((decoded[2] - 20.0).abs() < 0.1);
}

#[test]
fn sq_dim_zero() {
    // dim=0 不应 panic
    let config = SqConfig::new(0, DistanceMetric::Cosine);
    let mut codec = SqCodec::new(config);
    // 空向量训练
    codec.train(&[vec![]]);
    assert!(codec.is_trained());
    let code = codec.encode(&[]).unwrap();
    assert!(code.is_empty());
    let decoded = codec.decode(&[]).unwrap();
    assert!(decoded.is_empty());
}

#[test]
fn sq_train_with_nan_values() {
    // NaN 不应 panic，codec 可正常训练（NaN 被忽略）
    let config = SqConfig::new(2, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, f32::NAN], vec![1.0, 2.0]]);
    assert!(codec.is_trained());

    // 编码正常值不 panic
    let code = codec.encode(&[0.5, 1.0]).unwrap();
    assert_eq!(code.len(), 2);
}

#[test]
fn sq_train_with_inf_values() {
    // Inf 训练不应 panic，但含 Inf 维度 range=Inf → scale=0.0
    let config = SqConfig::new(2, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0], vec![f32::INFINITY, 2.0]]);
    assert!(codec.is_trained());
    // 编码不应 panic
    let code = codec.encode(&[5.0, 1.5]).unwrap();
    assert_eq!(code.len(), 2);
}

#[test]
fn sq_encode_shorter_vector() {
    // 向量短于 dim 时用 0.0 填充
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0, 2.0, 3.0], vec![1.0, 2.0, 3.0, 4.0]]);

    let code = codec.encode(&[0.5, 1.5]).unwrap(); // 仅 2 维
    assert_eq!(code.len(), 4);
}

#[test]
fn sq_encode_longer_vector() {
    // 向量长于 dim 时多余维度被忽略
    let config = SqConfig::new(2, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0], vec![1.0, 2.0]]);

    let code = codec.encode(&[0.5, 1.5, 9.9, 9.9]).unwrap();
    assert_eq!(code.len(), 2);
}

#[test]
fn sq_batch_encode() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    let vectors: Vec<Vec<f32>> = vec![
        vec![0.0, 1.0, 2.0, 3.0],
        vec![1.0, 2.0, 3.0, 4.0],
        vec![-1.0, 0.0, 1.0, 2.0],
    ];
    codec.train(&vectors);

    let codes = codec.encode_batch(&vectors).unwrap();
    assert_eq!(codes.len(), 3);
    for code in &codes {
        assert_eq!(code.len(), 4);
    }
}

#[test]
fn sq_asymmetric_distance() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0, 2.0, 3.0], vec![1.0, 2.0, 3.0, 4.0]]);

    let query = vec![0.5, 1.5, 2.5, 3.5];
    let code = codec.encode(&query).unwrap();
    let dist = codec.asymmetric_distance(&query, &code).unwrap();
    // 同一个向量编码后，与自身距离应接近 0
    assert!(dist < 0.5, "dist={} too large", dist);
}

#[test]
fn sq_untrained_asymmetric_distance_returns_err() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let codec = SqCodec::new(config);
    assert!(
        codec
            .asymmetric_distance(&[1.0, 2.0, 3.0, 4.0], &[0, 128, 255, 64])
            .is_err()
    );
}

#[test]
fn sq_max_error() {
    let config = SqConfig::new(2, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 100.0], vec![255.0, 200.0]]);

    let errors = codec.max_error();
    assert_eq!(errors.len(), 2);
    for e in &errors {
        assert!(*e >= 0.0, "error={} negative", e);
    }
}

#[test]
fn sq_large_dim() {
    // 高维度不应 panic
    let dim = 1024;
    let config = SqConfig::new(dim, DistanceMetric::Cosine);
    let mut codec = SqCodec::new(config);

    let v1: Vec<f32> = (0..dim).map(|i| i as f32).collect();
    let v2: Vec<f32> = (0..dim).map(|i| (i as f32).sqrt()).collect();
    codec.train(&[v1, v2]);
    assert!(codec.is_trained());

    let v3: Vec<f32> = (0..dim).map(|i| (i as f32) * 0.5).collect();
    let code = codec.encode(&v3).unwrap();
    assert_eq!(code.len(), dim);
}

#[test]
fn sq_code_size() {
    let config = SqConfig::new(128, DistanceMetric::Cosine);
    assert_eq!(config.code_size(), 128);
}

#[test]
fn sq_compression_ratio() {
    let config = SqConfig::new(128, DistanceMetric::Cosine);
    assert!((config.compression_ratio() - 4.0).abs() < 0.01);
}

#[test]
fn sq_three_metric_variants() {
    for metric in &[
        DistanceMetric::Cosine,
        DistanceMetric::L2,
        DistanceMetric::InnerProduct,
    ] {
        let config = SqConfig::new(4, *metric);
        let mut codec = SqCodec::new(config);
        codec.train(&[vec![0.0, 1.0, 2.0, 3.0], vec![1.0, 2.0, 3.0, 4.0]]);

        let v = vec![0.5, 1.5, 2.5, 3.5];
        let code = codec.encode(&v).unwrap();
        let decoded = codec.decode(&code).unwrap();
        assert_eq!(decoded.len(), 4);
    }
}

#[test]
fn sq_out_of_range_values() {
    // 训练范围外值应被 clamp，不 panic
    let config = SqConfig::new(2, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 50.0], vec![100.0, 150.0]]);

    // 值在训练范围外
    let code = codec.encode(&[-50.0, 300.0]).unwrap();
    let decoded = codec.decode(&code).unwrap();
    // 解码值应被钳位到训练范围附近
    assert!(decoded[0] >= -10.0, "decoded[0]={}", decoded[0]);
    assert!(decoded[1] <= 160.0, "decoded[1]={}", decoded[1]);
}

#[test]
fn sq_serde_roundtrip() {
    let config = SqConfig::new(4, DistanceMetric::L2);
    let mut codec = SqCodec::new(config);
    codec.train(&[vec![0.0, 1.0, 2.0, 3.0]]);

    // serde 序列化/反序列化往返
    let serialized = serde_json::to_string(&codec).unwrap();
    let restored: SqCodec = serde_json::from_str(&serialized).unwrap();
    assert!(restored.is_trained());
    let code = restored.encode(&[0.5, 1.5, 2.5, 3.5]).unwrap();
    assert_eq!(code.len(), 4);
}

// ═══════════════════════════════════════════════════════════════
// 2. bitpack 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn bitpack_roundtrip_1bit() {
    let values: Vec<u64> = (0..100).map(|i| i % 2).collect();
    let packed = bitpack(&values, 1);
    let unpacked = bitunpack(&packed, 1, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_roundtrip_8bit() {
    let values: Vec<u64> = (0..256).map(|i| i % 256).collect();
    let packed = bitpack(&values, 8);
    let unpacked = bitunpack(&packed, 8, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_roundtrip_32bit() {
    let values: Vec<u64> = vec![0, 1, u32::MAX as u64, 42, 0xDEADBEEF];
    let packed = bitpack(&values, 32);
    let unpacked = bitunpack(&packed, 32, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_roundtrip_64bit() {
    let values: Vec<u64> = vec![0, 1, u64::MAX, 42, u64::MAX - 1, 0xDEADBEEF_12345678];
    let packed = bitpack(&values, 64);
    let unpacked = bitunpack(&packed, 64, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_cross_word_boundary() {
    // 7 bits × 10 values = 70 bits, 跨 word 边界
    let values: Vec<u64> = vec![0, 1, 3, 7, 15, 31, 63, 127, 100, 50];
    let packed = bitpack(&values, 7);
    let unpacked = bitunpack(&packed, 7, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_many_cross_word_values() {
    // 13 bits × 100 values = 1300 bits ≈ 21 words, 密集跨边界
    let values: Vec<u64> = (0..100).map(|i| (i * 7) % 8192).collect();
    let packed = bitpack(&values, 13);
    let unpacked = bitunpack(&packed, 13, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_empty_values() {
    let packed = bitpack(&[], 8);
    assert!(packed.is_empty());
    let unpacked = bitunpack(&packed, 8, 0);
    assert!(unpacked.is_empty());
}

#[test]
fn bitpack_zero_bits_per_value() {
    let packed = bitpack(&[1, 2, 3], 0);
    assert!(packed.is_empty());
    let unpacked = bitunpack(&packed, 0, 3);
    assert_eq!(unpacked, vec![0; 3]);
}

#[test]
fn bitunpack_zero_count() {
    let packed = bitpack(&[1, 2, 3], 8);
    let unpacked = bitunpack(&packed, 8, 0);
    assert!(unpacked.is_empty());
}

#[test]
fn bitpack_single_value() {
    let packed = bitpack(&[42], 8);
    assert_eq!(packed.len(), 1);
    assert_eq!(packed[0], 42);
    let unpacked = bitunpack(&packed, 8, 1);
    assert_eq!(unpacked, vec![42]);
}

#[test]
fn bitpack_value_exceeds_mask() {
    // 用 3 bits 存储，值会被 mask 截断
    let values = vec![0xFFu64, 0x07]; // 0xFF & 0x07 = 0x07
    let packed = bitpack(&values, 3);
    let unpacked = bitunpack(&packed, 3, 2);
    assert_eq!(unpacked, vec![0x07, 0x07]);
}

// ═══════════════════════════════════════════════════════════════
// 3. CompressedIdList 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn cil_empty_list() {
    let cil = CompressedIdList::compress(&[]);
    assert!(cil.is_empty());
    assert_eq!(cil.len(), 0);
    assert!(cil.decompress().is_empty());
    assert_eq!(cil.get(0), None); // 越界返回 None
}

#[test]
fn cil_single_element() {
    let cil = CompressedIdList::compress(&[42]);
    assert_eq!(cil.len(), 1);
    assert!(!cil.is_empty());
    assert_eq!(cil.decompress(), vec![42]);
    assert_eq!(cil.get(0), Some(42));
}

#[test]
fn cil_all_identical() {
    let cil = CompressedIdList::compress(&[7, 7, 7, 7]);
    assert_eq!(cil.len(), 4);
    assert_eq!(cil.decompress(), vec![7, 7, 7, 7]);
    assert_eq!(cil.get(0), Some(7));
    assert_eq!(cil.get(3), Some(7));
}

#[test]
fn cil_sequential_ids() {
    let ids: Vec<u64> = (0..1000).collect();
    let cil = CompressedIdList::compress(&ids);
    assert_eq!(cil.len(), 1000);
    let decompressed = cil.decompress();
    assert_eq!(decompressed, ids);
}

#[test]
fn cil_unsorted_input() {
    // 排序无关性：输入顺序不影响解压结果（返回排序后的 ID）
    let ids = vec![100u64, 5, 50, 1, 30];
    let cil = CompressedIdList::compress(&ids);
    let decompressed = cil.decompress();
    // 返回排序后的结果
    assert_eq!(decompressed, vec![1, 5, 30, 50, 100]);
}

#[test]
fn cil_u64_max_ids() {
    let ids = vec![0u64, u64::MAX];
    let cil = CompressedIdList::compress(&ids);
    assert_eq!(cil.len(), 2);
    let decompressed = cil.decompress();
    assert_eq!(decompressed, vec![0, u64::MAX]);
}

#[test]
fn cil_get_out_of_bounds() {
    let cil = CompressedIdList::compress(&[10, 20, 30]);
    assert_eq!(cil.get(0), Some(10));
    assert_eq!(cil.get(2), Some(30));
    assert_eq!(cil.get(3), None); // 越界
    assert_eq!(cil.get(100), None); // 远越界
}

#[test]
fn cil_get_range_normal() {
    let ids: Vec<u64> = (0..100).collect();
    let cil = CompressedIdList::compress(&ids);
    let range = cil.get_range(10, 20);
    assert_eq!(range, (10..20).collect::<Vec<u64>>());
}

#[test]
fn cil_get_range_empty() {
    let cil = CompressedIdList::compress(&[1, 2, 3]);
    assert!(cil.get_range(1, 1).is_empty());
    assert!(cil.get_range(2, 1).is_empty()); // start > end
}

#[test]
fn cil_get_range_clamped() {
    let cil = CompressedIdList::compress(&[1, 2, 3]);
    let range = cil.get_range(1, 100); // end 超出 len
    assert_eq!(range, vec![2, 3]);
}

#[test]
fn cil_get_range_from_zero() {
    let ids: Vec<u64> = vec![10, 20, 30, 40, 50];
    let cil = CompressedIdList::compress(&ids);
    let range = cil.get_range(0, 5);
    assert_eq!(range, ids);
}

#[test]
fn cil_iter() {
    let ids = vec![10u64, 30, 20, 50, 40];
    let cil = CompressedIdList::compress(&ids);
    let collected: Vec<u64> = cil.iter().collect();
    // 返回排序后的
    assert_eq!(collected, vec![10, 20, 30, 40, 50]);
}

#[test]
fn cil_compressed_size_nonzero() {
    let cil = CompressedIdList::compress(&[1, 100, 1000, 10000]);
    assert!(cil.compressed_size() > 0);
    assert!(cil.original_size() > 0);
}

#[test]
fn cil_compression_ratio_empty() {
    let cil = CompressedIdList::compress(&[]);
    assert_eq!(cil.compression_ratio(), 1.0);
}

// ═══════════════════════════════════════════════════════════════
// 4. CompressedNeighborList 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn cnl_multi_layer() {
    let neighbors = vec![vec![1u32, 2, 3], vec![10u32, 20], vec![100u32]];
    let cnl = CompressedNeighborList::compress_neighbors(&neighbors);
    assert_eq!(cnl.num_layers(), 3);
    assert_eq!(cnl.layer_len(0), 3);
    assert_eq!(cnl.layer_len(1), 2);
    assert_eq!(cnl.layer_len(2), 1);
    assert_eq!(cnl.decompress_layer(0), vec![1, 2, 3]);
    assert_eq!(cnl.decompress_layer(1), vec![10, 20]);
    assert_eq!(cnl.decompress_layer(2), vec![100]);
}

#[test]
fn cnl_empty_layers() {
    let cnl = CompressedNeighborList::compress_neighbors(&[]);
    assert_eq!(cnl.num_layers(), 0);
}

#[test]
fn cnl_layer_with_empty_vec() {
    let cnl = CompressedNeighborList::compress_neighbors(&[vec![], vec![1, 2]]);
    assert_eq!(cnl.num_layers(), 2);
    assert_eq!(cnl.layer_len(0), 0);
    assert_eq!(cnl.layer_len(1), 2);
    assert!(cnl.decompress_layer(0).is_empty());
}

#[test]
fn cnl_decompress_out_of_bounds() {
    let cnl = CompressedNeighborList::compress_neighbors(&[vec![1, 2]]);
    assert!(cnl.decompress_layer(5).is_empty());
    assert_eq!(cnl.layer_len(5), 0);
}

#[test]
fn cnl_compressed_size() {
    let cnl = CompressedNeighborList::compress_neighbors(&[vec![1, 2, 3], vec![4, 5]]);
    assert!(cnl.compressed_size() > 0);
    assert!(cnl.original_size() > 0);
}

// ═══════════════════════════════════════════════════════════════
// 5. CompressedInvertedList 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn cil2_basic_compress_decompress() {
    let entries = vec![
        (1u64, vec![0xABu8, 0xCD]),
        (2u64, vec![0x12u8, 0x34]),
        (3u64, vec![0xFFu8, 0xEE]),
    ];
    let cil = CompressedInvertedList::compress(&entries);
    assert_eq!(cil.len(), 3);
    let decompressed = cil.decompress();
    assert_eq!(decompressed.len(), 3);
    assert_eq!(decompressed[0].0, 1);
    assert_eq!(decompressed[0].1, vec![0xAB, 0xCD]);
}

#[test]
fn cil2_empty_entries() {
    let cil = CompressedInvertedList::compress(&[]);
    assert!(cil.is_empty());
    assert!(cil.decompress().is_empty());
}

#[test]
fn cil2_inconsistent_code_lengths() {
    // 不同码长 → 用第一个码长截断/填充
    let entries = vec![
        (1u64, vec![0xAB, 0xCD]),       // code_len = 2
        (2u64, vec![0x12]),             // 被填充到 2
        (3u64, vec![0xFF, 0xEE, 0x00]), // 被截断到 2
    ];
    let cil = CompressedInvertedList::compress(&entries);
    let decompressed = cil.decompress();
    assert_eq!(decompressed[1].1.len(), 2);
    assert_eq!(decompressed[2].1.len(), 2);
}

#[test]
fn cil2_get_id_and_code() {
    let entries = vec![
        (10u64, vec![0xAA]),
        (20u64, vec![0xBB]),
        (30u64, vec![0xCC]),
    ];
    let cil = CompressedInvertedList::compress(&entries);
    assert_eq!(cil.get_id(0), Some(10));
    assert_eq!(cil.get_id(2), Some(30));
    assert_eq!(cil.get_code(0), &[0xAA]);
    assert_eq!(cil.get_code(2), &[0xCC]);
}

#[test]
fn cil2_get_code_out_of_bounds() {
    let cil = CompressedInvertedList::compress(&[(1u64, vec![0xAB])]);
    assert!(cil.get_code(100).is_empty());
}

#[test]
fn cil2_compressed_size() {
    let entries = vec![(1u64, vec![0xAB, 0xCD]), (2u64, vec![0x12, 0x34])];
    let cil = CompressedInvertedList::compress(&entries);
    assert!(cil.compressed_size() > 0);
    assert!(cil.original_size() > 0);
}

// ═══════════════════════════════════════════════════════════════
// 6. binary_codec：encode_i64_ordered 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn encode_i64_ordered_preserves_order() {
    // 编码后数值应保持 i64 的排序语义
    let encoded_min = encode_i64_ordered(i64::MIN);
    let encoded_neg1 = encode_i64_ordered(-1);
    let encoded_0 = encode_i64_ordered(0);
    let encoded_1 = encode_i64_ordered(1);
    let encoded_max = encode_i64_ordered(i64::MAX);

    assert!(encoded_min < encoded_neg1);
    assert!(encoded_neg1 < encoded_0);
    assert!(encoded_0 < encoded_1);
    assert!(encoded_1 < encoded_max);
}

#[test]
fn encode_i64_ordered_boundaries() {
    assert_eq!(encode_i64_ordered(i64::MIN), 0);
    assert_eq!(encode_i64_ordered(0), 0x8000000000000000);
    assert_eq!(encode_i64_ordered(i64::MAX), u64::MAX);
}

#[test]
fn encode_i64_ordered_roundtrip() {
    for v in &[
        i64::MIN,
        -1,
        0,
        1,
        i64::MAX,
        42,
        -42,
        i32::MIN as i64,
        i32::MAX as i64,
    ] {
        let encoded = encode_i64_ordered(*v);
        let decoded = (encoded ^ 0x8000000000000000) as i64;
        assert_eq!(decoded, *v);
    }
}

// ═══════════════════════════════════════════════════════════════
// 7. binary_codec：compare_encoded 边界
// ═══════════════════════════════════════════════════════════════

#[test]
fn compare_encoded_empty() {
    assert_eq!(compare_encoded(&[], &[0x00]), None);
    assert_eq!(compare_encoded(&[0x00], &[]), None);
}

#[test]
fn compare_encoded_null_equal() {
    assert_eq!(
        compare_encoded(&[0x00], &[0x00]),
        Some(std::cmp::Ordering::Equal)
    );
}

#[test]
fn compare_encoded_different_types() {
    // 不同类型按 tag 排序
    let result = compare_encoded(&[0x00], &[0x01, 0]);
    assert_eq!(result, Some(std::cmp::Ordering::Less));
}

#[test]
fn compare_encoded_truncated_bool() {
    // Bool tag 但缺数据字节
    assert_eq!(compare_encoded(&[0x01], &[0x01, 1]), None);
}

#[test]
fn compare_encoded_truncated_i64() {
    // I64 tag 但字节数不足 9
    assert_eq!(compare_encoded(&[0x02, 0x01], &[0x02, 0x01]), None);
}

#[test]
fn compare_encoded_string_with_bad_length() {
    // String 声明长度超出实际数据
    let a = vec![0x05, 0xFF, 0xFF, 0xFF, 0xFF, 0x41]; // len=u32::MAX
    let b = vec![0x05, 0x01, 0x00, 0x00, 0x00, 0x41]; // len=1
    assert_eq!(compare_encoded(&a, &b), None);
}

// ═══════════════════════════════════════════════════════════════
// 8. binary_codec：decode_batch_i64 / decode_batch_f64
// ═══════════════════════════════════════════════════════════════

#[test]
fn decode_batch_i64_empty() {
    let mut results = Vec::new();
    decode_batch_i64(&[], &mut results);
    assert!(results.is_empty());
}

#[test]
fn decode_batch_i64_values() {
    let values = [i64::MIN, -1i64, 0, 1, i64::MAX];
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|v| (encode_i64_ordered(*v)).to_le_bytes())
        .collect();
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, values.to_vec());
}

#[test]
fn decode_batch_i64_trailing_bytes() {
    // 多余字节被忽略 (chunks_exact)
    let bytes = vec![0u8; 17]; // 2 full chunks + 1 trailing
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results.len(), 2);
}

#[test]
fn decode_batch_f64_empty() {
    let mut results = Vec::new();
    decode_batch_f64(&[], &mut results);
    assert!(results.is_empty());
}

#[test]
fn decode_batch_f64_values() {
    let values = [0.0f64, -0.0, 1.0, -1.0, f64::INFINITY, f64::NEG_INFINITY];
    let bytes: Vec<u8> = values
        .iter()
        .flat_map(|f| {
            let bits = f.to_bits();
            let signed_bits = bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63));
            signed_bits.to_le_bytes()
        })
        .collect();
    let mut results = Vec::new();
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results.len(), 6);
    assert!(results[5].is_infinite() && results[5].is_sign_negative());
}

// ═══════════════════════════════════════════════════════════════
// 9. binary_codec：pks_codec serialize/deserialize
// ═══════════════════════════════════════════════════════════════

#[test]
fn pks_codec_roundtrip_string() {
    let original = "Hello, PKS-DB!".to_string();
    let encoded = serialize(&original).unwrap();
    let decoded: String = deserialize(&encoded).unwrap();
    assert_eq!(decoded, original);
}

#[test]
fn pks_codec_roundtrip_vec() {
    let original: Vec<i64> = vec![i64::MIN, -1, 0, 1, i64::MAX];
    let encoded = serialize(&original).unwrap();
    let decoded: Vec<i64> = deserialize(&encoded).unwrap();
    assert_eq!(decoded, original);
}

#[test]
fn pks_codec_roundtrip_empty_vec() {
    let original: Vec<u8> = vec![];
    let encoded = serialize(&original).unwrap();
    let decoded: Vec<u8> = deserialize(&encoded).unwrap();
    assert_eq!(decoded, original);
}

#[test]
fn pks_codec_deserialize_invalid_bytes() {
    let result: Result<String, _> = deserialize(&[0xFF, 0xFE, 0xFD]);
    assert!(result.is_err());
}

#[test]
fn pks_codec_deserialize_from_cursor() {
    let original = 42i32;
    let mut encoded = serialize(&original).unwrap();
    // 追加额外字节模拟多值缓冲
    encoded.extend_from_slice(&[0xAA, 0xBB]);
    let (decoded, consumed): (i32, _) = deserialize_from_cursor(&encoded).unwrap();
    assert_eq!(decoded, 42);
    assert!(consumed < encoded.len()); // 应消耗部分字节
}

#[test]
fn pks_codec_roundtrip_nested_struct() {
    use serde::{Deserialize, Serialize};
    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct TestData {
        id: u64,
        name: String,
        values: Vec<f64>,
        flag: bool,
    }

    let original = TestData {
        id: u64::MAX,
        name: "test".to_string(),
        values: vec![0.0, -1.5, f64::INFINITY],
        flag: true,
    };
    let encoded = serialize(&original).unwrap();
    let decoded: TestData = deserialize(&encoded).unwrap();
    assert_eq!(decoded, original);
}
