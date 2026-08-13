//! binary_codec batch_decode + simd 集成测试
//!
//! 覆盖 `decode_batch_i64`、`decode_batch_f64` 的全部代码路径，
//! 包含标量回退和 AVX2 SIMD 路径（由 batch_decode 运行时检测分发）。
//! 遵循铁律 17：AAA + 精确断言 + 行为描述命名。
//!
//! **CPU兼容性**: 这些测试需要在支持AVX2的x86_64 CPU上运行，
//! 或者通过batch_decode的标量回退路径运行。测试会自动检测CPU支持情况。

use pks_db::storage::binary_codec::{decode_batch_f64, decode_batch_i64};

/// CPU特性检测：检查当前CPU是否支持AVX2
/// 在不支持AVX2的CPU上，SIMD代码会导致非法指令错误。
/// 虽然batch_decode.rs有运行时检测，但测试仍应验证环境兼容性。
fn check_avx2_support() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        std::arch::is_x86_feature_detected!("avx2")
    }

    #[cfg(not(target_arch = "x86_64"))]
    {
        false
    }
}

/// SIMD测试运行前检查，确保CPU支持或提供明确警告
fn ensure_simd_compatibility() {
    if !check_avx2_support() {
        eprintln!("⚠️  警告: 当前CPU不支持AVX2 SIMD指令");
        eprintln!("   测试将使用标量回退路径，这是正常行为");
        eprintln!("   如需SIMD性能，请使用支持AVX2的CPU运行测试");
    }
}

// ════════════════════════════════════════════════════════
// 辅助：编码 f64 → u64（与 encoding.rs 公式一致）
// ════════════════════════════════════════════════════════

/// 对 f64 做 total-order 编码（与 encoding.rs 中 encode_value_to_bytes 一致）
fn encode_f64_to_u64(f: f64) -> u64 {
    let bits = f.to_bits();
    bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63))
}

/// 对 i64 做 total-order 编码（翻转符号位）
fn encode_i64_to_u64(v: i64) -> u64 {
    (v as u64) ^ 0x8000000000000000
}

/// 将一组 f64 编码为字节序列
fn encode_f64_batch(values: &[f64]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 8);
    for &v in values {
        bytes.extend_from_slice(&encode_f64_to_u64(v).to_le_bytes());
    }
    bytes
}

/// 将一组 i64 编码为字节序列
fn encode_i64_batch(values: &[i64]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 8);
    for &v in values {
        bytes.extend_from_slice(&encode_i64_to_u64(v).to_le_bytes());
    }
    bytes
}

// ════════════════════════════════════════════════════════
// decode_batch_i64
// ════════════════════════════════════════════════════════

/// 测试开始前检查CPU兼容性，提供明确的环境信息
#[test]
fn check_simd_compatibility_before_tests() {
    ensure_simd_compatibility();
    // 测试标量回退路径在任何CPU上都应该工作
    let test_data = vec![1i64, 2, 3];
    let bytes = encode_i64_batch(&test_data);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, test_data, "标量回退路径验证失败");
}

/// 解码空字节 → 空结果
#[test]
fn batch_i64_empty_bytes_returns_empty() {
    let mut results = Vec::new();
    decode_batch_i64(&[], &mut results);
    assert!(results.is_empty());
}

/// 解码单个正值
#[test]
fn batch_i64_single_positive_roundtrips() {
    let original = vec![42i64];
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码单个负值
#[test]
fn batch_i64_single_negative_roundtrips() {
    let original = vec![-123_456_789i64];
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码零值
#[test]
fn batch_i64_zero_roundtrips() {
    let original = vec![0i64];
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码 i64 边界值（MIN / MAX）
#[test]
fn batch_i64_boundary_values_roundtrip() {
    let original = vec![i64::MIN, 0, i64::MAX];
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码混合正负值序列
#[test]
fn batch_i64_mixed_signs_roundtrip() {
    let original: Vec<i64> = vec![-3, -2, -1, 0, 1, 2, 3];
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码大批量值（触发 SIMD 的多批处理路径）
#[test]
fn batch_i64_large_batch_roundtrips() {
    let original: Vec<i64> = (-500..500).collect();
    let bytes = encode_i64_batch(&original);
    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码截断字节（不到 8 字节）→ 静默忽略
#[test]
fn batch_i64_truncated_bytes_ignored() {
    let mut results = Vec::new();
    decode_batch_i64(&[0x00, 0x00, 0x00], &mut results);
    assert!(results.is_empty(), "不足 8 字节应被忽略");
}

/// 解码含尾部截断字节的长序列（最后一组不足 8 字节忽略）
#[test]
fn batch_i64_ignores_trailing_partial() {
    let original = vec![100i64, 200i64];
    let mut bytes = encode_i64_batch(&original);
    bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF]); // 3 字节尾部截断

    let mut results = Vec::new();
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original, "尾部不足 8 字节应被忽略");
}

/// 对已有元素的 Vec 调用 → 先 clear 再填充
#[test]
fn batch_i64_clears_existing_content() {
    let original = vec![7i64];
    let bytes = encode_i64_batch(&original);
    let mut results = vec![999i64, 888i64]; // 已有垃圾数据
    decode_batch_i64(&bytes, &mut results);
    assert_eq!(results, original, "decode 前应 clear 旧数据");
}

// ════════════════════════════════════════════════════════
// decode_batch_f64
// ════════════════════════════════════════════════════════

/// 解码空字节 → 空结果
#[test]
fn batch_f64_empty_bytes_returns_empty() {
    let mut results = Vec::new();
    decode_batch_f64(&[], &mut results);
    assert!(results.is_empty());
}

/// 解码单个正值 f64
#[test]
fn batch_f64_positive_roundtrips() {
    for &v in &[0.0, 1.0, std::f64::consts::E, 1e-100, 1e100] {
        let original = vec![v];
        let bytes = encode_f64_batch(&original);
        let mut results = Vec::new();
        decode_batch_f64(&bytes, &mut results);
        assert_eq!(results, original, "roundtrip failed for {}", v);
    }
}

/// 解码单个负值 f64
#[test]
fn batch_f64_negative_roundtrips() {
    for &v in &[-0.0, -1.0, -std::f64::consts::E, -1e-100, -1e100] {
        let original = vec![v];
        let bytes = encode_f64_batch(&original);
        let mut results = Vec::new();
        decode_batch_f64(&bytes, &mut results);
        assert_eq!(results, original, "roundtrip failed for {}", v);
    }
}

/// 解码 f64 特殊值（Inf / -Inf / MAX / MIN）
#[test]
fn batch_f64_special_values_roundtrip() {
    for &v in &[f64::INFINITY, f64::NEG_INFINITY, f64::MAX, f64::MIN] {
        let original = vec![v];
        let bytes = encode_f64_batch(&original);
        let mut results = Vec::new();
        decode_batch_f64(&bytes, &mut results);
        assert_eq!(results, original, "roundtrip failed for {}", v);
    }
}

/// 解码 f64 NaN（位模式一致性）
#[test]
fn batch_f64_nan_preserves_bit_pattern() {
    let original = vec![f64::NAN];
    let bytes = encode_f64_batch(&original);
    let mut results = Vec::new();
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results.len(), 1);
    assert!(results[0].is_nan(), "NaN 往返后仍应是 NaN");
    assert_eq!(results[0].to_bits(), f64::NAN.to_bits(), "NaN 位模式应一致");
}

/// 解码混合正负零 f64
#[test]
fn batch_f64_positive_and_negative_zero_roundtrip() {
    let original = vec![0.0f64, -0.0f64];
    let bytes = encode_f64_batch(&original);
    let mut results = Vec::new();
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].to_bits(), 0.0f64.to_bits());
    assert_eq!(results[1].to_bits(), (-0.0f64).to_bits());
}

/// 解码大批量 f64（触发多批 SIMD 处理）
#[test]
fn batch_f64_large_batch_roundtrips() {
    let original: Vec<f64> = (-200..200).map(|i| i as f64 * 0.5).collect();
    let bytes = encode_f64_batch(&original);
    let mut results = Vec::new();
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// 解码截断字节（不到 8 字节）→ 静默忽略
#[test]
fn batch_f64_truncated_bytes_ignored() {
    let mut results = Vec::new();
    decode_batch_f64(&[0x00, 0x00, 0x00], &mut results);
    assert!(results.is_empty());
}

/// 解码含尾部截断字节的长序列
#[test]
fn batch_f64_ignores_trailing_partial() {
    let original = vec![1.5f64, 2.5f64];
    let mut bytes = encode_f64_batch(&original);
    bytes.extend_from_slice(&[0xFF, 0xFF]); // 2 字节尾部截断

    let mut results = Vec::new();
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results, original);
}

/// f64 clear 旧数据
#[test]
fn batch_f64_clears_existing_content() {
    let original = vec![1.0f64];
    let bytes = encode_f64_batch(&original);
    let mut results = vec![999.0, 888.0];
    decode_batch_f64(&bytes, &mut results);
    assert_eq!(results, original);
}

// ════════════════════════════════════════════════════════
// 交叉验证：encode → decode 往返（通过 CompactValue 公共 API）
// ════════════════════════════════════════════════════════

use pks_db::storage::binary_codec::encode_value_to_bytes;
use pks_db::storage::pks_backend::CompactValue;

/// i64：encode_value_to_bytes → 提取 f64 字节 → decode_batch_i64 往返
#[test]
fn cross_validate_i64_batch_decode() {
    let values: Vec<i64> = vec![-100, -1, 0, 1, 100];
    // 用公共 API 编码每个值，串联成 batch
    let mut batch_bytes = Vec::new();
    for &v in &values {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::I64(v), &mut buf);
        // 跳过 tag 字节 (0x02)，取 8 字节数据
        batch_bytes.extend_from_slice(&buf[1..9]);
    }

    let mut results = Vec::new();
    decode_batch_i64(&batch_bytes, &mut results);
    assert_eq!(results, values);
}

/// f64：encode_value_to_bytes → 提取 f64 字节 → decode_batch_f64 往返
#[test]
fn cross_validate_f64_batch_decode() {
    let values: Vec<f64> = vec![-1.0, -0.0, 0.0, 1.0, std::f64::consts::PI];
    let mut batch_bytes = Vec::new();
    for &v in &values {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::F64(v), &mut buf);
        // 跳过 tag 字节 (0x04)，取 8 字节数据
        batch_bytes.extend_from_slice(&buf[1..9]);
    }

    let mut results = Vec::new();
    decode_batch_f64(&batch_bytes, &mut results);

    assert_eq!(results.len(), values.len());
    for (i, (&expected, &actual)) in values.iter().zip(results.iter()).enumerate() {
        if expected.is_nan() {
            assert!(actual.is_nan(), "index {i}: expected NaN");
        } else {
            assert_eq!(actual, expected, "index {i}: roundtrip mismatch");
        }
    }
}
