//! BugHunt-04：src/storage/vector/id_compression/bitpack.rs 边界/异常值测试
//!
//! 目标：bits_per_value 极端值、移位溢出、跨 word 边界、异常参数不 panic。
use crate::storage::vector::id_compression::bitpack::{bitpack, bitunpack};

#[test]
fn bitpack_zero_bits_returns_empty() {
    assert!(bitpack(&[42u64; 10], 0).is_empty());
}

#[test]
fn bitunpack_zero_bits_with_large_count_returns_zeros() {
    let result = bitunpack(&[1, 2, 3], 0, 1000);
    assert_eq!(result.len(), 1000);
    assert!(result.iter().all(|&v| v == 0));
}

#[test]
fn bitunpack_empty_packed_returns_zeros() {
    let result = bitunpack(&[], 64, 10);
    assert_eq!(result.len(), 10);
    assert!(result.iter().all(|&v| v == 0));
}

#[test]
fn bitpack_unpack_64_bits_roundtrip_preserves_all_values() {
    let values = vec![0, u64::MAX, 1, 18446744073709551615, 42];
    let packed = bitpack(&values, 64);
    assert_eq!(packed.len(), values.len(), "64 位每个值占一个 word");
    let unpacked = bitunpack(&packed, 64, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_unpack_63_bits_high_value_preserved() {
    let values = vec![(1u64 << 63) - 1, 0, 1, (1u64 << 62) + 12345];
    let packed = bitpack(&values, 63);
    let unpacked = bitunpack(&packed, 63, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_unpack_1_bit_roundtrip() {
    let values = vec![0, 1, 0, 1, 0, 1];
    let packed = bitpack(&values, 1);
    let unpacked = bitunpack(&packed, 1, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_cross_word_exact_63_bit_offset() {
    // 第 0 个值占位 [0..63]，第 1 个值从位 63 开始跨 word。
    let values = vec![1u64 << 62, u64::MAX];
    let packed = bitpack(&values, 63);
    let unpacked = bitunpack(&packed, 63, 2);
    assert_eq!(unpacked[0], 1u64 << 62);
    assert_eq!(unpacked[1], (1u64 << 63) - 1);
}

#[test]
fn bitunpack_count_larger_than_packed_capacity_pads_zero() {
    let packed = bitpack(&[1, 2, 3], 8);
    let unpacked = bitunpack(&packed, 8, 6);
    assert_eq!(&unpacked[..3], &[1, 2, 3]);
    assert_eq!(&unpacked[3..], &[0, 0, 0]);
}

#[test]
fn bitpack_many_values_does_not_panic() {
    let values: Vec<u64> = (0..10000).collect();
    let packed = bitpack(&values, 16);
    let unpacked = bitunpack(&packed, 16, 10000);
    assert_eq!(unpacked.len(), 10000);
    assert_eq!(unpacked[0], 0);
    assert_eq!(unpacked[9999], 9999);
}

#[test]
fn bitpack_roundtrip_invariant_for_various_valid_bit_widths() {
    for bits in [1u8, 2, 3, 4, 8, 12, 16, 24, 32, 48, 64] {
        let values: Vec<u64> = (0..50).collect();
        let packed = bitpack(&values, bits);
        let unpacked = bitunpack(&packed, bits, values.len());
        if bits < 64 {
            let mask = (1u64 << bits) - 1;
            for i in 0..values.len() {
                assert_eq!(
                    unpacked[i],
                    values[i] & mask,
                    "bits={bits} 往返不变量在索引 {i} 处失败"
                );
            }
        } else {
            assert_eq!(unpacked, values, "bits={bits} 完整往返应精确相等");
        }
    }
}

#[test]
fn bitpack_bits_per_value_above_64_must_not_panic() {
    // BUG-A：当前实现会在 debug 模式触发 `v >> 64` panic。
    // 对 u64 值而言 bits_per_value > 64 没有额外信息，应按 64 位安全处理或拒绝式安全返回。
    let result = std::panic::catch_unwind(|| bitpack(&[u64::MAX], 65));
    assert!(result.is_ok(), "bits_per_value=65 不应因移位 64 位而 panic");
}

#[test]
fn bitunpack_bits_per_value_above_64_must_not_panic() {
    // BUG-B：当前实现会在 debug 模式触发 `1u64 << 64` panic。
    let result = std::panic::catch_unwind(|| bitunpack(&[u64::MAX; 3], 128, 1));
    assert!(
        result.is_ok(),
        "bits_per_value=128 不应因 low_mask 移位 64 位而 panic"
    );
}

#[test]
fn bitpack_unpack_above_64_treats_width_as_full_u64() {
    let values = vec![0, u64::MAX, 42];
    let packed = bitpack(&values, 65);
    let unpacked = bitunpack(&packed, 65, values.len());
    assert_eq!(
        unpacked, values,
        "bits_per_value>64 对 u64 应等价于 64 位完整存储"
    );
}
