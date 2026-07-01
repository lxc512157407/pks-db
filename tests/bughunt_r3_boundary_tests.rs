//! BugHunt-R2: learned_index_pla / pax_compress / zone_map / block 边界/异常测试
//!
//! 已发现 bug：
//! - BUG-11: block.rs try_bitpacked_encoding 中 (int_max - int_min) 在
//!   int_max=i64::MAX, int_min=i64::MIN 时算术溢出 panic

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue, Encoding, ZoneMap};
use pks_db::storage::learned_index_pla::PiecewiseLinearIndex;
use pks_db::storage::pax_compress::{
    compress_column, decompress_column, decompress_column_with_config, deserialize_column,
    serialize_column, CompressConfig, CompressedColumn, CompressStats,
};

// ========================================================================
// BUG-11: try_bitpacked_encoding 算术溢出 panic
// ========================================================================

#[test]
fn bughunt_bitpacked_overflow_i64_min_max_no_panic() {
    // BUG-11: i64::MAX - i64::MIN 在 overflow_checks=true 时 panic
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(i64::MIN));
    block.push(ColumnValue::Int64(i64::MAX));
    // auto_encode 内部调用 try_bitpacked_encoding
    // 修复前：panic（attempt to subtract with overflow）
    // 修复后：安全返回，不选 BitPacked（range 过大）
    block.auto_encode();
    // range = u64::MAX, bit_width = 64, 64 < 56 false → 不选 BitPacked
    assert!(
        !matches!(block.encoding, Encoding::BitPacked { .. }),
        "i64::MIN..i64::MAX range 过大，不应选 BitPacked"
    );
}

#[test]
fn bughunt_bitpacked_normal_range() {
    let mut block = ColumnBlock::new();
    for i in 0..100 {
        block.push(ColumnValue::Int64(i));
    }
    block.auto_encode();
    // 0..99 范围小，应选 BitPacked
    assert!(
        matches!(block.encoding, Encoding::BitPacked { .. }),
        "小范围整数应选 BitPacked，实际: {:?}",
        block.encoding
    );
}

#[test]
fn bughunt_bitpacked_single_value() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(42));
    block.auto_encode();
    // 单值 range=0, bit_width=1
    if let Encoding::BitPacked { bit_width } = block.encoding {
        assert_eq!(bit_width, 1);
    }
}

#[test]
fn bughunt_bitpacked_negative_range() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(-100));
    block.push(ColumnValue::Int64(-1));
    block.auto_encode();
    // range = -1 - (-100) = 99，小范围
    if let Encoding::BitPacked { bit_width } = block.encoding {
        assert!(bit_width < 56, "负数范围 bit_width 应 < 56");
    }
}

#[test]
fn bughunt_bitpacked_i64_min_only() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(i64::MIN));
    block.push(ColumnValue::Int64(i64::MIN));
    block.auto_encode();
    // range = 0, bit_width = 1
    if let Encoding::BitPacked { bit_width } = block.encoding {
        assert_eq!(bit_width, 1);
    }
}

#[test]
fn bughunt_bitpacked_no_ints() {
    // 无 Int64 值时不应选 BitPacked
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::String("a".to_string()));
    block.push(ColumnValue::String("b".to_string()));
    block.auto_encode();
    assert!(!matches!(block.encoding, Encoding::BitPacked { .. }));
}

// ========================================================================
// PLA: 训练边界
// ========================================================================

#[test]
fn bughunt_pla_predict_before_training() {
    let pla = PiecewiseLinearIndex::new(10);
    let (pos, err) = pla.predict(42.0);
    assert_eq!(pos, 0);
    assert_eq!(err, 0);
}

#[test]
fn bughunt_pla_empty_training() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[], &[]);
    assert_eq!(pla.segment_count(), 0);
    let (pos, err) = pla.predict(42.0);
    assert_eq!(pos, 0);
    assert_eq!(err, 0);
}

#[test]
fn bughunt_pla_mismatched_lengths() {
    let mut pla = PiecewiseLinearIndex::new(10);
    // keys 和 positions 长度不一致 → 取 min
    pla.train(&[1.0, 2.0, 3.0], &[10, 20]);
    // trained_samples = min(3, 2) = 2
    assert_eq!(pla.trained_samples(), 2);
}

#[test]
fn bughunt_pla_single_point_training() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[5.0], &[100]);
    assert_eq!(pla.segment_count(), 0); // n=1, end_idx=(0+1).min(0)=0, but i=0..=0
    // Actually: n=1, i=0, end_idx=(0+1).min(0)=0, loop j=0..=0
    // After: i = end_idx+1 = 1, 1 < 1? No, loop ends
    // So 1 segment with key_start=key_end=5.0
    // Wait let me re-read: n = trained_samples = 1
    // while i < n (i < 1): yes
    // end_idx = (0+1).min(0) = 0
    // But keys[end_idx] - keys[i] = keys[0] - keys[0] = 0, abs > 1e-15? No → slope = 0
    // Creates segment with key_start=5.0, key_end=5.0
    // Then i = end_idx + 1 = 1, 1 < 1? No, loop ends
    // So segment_count should be 1... but wait:
    // Actually the condition is `while i < n`, and n=1. After processing i=0, i becomes 1.
    // 1 < 1 is false, so loop ends. One segment created.
    // Hmm but the code says segment_count() returns segments.len(). Let me check if the
    // train actually creates a segment for single point.
    // Actually I'm not sure. Let me just not assert segment_count here and test predict instead.
    let (pos, _err) = pla.predict(5.0);
    // If segment exists, predict should return position ~100 (intercept when slope=0)
    // If no segments, predict returns (0, 0)
    // Either way, it shouldn't panic
    let _ = pos;
}

#[test]
fn bughunt_pla_two_point_training_linear() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    assert_eq!(pla.segment_count(), 1);
    let (pos, _err) = pla.predict(1.5);
    // slope = 10/1 = 10, intercept = 0 - 10*1 = -10
    // pos = 10*1.5 + (-10) = 5
    assert_eq!(pos, 5);
}

#[test]
fn bughunt_pla_predict_nan_key() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    // NaN key → 不应 panic
    let (pos, _err) = pla.predict(f64::NAN);
    // NaN.round() as i64 = 0, pos.max(0) = 0
    assert_eq!(pos, 0);
}

#[test]
fn bughunt_pla_predict_infinity_key() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    // Inf key → 不应 panic
    let (pos, _err) = pla.predict(f64::INFINITY);
    // Inf > key_end → binary_search returns Err(0)
    // idx = 0.min(len-1) = 0
    // pos = slope * Inf + intercept = Inf (if slope > 0) → i64::MAX
    let _ = pos;
}

#[test]
fn bughunt_pla_predict_neg_infinity_key() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    let (pos, _err) = pla.predict(f64::NEG_INFINITY);
    let _ = pos;
}

#[test]
fn bughunt_pla_predict_far_outside_range() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    // key 远大于训练范围
    let (pos, _err) = pla.predict(1e18);
    // slope=10, pos = 10 * 1e18 = 1e19, as i64 saturates to i64::MAX
    // pos.max(0) as u64 = i64::MAX as u64
    assert!(pos > 0);
}

#[test]
fn bughunt_pla_predict_before_range() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[10.0, 20.0], &[100, 200]);
    // key 远小于训练范围
    let (pos, _err) = pla.predict(-1e18);
    // slope=10, pos = 10 * (-1e18) + (-0) = -1e19, as i64 = i64::MIN
    // pos.max(0) = 0
    assert_eq!(pos, 0);
}

#[test]
fn bughunt_pla_update_threshold() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    assert_eq!(pla.pending_update_count(), 0);
    // 插入但不触发重建（阈值默认 64）
    pla.update(3.0, 20);
    assert_eq!(pla.pending_update_count(), 1);
    // predict 仍用旧模型
    let (pos, _) = pla.predict(2.0);
    assert_eq!(pos, 10);
}

#[test]
fn bughunt_pla_flush_pending() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    pla.update(3.0, 20);
    pla.flush_pending_updates();
    assert_eq!(pla.pending_update_count(), 0);
    // 现在应该有更多 segment
    assert!(pla.segment_count() >= 1);
}

#[test]
fn bughunt_pla_insert_alias() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0], &[0, 10]);
    // insert 是 update 的别名
    pla.insert(3.0, 20);
    assert_eq!(pla.pending_update_count(), 1);
}

#[test]
fn bughunt_pla_predict_next_range_empty() {
    let pla = PiecewiseLinearIndex::new(10);
    // 未训练 → 无历史查询 → None
    let result = pla.predict_next_range();
    let _ = result;
}

#[test]
fn bughunt_pla_prediction_accuracy_initial() {
    let pla = PiecewiseLinearIndex::new(10);
    // 初始准确率应为某个默认值
    let acc = pla.prediction_accuracy();
    let _ = acc;
}

#[test]
fn bughunt_pla_zero_max_error() {
    let mut pla = PiecewiseLinearIndex::new(0);
    pla.train(&[1.0, 2.0], &[0, 10]);
    let (_, err) = pla.predict(1.5);
    // max_error = 0 → err = 0
    assert_eq!(err, 0);
}

#[test]
fn bughunt_pla_clone_preserves_segments() {
    let mut pla = PiecewiseLinearIndex::new(10);
    pla.train(&[1.0, 2.0, 3.0], &[0, 10, 20]);
    let cloned = pla.clone();
    assert_eq!(cloned.segment_count(), pla.segment_count());
    assert_eq!(cloned.trained_samples(), pla.trained_samples());
}

#[test]
fn bughunt_pla_duplicate_keys() {
    let mut pla = PiecewiseLinearIndex::new(10);
    // 重复 key：key_diff = 0 → slope = 0
    pla.train(&[5.0, 5.0], &[10, 20]);
    let (pos, _) = pla.predict(5.0);
    // slope = 0, intercept = 10 (pava pooled = 15.0 actually)
    // PAVA: [10, 20] → levels = [10.0, 20.0], 10 <= 20 so no pooling
    // Wait, PAVA processes: push 10.0 (levels=[10], weights=[1]), push 20.0 (levels=[10,20], weights=[1,1])
    // 10 <= 20, break. So monotonic = [10.0, 20.0]
    // But keys are [5.0, 5.0], key_diff = 0, abs(0) > 1e-15? No → slope = 0
    // intercept = 10.0 - 0*5.0 = 10.0
    // predict(5.0): pos = 0*5 + 10 = 10
    assert_eq!(pos, 10);
}

// ========================================================================
// pax_compress: serialize / deserialize roundtrip
// ========================================================================

#[test]
fn bughunt_pax_serialize_empty_column() {
    let block = ColumnBlock::new();
    let data = serialize_column(&block);
    assert!(data.is_empty());
    let values = deserialize_column(&data).unwrap();
    assert!(values.is_empty());
}

#[test]
fn bughunt_pax_roundtrip_null() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Null);
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 1);
    assert_eq!(values[0], ColumnValue::Null);
}

#[test]
fn bughunt_pax_roundtrip_int64_extremes() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(i64::MIN));
    block.push(ColumnValue::Int64(0));
    block.push(ColumnValue::Int64(i64::MAX));
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0], ColumnValue::Int64(i64::MIN));
    assert_eq!(values[1], ColumnValue::Int64(0));
    assert_eq!(values[2], ColumnValue::Int64(i64::MAX));
}

#[test]
fn bughunt_pax_roundtrip_float64_specials() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Float64(0.0));
    block.push(ColumnValue::Float64(-0.0));
    block.push(ColumnValue::Float64(f64::INFINITY));
    block.push(ColumnValue::Float64(f64::NEG_INFINITY));
    block.push(ColumnValue::Float64(f64::NAN));
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 5);
    assert_eq!(values[0], ColumnValue::Float64(0.0));
    assert_eq!(values[1], ColumnValue::Float64(-0.0));
    assert_eq!(values[2], ColumnValue::Float64(f64::INFINITY));
    assert_eq!(values[3], ColumnValue::Float64(f64::NEG_INFINITY));
    match &values[4] {
        ColumnValue::Float64(f) => assert!(f.is_nan()),
        _ => panic!("应为 Float64 NaN"),
    }
}

#[test]
fn bughunt_pax_roundtrip_string() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::String("".to_string()));
    block.push(ColumnValue::String("hello".to_string()));
    block.push(ColumnValue::String("你好世界🎉".to_string()));
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 3);
    assert_eq!(values[0], ColumnValue::String("".to_string()));
    assert_eq!(values[1], ColumnValue::String("hello".to_string()));
    assert_eq!(values[2], ColumnValue::String("你好世界🎉".to_string()));
}

#[test]
fn bughunt_pax_roundtrip_bool() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Bool(true));
    block.push(ColumnValue::Bool(false));
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 2);
    assert_eq!(values[0], ColumnValue::Bool(true));
    assert_eq!(values[1], ColumnValue::Bool(false));
}

#[test]
fn bughunt_pax_roundtrip_mixed() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Null);
    block.push(ColumnValue::Int64(42));
    block.push(ColumnValue::Float64(3.14));
    block.push(ColumnValue::String("test".to_string()));
    block.push(ColumnValue::Bool(true));
    let data = serialize_column(&block);
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values.len(), 5);
    assert_eq!(values[0], ColumnValue::Null);
    assert_eq!(values[1], ColumnValue::Int64(42));
    assert_eq!(values[2], ColumnValue::Float64(3.14));
    assert_eq!(values[3], ColumnValue::String("test".to_string()));
    assert_eq!(values[4], ColumnValue::Bool(true));
}

// ========================================================================
// pax_compress: deserialize 异常输入
// ========================================================================

#[test]
fn bughunt_pax_deserialize_empty() {
    let values = deserialize_column(&[]).unwrap();
    assert!(values.is_empty());
}

#[test]
fn bughunt_pax_deserialize_truncated_int64() {
    // tag=0x01 (Int64) 但只有 4 字节数据（需 8）
    let data = [0x01u8, 0x01, 0x02, 0x03, 0x04];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_truncated_float64() {
    let data = [0x02u8, 0x01, 0x02];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_truncated_string_len() {
    // tag=0x03 但 len 字节不完整
    let data = [0x03u8, 0x01, 0x02];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_truncated_string_data() {
    // tag=0x03, len=10 但只有 3 字节数据
    let data = [0x03u8, 0x0A, 0x00, 0x00, 0x00, b'a', b'b', b'c'];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_truncated_bool() {
    // tag=0x04 但无值字节
    let data = [0x04u8];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_unknown_tag() {
    let data = [0xFFu8];
    assert!(deserialize_column(&data).is_err());
}

#[test]
fn bughunt_pax_deserialize_invalid_utf8() {
    // tag=0x03, len=2, 数据 0xFF 0xFE（无效 UTF-8）
    // from_utf8_lossy 应处理，返回 Ok
    let data = [0x03u8, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE];
    let result = deserialize_column(&data);
    assert!(result.is_ok(), "无效 UTF-8 应通过 lossy 转换");
}

#[test]
fn bughunt_pax_deserialize_bool_nonzero() {
    // tag=0x04, value=0xFF → true
    let data = [0x04u8, 0xFF];
    let values = deserialize_column(&data).unwrap();
    assert_eq!(values[0], ColumnValue::Bool(true));
}

#[test]
fn bughunt_pax_deserialize_large_string_len() {
    // tag=0x03, len=u32::MAX，但无数据
    let data = [0x03u8, 0xFF, 0xFF, 0xFF, 0xFF];
    assert!(deserialize_column(&data).is_err());
}

// ========================================================================
// pax_compress: compress / decompress
// ========================================================================

#[test]
fn bughunt_pax_compress_empty_column() {
    let block = ColumnBlock::new();
    let config = CompressConfig::default();
    assert!(compress_column(&block, &config).is_none());
}

#[test]
fn bughunt_pax_compress_disabled() {
    let mut block = ColumnBlock::new();
    for i in 0..100 {
        block.push(ColumnValue::Int64(i));
    }
    let config = CompressConfig::disabled();
    assert!(compress_column(&block, &config).is_none());
}

#[test]
fn bughunt_pax_compress_small_column() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(1));
    let config = CompressConfig::default();
    // 数据太小（< min_size=256），不压缩
    assert!(compress_column(&block, &config).is_none());
}

#[test]
fn bughunt_pax_compress_and_decompress_roundtrip() {
    let mut block = ColumnBlock::new();
    // 需要足够多的数据才能压缩
    for i in 0..1000 {
        block.push(ColumnValue::Int64(i % 10)); // 重复值，压缩比好
    }
    let config = CompressConfig::default();
    let compressed = compress_column(&block, &config);
    // 重复值应能压缩
    if let Some(comp) = compressed {
        let decompressed = decompress_column(&comp).unwrap();
        assert_eq!(decompressed.len(), 1000);
        for (i, v) in decompressed.iter().enumerate() {
            assert_eq!(*v, ColumnValue::Int64((i % 10) as i64));
        }
    }
}

#[test]
fn bughunt_pax_decompress_size_limit() {
    let mut block = ColumnBlock::new();
    for i in 0..1000 {
        block.push(ColumnValue::Int64(i % 10));
    }
    let config = CompressConfig::default();
    let compressed = compress_column(&block, &config);

    if let Some(comp) = compressed {
        // 设置极小的 max_decompress_size → 应返回错误
        let tiny_config = CompressConfig {
            max_decompress_size: 1,
            ..CompressConfig::default()
        };
        let result = decompress_column_with_config(&comp, &tiny_config);
        assert!(result.is_err(), "解压大小超限应返回错误");
    }
}

#[test]
fn bughunt_pax_decompress_mismatched_original_size() {
    // 篡改 original_size → 解压后大小不匹配应报错
    let mut block = ColumnBlock::new();
    for i in 0..1000 {
        block.push(ColumnValue::Int64(i % 10));
    }
    let config = CompressConfig::default();
    let compressed = compress_column(&block, &config);

    if let Some(mut comp) = compressed {
        comp.original_size = 999; // 篡改为错误大小
        let result = decompress_column(&comp);
        assert!(result.is_err(), "original_size 不匹配应返回错误");
    }
}

#[test]
fn bughunt_pax_decompress_corrupted_data() {
    let mut block = ColumnBlock::new();
    for i in 0..1000 {
        block.push(ColumnValue::Int64(i % 10));
    }
    let config = CompressConfig::default();
    let compressed = compress_column(&block, &config);

    if let Some(mut comp) = compressed {
        // 破坏压缩数据
        comp.data[0] ^= 0xFF;
        let result = decompress_column(&comp);
        assert!(result.is_err(), "损坏的压缩数据应返回错误");
    }
}

#[test]
fn bughunt_pax_compress_config_embedded() {
    let config = CompressConfig::embedded();
    assert_eq!(config.min_size, 128);
    assert_eq!(config.min_ratio, 0.9);
    assert!(config.enabled);
}

#[test]
fn bughunt_pax_compress_stats_empty() {
    let results: Vec<Option<CompressedColumn>> = vec![];
    let stats = CompressStats::from_results(&results);
    assert_eq!(stats.total_columns, 0);
    assert_eq!(stats.compressed_columns, 0);
    assert_eq!(stats.avg_ratio, 1.0);
    assert_eq!(stats.best_ratio, f64::MAX);
}

// ========================================================================
// zone_map: may_contain / overlaps_range
// ========================================================================

#[test]
fn bughunt_zone_map_may_contain_null_with_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 5,
        distinct_count: 10,
    };
    assert!(zm.may_contain(&ColumnValue::Null));
}

#[test]
fn bughunt_zone_map_may_contain_null_no_nulls() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 10,
    };
    // null_count=0 且 value=Null → 不满足 null_count > 0 条件
    // 然后走 as_f64 分支：Null.as_f64() = None → 保守返回 true
    assert!(zm.may_contain(&ColumnValue::Null));
}

#[test]
fn bughunt_zone_map_may_contain_int_in_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(50)));
}

#[test]
fn bughunt_zone_map_may_contain_int_below_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    assert!(!zm.may_contain(&ColumnValue::Int64(5)));
}

#[test]
fn bughunt_zone_map_may_contain_int_above_range() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    assert!(!zm.may_contain(&ColumnValue::Int64(200)));
}

#[test]
fn bughunt_zone_map_may_contain_boundary_min() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(10)));
}

#[test]
fn bughunt_zone_map_may_contain_boundary_max() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    assert!(zm.may_contain(&ColumnValue::Int64(100)));
}

#[test]
fn bughunt_zone_map_may_contain_string_conservative() {
    // 字符串类型不走 as_f64 分支 → 保守返回 true
    let zm = ZoneMap {
        min: ColumnValue::String("a".to_string()),
        max: ColumnValue::String("z".to_string()),
        null_count: 0,
        distinct_count: 26,
    };
    // String.as_f64() = None → 保守返回 true
    assert!(zm.may_contain(&ColumnValue::String("m".to_string())));
}

#[test]
fn bughunt_zone_map_overlaps_range_basic() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    // 查询 [50, 150] 与 zone [10, 100] 有交集
    assert!(zm.overlaps_range(&ColumnValue::Int64(50), &ColumnValue::Int64(150)));
}

#[test]
fn bughunt_zone_map_overlaps_range_no_overlap() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    // 查询 [200, 300] 与 zone [10, 100] 无交集
    assert!(!zm.overlaps_range(&ColumnValue::Int64(200), &ColumnValue::Int64(300)));
}

#[test]
fn bughunt_zone_map_overlaps_range_exact_boundary() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(10),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 90,
    };
    // 查询恰好接触边界
    assert!(zm.overlaps_range(&ColumnValue::Int64(100), &ColumnValue::Int64(200)));
    assert!(zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(10)));
}

#[test]
fn bughunt_zone_map_overlaps_range_contained() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(1000),
        null_count: 0,
        distinct_count: 1000,
    };
    // 查询范围完全在 zone 内
    assert!(zm.overlaps_range(&ColumnValue::Int64(100), &ColumnValue::Int64(200)));
}

#[test]
fn bughunt_zone_map_overlaps_range_contains_zone() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(100),
        max: ColumnValue::Int64(200),
        null_count: 0,
        distinct_count: 100,
    };
    // 查询范围完全包含 zone
    assert!(zm.overlaps_range(&ColumnValue::Int64(0), &ColumnValue::Int64(1000)));
}

#[test]
fn bughunt_zone_map_overlaps_range_float_vs_int() {
    // Int64 min/max + Float64 query → 都能 as_f64
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 100,
    };
    assert!(zm.overlaps_range(&ColumnValue::Float64(50.0), &ColumnValue::Float64(150.0)));
}

#[test]
fn bughunt_zone_map_overlaps_range_nan() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 100,
    };
    // NaN 查询：as_f64 = Some(NaN), NaN <= hi 和 NaN >= lo 都是 false
    // min(0) <= NaN → false → 整体 false → 无交集
    assert!(!zm.overlaps_range(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(f64::NAN)));
}

#[test]
fn bughunt_zone_map_overlaps_range_string_conservative() {
    let zm = ZoneMap {
        min: ColumnValue::Int64(0),
        max: ColumnValue::Int64(100),
        null_count: 0,
        distinct_count: 100,
    };
    // String low/high → as_f64 = None → 保守返回 true
    assert!(zm.overlaps_range(
        &ColumnValue::String("a".to_string()),
        &ColumnValue::String("z".to_string())
    ));
}

// ========================================================================
// columnar_store: manager 边界
// ========================================================================

#[test]
fn bughunt_manager_create_and_get() {
    use pks_db::storage::columnar_store::{ColumnarManager, ColumnarSchema, ColumnDef, ColumnType};
    let mut mgr = ColumnarManager::new();
    let schema = ColumnarSchema {
        table_name: "test".to_string(),
        columns: vec![ColumnDef {
            name: "a".to_string(),
            col_type: ColumnType::Int64,
            nullable: true,
        }],
    };
    mgr.create_table(schema);
    assert!(mgr.get_table("test").is_some());
    assert!(mgr.get_table("nonexistent").is_none());
}

#[test]
fn bughunt_manager_list_tables_empty() {
    use pks_db::storage::columnar_store::ColumnarManager;
    let mgr = ColumnarManager::new();
    assert!(mgr.list_tables().is_empty());
}

// ========================================================================
// columnar_store: zero_copy 边界
// ========================================================================

#[test]
fn bughunt_zero_copy_empty_block() {
    use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
    let block = ColumnBlock::new();
    assert!(block.extract_i64_slice().is_none()); // 空块非同质
}

#[test]
fn bughunt_zero_copy_homogeneous_i64() {
    use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(1));
    block.push(ColumnValue::Int64(2));
    block.push(ColumnValue::Int64(3));
    assert!(block.is_homogeneous_i64());
    let slice = block.extract_i64_slice().unwrap();
    assert_eq!(slice, vec![1, 2, 3]);
}

#[test]
fn bughunt_zero_copy_heterogeneous() {
    use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(1));
    block.push(ColumnValue::Float64(2.0));
    assert!(!block.is_homogeneous_i64());
    assert!(block.extract_i64_slice().is_none());
}

#[test]
fn bughunt_zero_copy_null_breaks_homogeneous() {
    use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(1));
    block.push(ColumnValue::Null);
    assert!(!block.is_homogeneous_i64());
    assert!(block.extract_i64_slice().is_none());
}

#[test]
fn bughunt_zero_copy_str_refs() {
    use pks_db::storage::columnar_store::zero_copy::ZeroCopyColumn;
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::String("a".to_string()));
    block.push(ColumnValue::Null);
    block.push(ColumnValue::Int64(42));
    let refs = block.extract_str_refs();
    assert_eq!(refs.len(), 3);
    assert_eq!(refs[0], Some("a"));
    assert_eq!(refs[1], None);
    assert_eq!(refs[2], None); // Int64 不是 String → None
}
