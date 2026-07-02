//! BugHunt-18: storage/binary_codec/batch_decode.rs 边界/异常测试
//!
//! 目标：验证批量 i64/f64 解码在边界输入下的行为，重点验证：
//!   - 编码-解码往返一致性（XOR 编码保持排序语义）
//!   - 边界值：i64::MIN/MAX/0/-1，f64 NaN/Inf/-0.0
//!   - 尾部不足 8 字节的处理（chunks_exact 静默丢弃）
//! 遵循铁律 17：AAA 三段式 + 精确断言。

use pks_db::storage::binary_codec::{decode_batch_f64, decode_batch_i64, encode_i64_ordered};
use rstest::rstest;

// ═══════════════════════════════════════════════════════════════
// i64 编码-解码往返
// ═══════════════════════════════════════════════════════════════

/// 将 i64 数组编码为保持排序语义的字节序列（与 encode_i64_ordered 一致）
fn encode_i64_batch(values: &[i64]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(values.len() * 8);
    for &v in values {
        buf.extend_from_slice(&encode_i64_ordered(v).to_le_bytes());
    }
    buf
}

#[rstest]
#[case(vec![])]
#[case(vec![0i64])]
#[case(vec![1, 2, 3, 4, 5])]
#[case(vec![-1, -2, -3])]
#[case(vec![i64::MIN])]
#[case(vec![i64::MAX])]
#[case(vec![i64::MIN, -1, 0, 1, i64::MAX])]
#[case(vec![0; 100])]
fn decode_batch_i64_roundtrip(#[case] values: Vec<i64>) {
    let encoded = encode_i64_batch(&values);
    let mut decoded = Vec::new();
    decode_batch_i64(&encoded, &mut decoded);
    assert_eq!(decoded, values, "i64 编码-解码往返应保持一致");
}

#[test]
fn decode_batch_i64_empty_input() {
    let mut result = Vec::new();
    decode_batch_i64(&[], &mut result);
    assert!(result.is_empty(), "空输入应返回空结果");
}

#[test]
fn decode_batch_i64_clears_existing_results() {
    let mut result = vec![999i64; 10];
    let encoded = encode_i64_batch(&[1, 2, 3]);
    decode_batch_i64(&encoded, &mut result);
    assert_eq!(result, vec![1, 2, 3], "应清空已有结果再填充");
}

// ═══════════════════════════════════════════════════════════════
// i64 排序语义不变量
// ═══════════════════════════════════════════════════════════════

#[test]
fn encode_i64_ordered_preserves_sort_semantics() {
    // 负数 < 0 < 正数 在编码后的 u64 比较中应保持
    let values = [i64::MIN, -100, -1, 0, 1, 100, i64::MAX];
    let encoded: Vec<u64> = values.iter().map(|&v| encode_i64_ordered(v)).collect();
    // 编码后的 u64 应单调递增
    for i in 1..encoded.len() {
        assert!(
            encoded[i] > encoded[i - 1],
            "i64 排序语义在编码后应保持：{} 应大于 {}",
            values[i],
            values[i - 1]
        );
    }
}

#[test]
fn encode_i64_min_max_boundaries() {
    assert_eq!(
        encode_i64_ordered(i64::MIN),
        0,
        "i64::MIN 应编码为 0（最小无符号值）"
    );
    assert_eq!(
        encode_i64_ordered(i64::MAX),
        u64::MAX,
        "i64::MAX 应编码为 u64::MAX（最大无符号值）"
    );
    assert_eq!(
        encode_i64_ordered(0),
        0x8000000000000000,
        "0 应编码为 0x8000...（中点）"
    );
}

// ═══════════════════════════════════════════════════════════════
// 尾部不足 8 字节：chunks_exact 静默丢弃
// ═══════════════════════════════════════════════════════════════

#[test]
fn decode_batch_i64_trailing_bytes_silently_dropped() {
    // 2 个完整 i64 (16 字节) + 3 字节尾部
    let mut encoded = encode_i64_batch(&[42, -7]);
    encoded.extend_from_slice(&[0xFF, 0xFF, 0xFF]); // 尾部不足 8 字节
    let mut decoded = Vec::new();
    decode_batch_i64(&encoded, &mut decoded);
    // chunks_exact(8) 静默丢弃尾部 3 字节
    assert_eq!(
        decoded,
        vec![42, -7],
        "尾部不足 8 字节应被静默丢弃，仅解码完整块"
    );
}

#[test]
fn decode_batch_i64_single_byte_input() {
    let mut decoded = Vec::new();
    decode_batch_i64(&[0x80], &mut decoded);
    assert!(decoded.is_empty(), "单字节不足一个块，应返回空");
}

// ═══════════════════════════════════════════════════════════════
// f64 编码-解码往返
// ═══════════════════════════════════════════════════════════════

/// 将 f64 数组编码为符号翻转排序语义的字节序列
/// 编码公式（与 encode_value_to_bytes F64 路径 + decode_batch_f64 互逆）：
///   signed_bits = bits ^ (((bits >> 63) * 0xFFFF...F) | (1u64 << 63))
fn encode_f64_batch(values: &[f64]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(values.len() * 8);
    for &v in values {
        let bits = v.to_bits();
        let signed_bits = bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63));
        buf.extend_from_slice(&signed_bits.to_le_bytes());
    }
    buf
}

#[rstest]
#[case(vec![])]
#[case(vec![0.0f64])]
#[case(vec![-0.0f64])]
#[case(vec![1.5, -2.25, 3.14159])]
#[case(vec![f64::INFINITY])]
#[case(vec![f64::NEG_INFINITY])]
#[case(vec![f64::MIN_POSITIVE])]
#[case(vec![f64::MAX])]
#[case(vec![f64::MIN])]
fn decode_batch_f64_roundtrip(#[case] values: Vec<f64>) {
    let encoded = encode_f64_batch(&values);
    let mut decoded = Vec::new();
    decode_batch_f64(&encoded, &mut decoded);
    assert_eq!(decoded.len(), values.len(), "f64 往返长度应一致");
    for (got, want) in decoded.iter().zip(&values) {
        assert!(
            got.to_bits() == want.to_bits(),
            "f64 往返应位级一致：got {:?} (bits={:#x}) want {:?} (bits={:#x})",
            got,
            got.to_bits(),
            want,
            want.to_bits()
        );
    }
}

#[test]
fn decode_batch_f64_nan_roundtrip_preserves_bits() {
    let nan = f64::from_bits(0x7FF8000000000001); // quiet NaN
    let encoded = encode_f64_batch(&[nan]);
    let mut decoded = Vec::new();
    decode_batch_f64(&encoded, &mut decoded);
    assert_eq!(decoded.len(), 1);
    assert_eq!(
        decoded[0].to_bits(),
        nan.to_bits(),
        "NaN 位模式应往返保持"
    );
}

#[test]
fn decode_batch_f64_clears_existing_results() {
    let mut result = vec![99.9f64; 5];
    let encoded = encode_f64_batch(&[1.0, 2.0]);
    decode_batch_f64(&encoded, &mut result);
    assert_eq!(result, vec![1.0, 2.0]);
}

// ═══════════════════════════════════════════════════════════════
// f64 排序语义不变量
// ═══════════════════════════════════════════════════════════════

#[test]
fn encode_f64_preserves_total_order() {
    // IEEE 754 total order: -Inf < ... < -0.0 < +0.0 < ... < +Inf < NaN
    let values = [
        f64::NEG_INFINITY,
        -1.0,
        -f64::MIN_POSITIVE,
        -0.0,
        0.0,
        f64::MIN_POSITIVE,
        1.0,
        f64::INFINITY,
    ];
    let encoded: Vec<u64> = values
        .iter()
        .map(|&v| {
            let bits = v.to_bits();
            bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63))
        })
        .collect();
    for i in 1..encoded.len() {
        assert!(
            encoded[i] > encoded[i - 1],
            "f64 total order 应在编码后保持：{:?} 应在 {:?} 之后",
            values[i],
            values[i - 1]
        );
    }
}

#[test]
fn decode_batch_f64_trailing_bytes_dropped() {
    let mut encoded = encode_f64_batch(&[1.0, 2.0]);
    encoded.extend_from_slice(&[0u8; 5]); // 尾部 5 字节
    let mut decoded = Vec::new();
    decode_batch_f64(&encoded, &mut decoded);
    assert_eq!(decoded, vec![1.0, 2.0], "尾部不足 8 字节应被丢弃");
}

// ═══════════════════════════════════════════════════════════════
// 大批量验证
// ═══════════════════════════════════════════════════════════════

#[test]
fn decode_batch_i64_large_batch_consistency() {
    let values: Vec<i64> = (0..1000).map(|i| i * 123 - 500000).collect();
    let encoded = encode_i64_batch(&values);
    let mut decoded = Vec::new();
    decode_batch_i64(&encoded, &mut decoded);
    assert_eq!(decoded, values, "1000 个 i64 批量解码应保持一致");
}
