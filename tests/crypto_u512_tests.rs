//! U512（512-bit 定长无符号整数）覆盖率测试。
//!
//! 覆盖 src/crypto/big_int/u512.rs 的全部 public API 及所有分支：
//! ZERO/ONE 常量、from_u256、is_zero、add、sub、from_bytes_be（含错误路径）、
//! to_bytes_be、bit（含越界分支）、bit_len（含全零分支）、mul_wide、compare、Debug。
//!
//! 铁律 17：AAA 三段式 + 精确断言 + proptest 不变量。

use std::cmp::Ordering;

use pks_db::crypto::big_int::{U256, U512};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// 辅助：从 8 个 u64 直接构造 U512（小端序）
// ---------------------------------------------------------------------------
fn u512_from_words(w: [u64; 8]) -> U512 {
    U512 { words: w }
}

/// U512 全 1（2^512 - 1）
const MAX_VAL: U512 = U512 {
    words: [u64::MAX; 8],
};

// ===========================================================================
// 常量 ZERO / ONE
// ===========================================================================

#[test]
fn zero_is_all_zero_words() {
    // Assert — ZERO 的 8 个 word 全为 0
    assert_eq!(U512::ZERO.words, [0u64; 8]);
}

#[test]
fn one_has_lsb_set_only() {
    // Assert — ONE = words[0]=1, 其余为 0
    assert_eq!(U512::ONE.words, [1, 0, 0, 0, 0, 0, 0, 0]);
}

#[test]
fn zero_and_one_are_distinct() {
    // Assert
    assert_ne!(U512::ZERO, U512::ONE);
}

// ===========================================================================
// is_zero
// ===========================================================================

#[test]
fn is_zero_true_for_zero() {
    // Assert
    assert!(U512::ZERO.is_zero());
}

#[test]
fn is_zero_false_for_one() {
    // Assert
    assert!(!U512::ONE.is_zero());
}

#[test]
fn is_zero_false_for_high_word_value() {
    // Arrange — 仅高位 word 非零
    let v = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1]);

    // Assert
    assert!(!v.is_zero());
}

// ===========================================================================
// from_u256
// ===========================================================================

#[test]
fn from_u256_places_lo_in_low_words() {
    // Arrange
    let lo = U256::new(0xA, 0xB, 0xC, 0xD);
    let hi = U256::ZERO;

    // Act
    let v = U512::from_u256(hi, lo);

    // Assert — lo 占 words[0..4]
    assert_eq!(v.words[0], 0xA);
    assert_eq!(v.words[1], 0xB);
    assert_eq!(v.words[2], 0xC);
    assert_eq!(v.words[3], 0xD);
    assert_eq!(v.words[4..8], [0u64; 4]);
}

#[test]
fn from_u256_places_hi_in_high_words() {
    // Arrange
    let lo = U256::ZERO;
    let hi = U256::new(0x1, 0x2, 0x3, 0x4);

    // Act
    let v = U512::from_u256(hi, lo);

    // Assert — hi 占 words[4..8]
    assert_eq!(v.words[0..4], [0u64; 4]);
    assert_eq!(v.words[4], 0x1);
    assert_eq!(v.words[5], 0x2);
    assert_eq!(v.words[6], 0x3);
    assert_eq!(v.words[7], 0x4);
}

#[test]
fn from_u256_both_nonzero_full_placement() {
    // Arrange
    let lo = U256::new(1, 2, 3, 4);
    let hi = U256::new(5, 6, 7, 8);

    // Act
    let v = U512::from_u256(hi, lo);

    // Assert
    assert_eq!(v.words, [1, 2, 3, 4, 5, 6, 7, 8]);
}

// ===========================================================================
// add（mod 2^512）
// ===========================================================================

#[test]
fn add_no_carry_within_word() {
    // Arrange
    let a = u512_from_words([1, 0, 0, 0, 0, 0, 0, 0]);
    let b = u512_from_words([2, 0, 0, 0, 0, 0, 0, 0]);

    // Act
    let r = a.add(&b);

    // Assert
    assert_eq!(r.words[0], 3);
    assert_eq!(r.words[1..8], [0u64; 7]);
}

#[test]
fn add_generates_carry_between_words() {
    // Arrange — words[0] 溢出产生进位到 words[1]
    let a = u512_from_words([u64::MAX, 0, 0, 0, 0, 0, 0, 0]);
    let b = u512_from_words([1, 0, 0, 0, 0, 0, 0, 0]);

    // Act
    let r = a.add(&b);

    // Assert
    assert_eq!(r.words[0], 0);
    assert_eq!(r.words[1], 1);
}

#[test]
fn add_max_plus_one_wraps_to_zero() {
    // Arrange — MAX + 1 = 0（mod 2^512）
    let one = U512::ONE;

    // Act
    let r = MAX_VAL.add(&one);

    // Assert
    assert!(r.is_zero());
}

#[test]
fn add_is_commutative() {
    // Arrange
    let a = u512_from_words([0x1234, 0x5678, 0x9abc, 0xdef0, 1, 2, 3, 4]);
    let b = u512_from_words([0x1111, 0x2222, 0x3333, 0x4444, 5, 6, 7, 8]);

    // Act
    let ab = a.add(&b);
    let ba = b.add(&a);

    // Assert
    assert_eq!(ab, ba);
}

#[test]
fn add_zero_is_identity() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);

    // Act
    let r = a.add(&U512::ZERO);

    // Assert
    assert_eq!(r, a);
}

#[test]
fn add_chain_carry_across_multiple_words() {
    // Arrange — 全 MAX + 1 进位传播到最后溢出
    let a = MAX_VAL;

    // Act
    let r = a.add(&a);

    // Assert — (2^512 - 1) * 2 = 2^513 - 2 ≡ -2 mod 2^512 = MAX - 1
    let expected = u512_from_words([
        u64::MAX - 1,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
    ]);
    assert_eq!(r, expected);
}

// ===========================================================================
// sub（mod 2^512，假设 self >= other）
// ===========================================================================

#[test]
fn sub_no_borrow() {
    // Arrange
    let a = u512_from_words([10, 0, 0, 0, 0, 0, 0, 0]);
    let b = u512_from_words([3, 0, 0, 0, 0, 0, 0, 0]);

    // Act
    let r = a.sub(&b);

    // Assert
    assert_eq!(r.words[0], 7);
    assert_eq!(r.words[1..8], [0u64; 7]);
}

#[test]
fn sub_equal_yields_zero() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);

    // Act
    let r = a.sub(&a);

    // Assert
    assert!(r.is_zero());
}

#[test]
fn sub_triggers_borrow_branch() {
    // Arrange — words[0] 借位：0 - 1 需从 words[1] 借
    let a = u512_from_words([0, 1, 0, 0, 0, 0, 0, 0]);
    let b = u512_from_words([1, 0, 0, 0, 0, 0, 0, 0]);

    // Act
    let r = a.sub(&b);

    // Assert — 结果 = 2^512(高位的1) + 0 - 1 在低 128 位上 = (2^64 - 1, 0)
    assert_eq!(r.words[0], u64::MAX);
    assert_eq!(r.words[1], 0);
}

#[test]
fn sub_borrow_propagates_through_chain() {
    // Arrange — 连续借位：[0,0,0,...,1] - [1,0,...,0]
    let a = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1]);
    let b = U512::ONE;

    // Act
    let r = a.sub(&b);

    // Assert — 中间所有 word 借位变 MAX，最高位 1→0
    assert_eq!(r.words[0], u64::MAX);
    assert_eq!(r.words[1], u64::MAX);
    assert_eq!(r.words[2], u64::MAX);
    assert_eq!(r.words[3], u64::MAX);
    assert_eq!(r.words[4], u64::MAX);
    assert_eq!(r.words[5], u64::MAX);
    assert_eq!(r.words[6], u64::MAX);
    assert_eq!(r.words[7], 0);
}

#[test]
fn sub_zero_is_identity() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);

    // Act
    let r = a.sub(&U512::ZERO);

    // Assert
    assert_eq!(r, a);
}

// ===========================================================================
// from_bytes_be
// ===========================================================================

#[test]
fn from_bytes_be_single_byte_one() {
    // Arrange
    let bytes = [0x01u8];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("解析单字节应成功");

    // Assert
    assert_eq!(v, U512::ONE);
}

#[test]
fn from_bytes_be_empty_slice_is_zero() {
    // Arrange — 空切片合法（全零填充）
    let bytes: [u8; 0] = [];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("空切片应解析为零");

    // Assert
    assert!(v.is_zero());
}

#[test]
fn from_bytes_be_full_64_bytes() {
    // Arrange — 64 字节全 0xFF = MAX
    let bytes = [0xFFu8; 64];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("64 字节应解析成功");

    // Assert
    assert_eq!(v, MAX_VAL);
}

/// 32 字节输入：数据位于低 256 位（words[0..4]），高 256 位（words[4..8]）补零。
/// from_bytes_be 前补零对齐到 64 字节，数据占据低位。
#[test]
fn from_bytes_be_32_bytes_high_word_only() {
    // Arrange — 32 字节 [0xFF;32] → 低 256 位全 1，高 256 位全 0
    let bytes = [0xFFu8; 32];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("32 字节应解析成功");

    // Assert — words[0..4]=MAX（低 256 位），words[4..8]=0（高 256 位）
    assert_eq!(v.words[0..4], [u64::MAX; 4]);
    assert_eq!(v.words[4..8], [0u64; 4]);
}

#[test]
fn from_bytes_be_rejects_overlong_input() {
    // Arrange — 65 字节超过 64 上限
    let bytes = [0u8; 65];

    // Act
    let res = U512::from_bytes_be(&bytes);

    // Assert — 返回 ValidationError
    assert!(res.is_err(), "超过 64 字节应返回错误");
    let msg = format!("{}", res.unwrap_err());
    assert!(
        msg.contains("64") || msg.contains("too long"),
        "错误信息应提示长度限制，实际: {msg}"
    );
}

#[test]
fn from_bytes_be_eight_byte_value() {
    // Arrange — 8 字节大端 0x0102030405060708
    let bytes = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("8 字节应解析成功");

    // Assert — 落入 words[0]
    assert_eq!(v.words[0], 0x0102030405060708);
    assert_eq!(v.words[1..8], [0u64; 7]);
}

// ===========================================================================
// to_bytes_be
// ===========================================================================

#[test]
fn to_bytes_be_zero_is_all_zero() {
    // Act
    let bytes = U512::ZERO.to_bytes_be();

    // Assert
    assert_eq!(bytes, [0u8; 64]);
}

#[test]
fn to_bytes_be_one_has_lsb_last() {
    // Act
    let bytes = U512::ONE.to_bytes_be();

    // Assert — 大端序，最低字节在末尾
    assert_eq!(bytes[63], 1);
    assert_eq!(bytes[0..63], [0u8; 63][..]);
}

#[test]
fn to_bytes_be_max_is_all_ff() {
    // Act
    let bytes = MAX_VAL.to_bytes_be();

    // Assert
    assert_eq!(bytes, [0xFFu8; 64]);
}

#[test]
fn to_bytes_be_from_bytes_be_roundtrip() {
    // Arrange
    let original = u512_from_words([0x1122334455667788, 0x99AA, 0, 1, 2, 3, 4, 0xDEADBEEF]);

    // Act
    let bytes = original.to_bytes_be();
    let restored = U512::from_bytes_be(&bytes).expect("roundtrip 应成功");

    // Assert
    assert_eq!(restored, original);
}

// ===========================================================================
// bit（位查询，越界返回 false）
// ===========================================================================

#[test]
fn bit_zero_of_one_is_true() {
    // Assert — bit 0 = 最低位
    assert!(U512::ONE.bit(0));
}

#[test]
fn bit_one_of_one_is_false() {
    // Assert
    assert!(!U512::ONE.bit(1));
}

#[test]
fn bit_within_word_zero_correct() {
    // Arrange — words[0] = 0b1010 = 10
    let v = u512_from_words([0b1010, 0, 0, 0, 0, 0, 0, 0]);

    // Assert — bit 1 = 1, bit 3 = 1, bit 0/2 = 0
    assert!(v.bit(1));
    assert!(v.bit(3));
    assert!(!v.bit(0));
    assert!(!v.bit(2));
}

#[test]
fn bit_high_word_index_seven() {
    // Arrange — words[7] 第 0 位
    let v = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1]);

    // Assert — words[7] 起始位 = 7*64 = 448
    assert!(v.bit(448));
    assert!(!v.bit(447));
}

#[test]
fn bit_at_511_is_highest() {
    // Arrange — words[7] 最高位
    let v = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1u64 << 63]);

    // Assert — bit 511 = words[7] 的第 63 位
    assert!(v.bit(511));
}

#[test]
fn bit_out_of_range_512_returns_false() {
    // Arrange
    let v = MAX_VAL;

    // Assert — i >= 512 返回 false
    assert!(!v.bit(512));
}

#[test]
fn bit_far_out_of_range_returns_false() {
    // Assert
    assert!(!MAX_VAL.bit(1000));
}

#[test]
fn bit_zero_value_all_false() {
    // Assert — 零值所有位为 0
    for i in [0u32, 1, 64, 128, 256, 384, 448, 511] {
        assert!(!U512::ZERO.bit(i), "bit {i} 应为 false");
    }
}

// ===========================================================================
// bit_len（有效位数）
// ===========================================================================

#[test]
fn bit_len_zero_is_zero() {
    // Assert
    assert_eq!(U512::ZERO.bit_len(), 0);
}

#[test]
fn bit_len_one_is_one() {
    // Assert
    assert_eq!(U512::ONE.bit_len(), 1);
}

#[test]
fn bit_len_word_zero_high_bit() {
    // Arrange — words[0] = 1<<5
    let v = u512_from_words([1u64 << 5, 0, 0, 0, 0, 0, 0, 0]);

    // Assert — bit_len = 6
    assert_eq!(v.bit_len(), 6);
}

#[test]
fn bit_len_spanning_to_high_word() {
    // Arrange — words[7] = 1，最高有效位在 word 7 的第 0 位 = 448 + 1 = 449
    let v = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1]);

    // Assert
    assert_eq!(v.bit_len(), 449);
}

#[test]
fn bit_len_max_is_512() {
    // Assert
    assert_eq!(MAX_VAL.bit_len(), 512);
}

#[test]
fn bit_len_highest_bit_in_word_seven() {
    // Arrange — words[7] 最高位 = bit 511
    let v = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1u64 << 63]);

    // Assert
    assert_eq!(v.bit_len(), 512);
}

// ===========================================================================
// mul_wide（512x512 → 1024-bit，返回 (hi, lo)）
// ===========================================================================

#[test]
fn mul_wide_one_times_one() {
    // Act
    let (hi, lo) = U512::ONE.mul_wide(&U512::ONE);

    // Assert — 1*1 = 1，结果在低位
    assert_eq!(lo, U512::ONE);
    assert!(hi.is_zero());
}

#[test]
fn mul_wide_zero_times_any() {
    // Arrange
    let a = u512_from_words([0x1234, 0x5678, 0, 0, 0, 0, 0, 0]);

    // Act
    let (hi, lo) = U512::ZERO.mul_wide(&a);

    // Assert
    assert!(hi.is_zero());
    assert!(lo.is_zero());
}

#[test]
fn mul_wide_any_times_zero() {
    // Arrange
    let a = u512_from_words([0x1234, 0x5678, 0, 0, 0, 0, 0, 0]);

    // Act
    let (hi, lo) = a.mul_wide(&U512::ZERO);

    // Assert
    assert!(hi.is_zero());
    assert!(lo.is_zero());
}

#[test]
fn mul_wide_power_of_256_carry_into_hi() {
    // Arrange — self = 2^256（words[4]=1），other = 2^256
    // 乘积 = 2^512，落在结果数组的 index 8 = hi.words[0]
    let a = u512_from_words([0, 0, 0, 0, 1, 0, 0, 0]);

    // Act
    let (hi, lo) = a.mul_wide(&a);

    // Assert — 2^512 → hi = ONE, lo = ZERO
    assert_eq!(hi, U512::ONE);
    assert!(lo.is_zero());
}

#[test]
fn mul_wide_simple_u64_product() {
    // Arrange — 3 * 5 = 15
    let a = u512_from_words([3, 0, 0, 0, 0, 0, 0, 0]);
    let b = u512_from_words([5, 0, 0, 0, 0, 0, 0, 0]);

    // Act
    let (hi, lo) = a.mul_wide(&b);

    // Assert
    assert_eq!(lo.words[0], 15);
    assert!(hi.is_zero());
}

#[test]
fn mul_wide_is_commutative() {
    // Arrange
    let a = u512_from_words([
        0x1111, 0x2222, 0x3333, 0x4444, 0x5555, 0x6666, 0x7777, 0x8888,
    ]);
    let b = u512_from_words([
        0x9999, 0xAAAA, 0xBBBB, 0xCCCC, 0xDDDD, 0xEEEE, 0xFFFF, 0x1234,
    ]);

    // Act
    let (hi_ab, lo_ab) = a.mul_wide(&b);
    let (hi_ba, lo_ba) = b.mul_wide(&a);

    // Assert
    assert_eq!(hi_ab, hi_ba);
    assert_eq!(lo_ab, lo_ba);
}

#[test]
fn mul_wide_max_squared_high_part_pattern() {
    // Arrange — MAX^2 = (2^512-1)^2 = 2^1024 - 2^513 + 1
    // 在 1024-bit 中：高位 = 2^512 - 2, 低位 = 1
    // 即 hi = MAX - ONE（words[0] = MAX-1, 其余 MAX），lo = ONE
    // Act
    let (hi, lo) = MAX_VAL.mul_wide(&MAX_VAL);

    // Assert
    let expected_hi = u512_from_words([
        u64::MAX - 1,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
        u64::MAX,
    ]);
    assert_eq!(hi, expected_hi);
    assert_eq!(lo, U512::ONE);
}

#[test]
fn mul_wide_cross_check_with_u256_mul_wide() {
    // Arrange — 用 U256 的 mul_wide（256x256→512）交叉验证 U512 的 mul_wide
    // U256 a=2,b=3 → U256::mul_wide 给出 U512(值=6)
    let a256 = U256::new(2, 0, 0, 0);
    let b256 = U256::new(3, 0, 0, 0);
    let expected_u512 = a256.mul_wide(&b256); // U512 值 = 6

    let a512 = U512::from_u256(U256::ZERO, a256);
    let b512 = U512::from_u256(U256::ZERO, b256);

    // Act
    let (hi, lo) = a512.mul_wide(&b512);

    // Assert — 两个小 U512 相乘结果 < 2^512，hi 应为 0，lo 应等于 U256 乘积
    assert!(hi.is_zero());
    assert_eq!(lo, expected_u512);
}

// ===========================================================================
// compare（返回 Ordering）
// ===========================================================================

#[test]
fn compare_equal() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);

    // Assert
    assert_eq!(a.compare(&a), Ordering::Equal);
}

#[test]
fn compare_less_by_high_word() {
    // Arrange — words[7] 不同
    let a = u512_from_words([0, 0, 0, 0, 0, 0, 0, 1]);
    let b = u512_from_words([0, 0, 0, 0, 0, 0, 0, 2]);

    // Assert
    assert_eq!(a.compare(&b), Ordering::Less);
}

#[test]
fn compare_greater_by_high_word() {
    // Arrange
    let a = u512_from_words([0, 0, 0, 0, 0, 0, 0, 5]);
    let b = u512_from_words([0, 0, 0, 0, 0, 0, 0, 2]);

    // Assert
    assert_eq!(a.compare(&b), Ordering::Greater);
}

#[test]
fn compare_less_by_low_word_when_high_equal() {
    // Arrange — 高位相同，低位决定
    let a = u512_from_words([1, 0, 0, 0, 9, 0, 0, 0]);
    let b = u512_from_words([2, 0, 0, 0, 9, 0, 0, 0]);

    // Assert
    assert_eq!(a.compare(&b), Ordering::Less);
}

#[test]
fn compare_greater_by_low_word_when_high_equal() {
    // Arrange
    let a = u512_from_words([3, 0, 0, 0, 9, 0, 0, 0]);
    let b = u512_from_words([1, 0, 0, 0, 9, 0, 0, 0]);

    // Assert
    assert_eq!(a.compare(&b), Ordering::Greater);
}

#[test]
fn compare_zero_less_than_one() {
    // Assert
    assert_eq!(U512::ZERO.compare(&U512::ONE), Ordering::Less);
}

#[test]
fn compare_one_greater_than_zero() {
    // Assert
    assert_eq!(U512::ONE.compare(&U512::ZERO), Ordering::Greater);
}

#[test]
fn compare_consistent_with_partial_eq() {
    // Arrange
    let a = u512_from_words([0xDEAD, 0xBEEF, 0, 0, 0, 0, 0, 0]);
    let b = a; // Copy

    // Assert — 相等值 compare 返回 Equal，且 == 也为 true
    assert_eq!(a.compare(&b), Ordering::Equal);
    assert_eq!(a, b);
}

// ===========================================================================
// Debug 实现
// ===========================================================================

#[test]
fn debug_format_zero() {
    // Act
    let s = format!("{:?}", U512::ZERO);

    // Assert — 128 个 '0'
    assert_eq!(s, "U512(".to_string() + &"0".repeat(128) + ")");
}

#[test]
fn debug_format_one() {
    // Act
    let s = format!("{:?}", U512::ONE);

    // Assert — 末尾为 01
    assert!(s.starts_with("U512("));
    assert!(s.ends_with(')'));
    let hex = &s["U512(".len()..s.len() - 1];
    assert_eq!(hex.len(), 128);
    assert_eq!(&hex[126..128], "01");
}

#[test]
fn debug_format_matches_to_bytes_be() {
    // Arrange
    let v = u512_from_words([0xAB, 0xCD, 0, 0, 0, 0, 0, 0]);

    // Act
    let debug_str = format!("{:?}", v);
    let mut expected_hex = String::new();
    for b in v.to_bytes_be() {
        expected_hex.push_str(&format!("{:02x}", b));
    }

    // Assert
    assert_eq!(debug_str, format!("U512({})", expected_hex));
}

// ===========================================================================
// 派生 trait：Clone / Copy / PartialEq / Eq
// ===========================================================================

#[test]
fn clone_produces_equal_value() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);

    // Act
    let b = a.clone();

    // Assert
    assert_eq!(a, b);
}

#[test]
fn copy_semantics_independent() {
    // Arrange
    let a = u512_from_words([42, 0, 0, 0, 0, 0, 0, 0]);
    let b = a; // Copy

    // Act — 修改副本（通过 add 构造新值，原值不变）
    let _c = a.add(&U512::ONE);

    // Assert — b 不受影响
    assert_eq!(b.words[0], 42);
}

#[test]
fn partial_eq_exact_match() {
    // Arrange
    let a = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);
    let b = u512_from_words([1, 2, 3, 4, 5, 6, 7, 8]);
    let c = u512_from_words([1, 2, 3, 4, 5, 6, 7, 9]);

    // Assert
    assert_eq!(a, b);
    assert_ne!(a, c);
}

// ===========================================================================
// proptest 不变量
// ===========================================================================

/// 任意 U512 策略：8 个任意 u64（小端序）
fn arb_u512() -> impl Strategy<Value = U512> {
    any::<[u64; 8]>().prop_map(|words| u512_from_words(words))
}

proptest! {
    /// 不变量：to_bytes_be ∘ from_bytes_be = identity
    #[test]
    fn bytes_roundtrip_identity(
        w0 in any::<u64>(), w1 in any::<u64>(),
        w2 in any::<u64>(), w3 in any::<u64>(),
        w4 in any::<u64>(), w5 in any::<u64>(),
        w6 in any::<u64>(), w7 in any::<u64>(),
    ) {
        let v = u512_from_words([w0, w1, w2, w3, w4, w5, w6, w7]);
        let bytes = v.to_bytes_be();
        let restored = U512::from_bytes_be(&bytes).expect("roundtrip 不应失败");
        prop_assert_eq!(restored, v);
    }

    /// 不变量：加法交换律 a + b = b + a
    #[test]
    fn add_commutative(a in arb_u512(), b in arb_u512()) {
        prop_assert_eq!(a.add(&b), b.add(&a));
    }

    /// 不变量：加法结合律 (a+b)+c = a+(b+c)
    #[test]
    fn add_associative(a in arb_u512(), b in arb_u512(), c in arb_u512()) {
        prop_assert_eq!(a.add(&b).add(&c), a.add(&b.add(&c)));
    }

    /// 不变量：a + 0 = a（零元）
    #[test]
    fn add_zero_identity(a in arb_u512()) {
        prop_assert_eq!(a.add(&U512::ZERO), a);
    }

    /// 不变量：a - 0 = a
    #[test]
    fn sub_zero_identity(a in arb_u512()) {
        prop_assert_eq!(a.sub(&U512::ZERO), a);
    }

    /// 不变量：a - a = 0
    #[test]
    fn sub_self_is_zero(a in arb_u512()) {
        prop_assert!(a.sub(&a).is_zero());
    }

    /// 不变量：(a + b) - b = a（mod 2^512 下，加减都在 mod 2^512 下）
    #[test]
    fn add_sub_inverse(a in arb_u512(), b in arb_u512()) {
        let sum = a.add(&b);
        let restored = sum.sub(&b);
        prop_assert_eq!(restored, a);
    }

    /// 不变量：a * 1 = (0, a)
    #[test]
    fn mul_one_identity(a in arb_u512()) {
        let (hi, lo) = a.mul_wide(&U512::ONE);
        prop_assert!(hi.is_zero());
        prop_assert_eq!(lo, a);
    }

    /// 不变量：1 * a = (0, a)
    #[test]
    fn mul_one_left_identity(a in arb_u512()) {
        let (hi, lo) = U512::ONE.mul_wide(&a);
        prop_assert!(hi.is_zero());
        prop_assert_eq!(lo, a);
    }

    /// 不变量：a * 0 = (0, 0)
    #[test]
    fn mul_zero_annihilator(a in arb_u512()) {
        let (hi, lo) = a.mul_wide(&U512::ZERO);
        prop_assert!(hi.is_zero());
        prop_assert!(lo.is_zero());
    }

    /// 不变量：mul_wide 交换律
    #[test]
    fn mul_commutative(a in arb_u512(), b in arb_u512()) {
        let (hi_ab, lo_ab) = a.mul_wide(&b);
        let (hi_ba, lo_ba) = b.mul_wide(&a);
        prop_assert_eq!(hi_ab, hi_ba);
        prop_assert_eq!(lo_ab, lo_ba);
    }

    /// 不变量：compare(a, a) = Equal
    #[test]
    fn compare_self_equal(a in arb_u512()) {
        prop_assert_eq!(a.compare(&a), Ordering::Equal);
    }

    /// 不变量：bit(i) for i >= 512 恒为 false
    #[test]
    fn bit_out_of_range_always_false(a in arb_u512(), i in 512u32..1024u32) {
        prop_assert!(!a.bit(i));
    }
}

/// 不变量：零值 bit_len = 0（无参数，不适合放 proptest! 宏内）
#[test]
fn bit_len_zero_is_zero_prop() {
    assert_eq!(U512::ZERO.bit_len(), 0u32);
}
