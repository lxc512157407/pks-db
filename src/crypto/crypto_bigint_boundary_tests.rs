//! crypto/big_int 边界值 + 异常值测试（铁律 29 阶段 2 步骤 B + G + F）
//!
//! 对标源文件：
//! - src/crypto/big_int/u256.rs
//! - src/crypto/big_int/u256_helpers.rs
//! - src/crypto/big_int/u512.rs
//! - src/crypto/big_int/u512_div.rs
//!
//! 已有 `u256_coverage_tests.rs` 覆盖了基础 happy-path，本文件聚焦：
//! - **步骤 B 边界**：MAX/MIN、0/1 单位元、跨字溢出、模 p 边界
//! - **步骤 G 异常**：from_bytes_be 超长、from_u32_slice 不足、to_u32_slice 不足、
//!   U512 from_bytes_be 超长、try_div_rem_1024 商溢出
//! - **步骤 F KAT**：基于费马小定理 a·a^(-1) ≡ 1 (mod p) 的确定性验证
//! - **步骤 C proptest ≥3**：roundtrip / 代数律 / never-panic 不变量

use crate::crypto::big_int::{U256, U512};
use proptest::prelude::*;
use rstest::rstest;

// ═══════════════════════════════════════════════════════════════
// 测试 fixture
// ═══════════════════════════════════════════════════════════════

/// 2^256 - 1，U256 能表示的最大值
const U256_MAX: U256 = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);

/// 小素数 p = 23（手工可验证模运算）
const P23: U256 = U256::new(23, 0, 0, 0);

/// 小素数 p = 97（费马小定理验证用）
const P97: U256 = U256::new(97, 0, 0, 0);

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U256 MAX 边界
// ═══════════════════════════════════════════════════════════════

/// MAX + 1 模 2^256 回绕到 0（add_mod256 在最高位溢出时丢弃进位）。
#[test]
fn u256_max_plus_one_wraps_to_zero() {
    // Arrange
    let one = U256::ONE;

    // Act
    let r = U256_MAX.add_mod256(&one);

    // Assert
    assert!(r.is_zero(), "MAX + 1 mod 2^256 应回绕到 0");
    assert_eq!(r.words, [0, 0, 0, 0]);
}

/// MAX + MAX 模 2^256 = MAX - 1（最高位溢出丢弃后，结果为 2·MAX - 2^256）。
/// 数学：2·(2^256-1) mod 2^256 = 2^256 - 2 mod 2^256 = -2 mod 2^256 = MAX - 1
#[test]
fn u256_max_plus_max_wraps_to_max_minus_one() {
    // Arrange — MAX 自身

    // Act
    let r = U256_MAX.add_mod256(&U256_MAX);

    // Assert — -2 mod 2^256 = MAX - 1，最低位为 u64::MAX - 1
    assert_eq!(r.words[0], u64::MAX - 1);
    assert_eq!(r.words[1], u64::MAX);
    assert_eq!(r.words[2], u64::MAX);
    assert_eq!(r.words[3], u64::MAX);
}

/// MAX - 0 = MAX（减法单位元）。
#[test]
fn u256_max_minus_zero_is_max() {
    // Arrange
    let zero = U256::ZERO;

    // Act
    let r = U256_MAX.sub_mod256(&zero);

    // Assert
    assert_eq!(r, U256_MAX);
}

/// MAX ^ MAX = 0（异或自身）。
#[test]
fn u256_max_xor_self_is_zero() {
    // Act
    let r = U256_MAX.xor(&U256_MAX);

    // Assert
    assert!(r.is_zero(), "x ^ x = 0");
}

/// MAX & MAX = MAX（与自身）。
#[test]
fn u256_max_and_self_is_max() {
    // Act
    let r = U256_MAX.and(&U256_MAX);

    // Assert
    assert_eq!(r, U256_MAX);
}

/// mul_mod(p-1, p-1, p) = (p-1)² mod p = 1（域最大元素的平方）。
/// 数学：(p-1)² = p²-2p+1 ≡ 1 (mod p)。用 p=23：(22)² mod 23 = 1。
#[test]
fn u256_mul_mod_p_minus_one_squared_is_one() {
    // Arrange — p-1 = 22 是 Fp23 中最大的域元素
    let p_minus_1 = U256::new(22, 0, 0, 0);

    // Act
    let r = p_minus_1.mul_mod(&p_minus_1, &P23);

    // Assert — (p-1)² ≡ 1 (mod p)
    assert!(r.lt(&P23), "mul_mod 结果必须严格小于 p");
    assert_eq!(r, U256::ONE, "(p-1)² mod p = 1");
}

/// add_mod(p-1, p-1, p) = 2(p-1) mod p = p-2（域最大元素自加）。
/// 数学：2(p-1) = 2p-2 ≡ -2 ≡ p-2 (mod p)。用 p=23：22+22 mod 23 = 21。
#[test]
fn u256_add_mod_p_minus_one_doubles_to_p_minus_two() {
    // Arrange
    let p_minus_1 = U256::new(22, 0, 0, 0);

    // Act
    let r = p_minus_1.add_mod(&p_minus_1, &P23);

    // Assert
    assert_eq!(r.words[0], 21, "(p-1)+(p-1) mod p = p-2 = 21");
    assert!(r.lt(&P23));
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U256 0 值边界（与已有 happy-path 互补的负向验证）
// ═══════════════════════════════════════════════════════════════

/// 0 - 1 mod 2^256 = MAX（下溢回绕）。
#[test]
fn u256_zero_minus_one_wraps_to_max() {
    // Act
    let r = U256::ZERO.sub_mod256(&U256::ONE);

    // Assert
    assert_eq!(r, U256_MAX, "0 - 1 mod 2^256 应回绕为 MAX");
}

/// sub_mod(0, x, p) = p - x（负数模约简）。
#[test]
fn u256_sub_mod_zero_minus_x_is_p_minus_x() {
    // Arrange
    let x = U256::new(5, 0, 0, 0);

    // Act
    let r = U256::ZERO.sub_mod(&x, &P23);

    // Assert — 0 - 5 mod 23 = 18
    assert_eq!(r.words[0], 18);
}

/// 0 * x mod p = 0（吸收元）。
#[test]
fn u256_mul_mod_zero_absorbs() {
    // Arrange
    let x = U256::new(12345, 67890, 11111, 22222);

    // Act
    let r = U256::ZERO.mul_mod(&x, &P23);

    // Assert
    assert!(r.is_zero());
}

/// 1 * x mod p = x（单位元）。
#[test]
fn u256_mul_mod_one_is_identity() {
    // Arrange
    let x = U256::new(7, 0, 0, 0);

    // Act
    let r = U256::ONE.mul_mod(&x, &P23);

    // Assert
    assert_eq!(r.words[0], 7);
}

// ═══════════════════════════════════════════════════════════════
// 步骤 G：U256 from_bytes_be 异常路径
// ═══════════════════════════════════════════════════════════════

/// from_bytes_be(33 bytes) 必须返回 Err（ValidationError）。
#[test]
fn u256_from_bytes_be_rejects_oversized_input() {
    // Arrange — 33 字节（超长 1 字节）
    let bytes = [0xAAu8; 33];

    // Act
    let result = U256::from_bytes_be(&bytes);

    // Assert
    let err = result.expect_err("33 字节应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("33") || msg.contains("too long"),
        "错误消息应包含实际长度或 too long，实际: {}",
        msg
    );
}

/// from_bytes_be(0 bytes) 应当成功（视作 0）。
#[test]
fn u256_from_bytes_be_accepts_empty_as_zero() {
    // Arrange
    let bytes: [u8; 0] = [];

    // Act
    let v = U256::from_bytes_be(&bytes).expect("空切片应成功，视为 0");

    // Assert
    assert!(v.is_zero(), "空字节切片应解析为 0");
}

/// from_bytes_be(32 bytes, 全 0xFF) = MAX。
#[test]
fn u256_from_bytes_be_32_all_0xff_is_max() {
    // Arrange
    let bytes = [0xFFu8; 32];

    // Act
    let v = U256::from_bytes_be(&bytes).expect("32 字节 0xFF 应成功");

    // Assert
    assert_eq!(v, U256_MAX);
}

/// from_bytes_be(31 bytes) 应当成功（左填充 0）。
#[test]
fn u256_from_bytes_be_31_bytes_padded() {
    // Arrange — 31 字节最大值
    let bytes = [0xFFu8; 31];

    // Act
    let v = U256::from_bytes_be(&bytes).expect("31 字节应成功");

    // Assert — 最高位字节填 0，其余 31 字节为 0xFF
    // v.words[3] 高 8 位为 0，低 56 位为 1
    assert_eq!(v.words[3], 0x00FFFFFFFFFFFFFF);
    assert_eq!(v.words[0], u64::MAX);
    assert_eq!(v.words[1], u64::MAX);
    assert_eq!(v.words[2], u64::MAX);
}

// ═══════════════════════════════════════════════════════════════
// 步骤 G：U256 from_u32_slice / to_u32_slice 异常路径
// ═══════════════════════════════════════════════════════════════

/// from_u32_slice(7 elements) 必须返回 Err（至少需要 8 个 u32）。
#[test]
fn u256_from_u32_slice_rejects_short_input() {
    // Arrange — 7 个 u32（不足 8）
    let input = [1u32, 2, 3, 4, 5, 6, 7];

    // Act
    let result = U256::from_u32_slice(&input);

    // Assert
    let err = result.expect_err("7 个 u32 应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("7") || msg.contains("got"),
        "错误消息应包含实际长度，实际: {}",
        msg
    );
}

/// to_u32_slice(7 elements buffer) 必须返回 Err。
#[test]
fn u256_to_u32_slice_rejects_short_output() {
    // Arrange
    let v = U256::new(1, 2, 3, 4);
    let mut output = [0u32; 7];

    // Act
    let result = v.to_u32_slice(&mut output);

    // Assert
    let err = result.expect_err("7 长度输出缓冲应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("7") || msg.contains("got"),
        "错误消息应包含实际长度，实际: {}",
        msg
    );
}

// ═══════════════════════════════════════════════════════════════
// 步骤 G：U256 from_u32_slice 正向边界（正好 8 个）
// ═══════════════════════════════════════════════════════════════

/// from_u32_slice 正好 8 个 u32，验证小端拼接正确。
#[test]
fn u256_from_u32_slice_exactly_8_elements() {
    // Arrange — input[0]=0x00000001, input[1]=0x00000000 → words[0] = (0<<32)|1 = 1
    let input = [1u32, 0, 0, 0, 0, 0, 0, 0];

    // Act
    let v = U256::from_u32_slice(&input).expect("8 个 u32 应成功");

    // Assert
    assert_eq!(v, U256::ONE);
}

/// from_u32_slice 接受多于 8 个（取前 8 个），不应 panic。
#[test]
fn u256_from_u32_slice_accepts_more_than_8() {
    // Arrange — 10 个 u32，只用前 8 个
    let input = [1u32, 0, 0, 0, 0, 0, 0, 0, 99, 99];

    // Act
    let v = U256::from_u32_slice(&input).expect(">=8 个 u32 应成功");

    // Assert
    assert_eq!(v, U256::ONE, "应只读前 8 个 u32，忽略多余");
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B/G：U256 字节序 roundtrip（铁律 1 二进制优先的回归保障）
// ═══════════════════════════════════════════════════════════════

/// to_bytes_be ∘ from_bytes_be = id（确定性 roundtrip）。
#[test]
fn u256_bytes_be_roundtrip_identity() {
    // Arrange
    let original = U256::new(
        0x1122334455667788,
        0x99AABBCCDDEEFF00,
        0x0123456789ABCDEF,
        0xFEDCBA9876543210,
    );

    // Act
    let bytes = original.to_bytes_be();
    let restored = U256::from_bytes_be(&bytes).expect("roundtrip 应成功");

    // Assert
    assert_eq!(original, restored, "to_bytes_be ∘ from_bytes_be 必须是恒等");
}

/// to_hex 输出长度恒为 64（256 位 = 64 hex 字符），无 "0x" 前缀。
#[test]
fn u256_to_hex_produces_64_lowercase_chars() {
    // Arrange
    let v = U256_MAX;

    // Act
    let s = v.to_hex();

    // Assert
    assert_eq!(s.len(), 64, "256 位应输出 64 个 hex 字符");
    assert_eq!(s, "f".repeat(64), "MAX 的 hex 应为 64 个 f");
    assert!(!s.starts_with("0x"), "to_hex 不应加 0x 前缀");
}

/// to_u32_slice ∘ from_u32_slice = id（GPU shader 格式 roundtrip）。
#[test]
fn u256_u32_slice_roundtrip_identity() {
    // Arrange
    let original = U256::new(
        0x1122334455667788,
        0x99AABBCCDDEEFF00,
        0x0123456789ABCDEF,
        0xFEDCBA9876543210,
    );
    let mut buf = [0u32; 8];

    // Act
    original.to_u32_slice(&mut buf).expect("8 长度缓冲应成功");
    let restored = U256::from_u32_slice(&buf).expect("8 长度切片应成功");

    // Assert
    assert_eq!(original, restored);
}

// ═══════════════════════════════════════════════════════════════
// 步骤 F：KAT — 费马小定理 a·a^(-1) ≡ 1 (mod p)
// ═══════════════════════════════════════════════════════════════

/// KAT-1：5 · inv(5) mod 97 = 1（费马小定理）。
#[test]
fn kat_fermat_inverse_mod_97() {
    // Arrange — p=97 是素数，5 与 97 互素
    let a = U256::new(5, 0, 0, 0);

    // Act
    let inv = a.inv_mod(&P97);
    let product = a.mul_mod(&inv, &P97);

    // Assert — 5 · 5^95 ≡ 1 (mod 97)
    assert_eq!(product, U256::ONE, "费马小定理：a·a^(p-2) ≡ 1 (mod p)");
    assert_eq!(
        inv.words[0], 39,
        "5^(-1) mod 97 = 39（手工验证：5·39=195=2·97+1）"
    );
}

/// KAT-2：(p-1) · inv(p-1) mod p = 1，且 inv(p-1) = p-1（自逆）。
/// 数学：(p-1)² ≡ 1 (mod p)，故 inv(p-1) = p-1。用 p=23：inv(22) = 22。
#[test]
fn kat_fermat_inverse_p_minus_one_is_self_inverse() {
    // Arrange — p-1 = 22（域内最大元素，是 2 的倍数所以与奇素数 p 互素）
    let p_minus_1 = U256::new(22, 0, 0, 0);

    // Act
    let inv = p_minus_1.inv_mod(&P23);
    let product = p_minus_1.mul_mod(&inv, &P23);

    // Assert — (p-1)·inv(p-1) ≡ 1 (mod p)
    assert_eq!(product, U256::ONE);
    // Assert — inv(p-1) = p-1（自逆性质）
    assert_eq!(inv.words[0], 22, "inv(p-1) = p-1，因为 (p-1)² ≡ 1");
}

/// KAT-3：U512::div_rem(1024, 32) = (32, 0)（精确整除）。
#[test]
fn kat_u512_div_rem_exact_division() {
    // Arrange — 被除数 1024，除数 32
    let dividend = U512::from_bytes_be(&{
        let mut b = [0u8; 64];
        // 1024 = 0x400，放在最低位
        b[63] = 0x00;
        b[62] = 0x04;
        b
    })
    .expect("64 字节应成功");
    let divisor = U256::new(32, 0, 0, 0);

    // Act
    let (quot, rem) = dividend.div_rem(&divisor);

    // Assert
    assert_eq!(rem, U256::new(0, 0, 0, 0), "整除余数应为 0");
    assert_eq!(quot.words[0], 32, "1024 / 32 = 32");
}

/// KAT-4：U512::div_rem(1000000007, 1) = (1000000007, 0)（除以 1 不变）。
#[test]
fn kat_u512_div_rem_by_one_is_identity() {
    // Arrange
    let mut bytes = [0u8; 64];
    // 1000000007 = 0x3B9ACA07
    bytes[63] = 0x07;
    bytes[62] = 0xCA;
    bytes[61] = 0x9A;
    bytes[60] = 0x3B;
    let dividend = U512::from_bytes_be(&bytes).expect("64 字节");
    let one = U256::ONE;

    // Act
    let (quot, rem) = dividend.div_rem(&one);

    // Assert
    assert!(rem.is_zero());
    assert_eq!(quot.words[0], 1000000007);
}

// ═══════════════════════════════════════════════════════════════
// 步骤 G：U512 异常路径
// ═══════════════════════════════════════════════════════════════

/// U512::from_bytes_be(65 bytes) 必须返回 Err。
#[test]
fn u512_from_bytes_be_rejects_oversized_input() {
    // Arrange — 65 字节（超长 1 字节）
    let bytes = [0xBBu8; 65];

    // Act
    let result = U512::from_bytes_be(&bytes);

    // Assert
    let err = result.expect_err("65 字节应被拒绝");
    let msg = format!("{}", err);
    assert!(
        msg.contains("65") || msg.contains("too long"),
        "错误消息应包含实际长度，实际: {}",
        msg
    );
}

/// U512::from_bytes_be(0 bytes) 应当成功（视作 0）。
#[test]
fn u512_from_bytes_be_accepts_empty_as_zero() {
    // Act
    let v = U512::from_bytes_be(&[]).expect("空切片应成功");

    // Assert
    assert!(v.is_zero());
}

/// U512::from_bytes_be(64 bytes 全 0xFF) 应当正确构造最大值。
#[test]
fn u512_from_bytes_be_64_all_0xff() {
    // Arrange
    let bytes = [0xFFu8; 64];

    // Act
    let v = U512::from_bytes_be(&bytes).expect("64 字节 0xFF");

    // Assert — 所有 8 个 word 都应为 u64::MAX
    for (i, &w) in v.words.iter().enumerate() {
        assert_eq!(w, u64::MAX, "word[{}] 应为 MAX", i);
    }
}

// ═══════════════════════════════════════════════════════════════
// 步骤 G：try_div_rem_1024 商溢出错误路径
// ═══════════════════════════════════════════════════════════════

/// try_div_rem_1024(hi=MAX, lo=0, divisor=1) 必须返回 Err（商 > 2^512）。
#[test]
fn u512_try_div_rem_1024_rejects_quotient_overflow() {
    // Arrange — hi = U512 最大值，除以 1，商必然超过 512 位
    let hi = U512 {
        words: [u64::MAX; 8],
    };
    let lo = U512::ZERO;
    let divisor = U256::ONE;

    // Act
    let result = U512::try_div_rem_1024(&hi, &lo, &divisor);

    // Assert
    let err = result.expect_err("hi=MAX 除以 1 的商应超过 512 位");
    assert!(
        err.contains("exceeds 512 bits") || err.contains("quotient"),
        "错误消息应说明商溢出，实际: {}",
        err
    );
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U512 bit / bit_len 边界
// ═══════════════════════════════════════════════════════════════

/// bit(512) 越界返回 false（never panic）。
#[test]
fn u512_bit_out_of_range_returns_false() {
    // Arrange
    let v = U512::ONE;

    // Act & Assert — 不应 panic
    assert!(!v.bit(512), "bit(512) 越界应返回 false");
    assert!(!v.bit(513), "bit(513) 越界应返回 false");
    assert!(v.bit(0), "bit(0) 应为 1");
}

/// bit_len() 在零元上返回 0。
#[test]
fn u512_bit_len_zero_returns_zero() {
    // Act
    let len = U512::ZERO.bit_len();

    // Assert
    assert_eq!(len, 0);
}

/// bit_len() 在 ONE 上返回 1。
#[test]
fn u512_bit_len_one_returns_one() {
    // Act
    let len = U512::ONE.bit_len();

    // Assert
    assert_eq!(len, 1);
}

/// bit_len() 在 2^256 上返回 257。
#[test]
fn u512_bit_len_2_pow_256() {
    // Arrange — 2^256，words[4] = 1
    let v = U512 {
        words: [0, 0, 0, 0, 1, 0, 0, 0],
    };

    // Act
    let len = v.bit_len();

    // Assert
    assert_eq!(len, 257);
}

/// bit() 跨 word 边界正确读取。
#[test]
fn u512_bit_cross_word_boundary() {
    // Arrange — words[4] = 1（即 2^256）
    let v = U512 {
        words: [0, 0, 0, 0, 1, 0, 0, 0],
    };

    // Act & Assert
    assert!(v.bit(256), "bit 256 应为 1");
    assert!(!v.bit(255), "bit 255 应为 0");
    assert!(!v.bit(257), "bit 257 应为 0");
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U512 比较 / 加法 / 减法边界
// ═══════════════════════════════════════════════════════════════

/// compare：相等返回 Equal。
#[test]
fn u512_compare_equal() {
    // Arrange
    let a = U512::from_u256(U256::new(0, 0, 0, 1), U256::new(1, 0, 0, 0));
    let b = a;

    // Act & Assert
    assert_eq!(a.compare(&b), std::cmp::Ordering::Equal);
}

/// compare：高位大返回 Greater。
#[test]
fn u512_compare_greater_by_high_word() {
    // Arrange
    let small = U512::from_u256(U256::ZERO, U256_MAX);
    let big = U512::from_u256(U256::ONE, U256_MAX);

    // Act & Assert
    assert_eq!(big.compare(&small), std::cmp::Ordering::Greater);
    assert_eq!(small.compare(&big), std::cmp::Ordering::Less);
}

/// add：MAX + 1 回绕到 1（mod 2^512）。
#[test]
fn u512_add_max_plus_one_wraps() {
    // Arrange
    let max = U512 {
        words: [u64::MAX; 8],
    };
    let one = U512::ONE;

    // Act
    let r = max.add(&one);

    // Assert — 2^512 - 1 + 1 = 2^512 ≡ 0 (mod 2^512)... 实际上 2·MAX + 1 = 2^512，回绕到 0
    // 等等：MAX = 2^512 - 1，MAX + 1 = 2^512 ≡ 0 (mod 2^512)
    assert!(r.is_zero(), "MAX + 1 mod 2^512 应为 0");
}

/// sub：MAX - MAX = 0。
#[test]
fn u512_sub_max_minus_max_is_zero() {
    // Arrange
    let max = U512 {
        words: [u64::MAX; 8],
    };

    // Act
    let r = max.sub(&max);

    // Assert
    assert!(r.is_zero());
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U512 mul_wide + mod_reduce 联动
// ═══════════════════════════════════════════════════════════════

/// mul_wide(MAX, MAX) 精确验证：(2^256-1)² = 2^512 - 2^257 + 1。
/// 二进制形状：bit 0 = 1，bit 1~256 = 0，bit 257~511 = 1。
/// words = [1, 0, 0, 0, 0xFFFFFFFFFFFFFFFE, u64::MAX, u64::MAX, u64::MAX]
#[test]
fn u512_mul_wide_max_max_exact_shape() {
    // Act
    let prod = U256_MAX.mul_wide(&U256_MAX);

    // Assert — 低 4 word
    assert_eq!(prod.words[0], 1, "bit 0 = 1");
    assert_eq!(prod.words[1], 0, "bit 64~127 = 0");
    assert_eq!(prod.words[2], 0, "bit 128~191 = 0");
    assert_eq!(prod.words[3], 0, "bit 192~255 = 0（bit 256 也 = 0）");

    // Assert — 高 4 word（bit 257~511 全 1）
    assert_eq!(
        prod.words[4], 0xFFFFFFFFFFFFFFFE,
        "bit 256 = 0, bit 257~319 = 1"
    );
    assert_eq!(prod.words[5], u64::MAX, "bit 320~383 全 1");
    assert_eq!(prod.words[6], u64::MAX, "bit 384~447 全 1");
    assert_eq!(prod.words[7], u64::MAX, "bit 448~511 全 1");
}

/// mul_wide(x, ONE) = (0, x)（单位元）。
#[test]
fn u512_mul_wide_with_one_is_identity() {
    // Arrange
    let x = U512::from_u256(U256::new(0, 0, 0, 42), U256::new(7, 0, 0, 0));

    // Act
    let (hi, lo) = x.mul_wide(&U512::ONE);

    // Assert
    assert!(hi.is_zero(), "x · 1 不应产生高位");
    assert_eq!(lo, x, "x · 1 = x");
}

/// mod_reduce(0, p) = 0。
#[test]
fn u512_mod_reduce_zero_is_zero() {
    // Act
    let r = U512::ZERO.mod_reduce(&P23);

    // Assert
    assert!(r.is_zero());
}

/// mod_reduce(p · 2^128, p) = 0（p 的 2^128 倍仍能被整除）。
/// 注：mod_reduce 契约要求 self < p · 2^256，故用 2^128 而非 2^256。
#[test]
fn u512_mod_reduce_p_times_2_pow_128_is_zero() {
    // Arrange — 构造 p << 128（即 p · 2^128），words[2] = 23
    // 23 << 128：bit 128~132 占据 23 的 5 个有效位
    let p_shifted = U512 {
        words: [0, 0, 23, 0, 0, 0, 0, 0],
    };

    // Act
    let r = p_shifted.mod_reduce(&P23);

    // Assert — 23 · 2^128 mod 23 = 0
    assert!(r.is_zero(), "p · 2^k mod p 应为 0（k < 256 时在契约内）");
}

// ═══════════════════════════════════════════════════════════════
// 步骤 B：U256 mul_wide + sqr_wide 一致性（参数化，铁律 22）
// ═══════════════════════════════════════════════════════════════

/// sqr_wide(x) 必须等价于 mul_wide(x, x)，用 rstest 参数化 4 组数据。
#[rstest]
#[case::zero(U256::ZERO)]
#[case::one(U256::ONE)]
#[case::max(U256_MAX)]
#[case::mid(U256::new(
    0x1122334455667788,
    0x99AABBCCDDEEFF00,
    0x0123456789ABCDEF,
    0xFEDCBA9876543210
))]
fn u256_sqr_wide_equals_mul_wide_self(#[case] x: U256) {
    // Act
    let sqr = x.sqr_wide();
    let mul = x.mul_wide(&x);

    // Assert — 8 个 word 全部相等
    assert_eq!(sqr.words, mul.words, "sqr_wide 必须等于 mul_wide(x,x)");
}

// ═══════════════════════════════════════════════════════════════
// 步骤 C：proptest 不变量 ≥3（铁律 29 强制）
// ═══════════════════════════════════════════════════════════════

/// 任意 U256 的 strategy（用 4 个 u64 直接构造）。
/// 返回 BoxedStrategy 以确保 proptest! 宏能正确推断 Value 类型。
fn any_u256() -> BoxedStrategy<U256> {
    (any::<u64>(), any::<u64>(), any::<u64>(), any::<u64>())
        .prop_map(|(a, b, c, d)| U256::new(a, b, c, d))
        .boxed()
}

proptest! {
    /// 不变量 1：bytes_be roundtrip —— from_bytes_be(to_bytes_be(x)) == x。
    /// 这是铁律 1（二进制优先）的核心保障，确保序列化无信息丢失。
    #[test]
    fn proptest_u256_bytes_be_roundtrip(x in any_u256()) {
        // Act
        let bytes = x.to_bytes_be();
        let restored = U256::from_bytes_be(&bytes).expect("roundtrip 应成功");

        // Assert — 永远成立的不变量
        prop_assert_eq!(x, restored);
    }

    /// 不变量 2：u32 slice roundtrip —— from_u32_slice(to_u32_slice(x)) == x。
    /// GPU shader 格式互转无损。
    #[test]
    fn proptest_u256_u32_slice_roundtrip(x in any_u256()) {
        // Act
        let mut buf = [0u32; 8];
        x.to_u32_slice(&mut buf).expect("8 长度缓冲应成功");
        let restored = U256::from_u32_slice(&buf).expect("8 长度切片应成功");

        // Assert
        prop_assert_eq!(x, restored);
    }

    /// 不变量 3：模 2^256 加法 + 减法可逆 —— (x + y) - y == x。
    /// 这是 add_mod256/sub_mod256 互为逆运算的群律不变量。
    #[test]
    fn proptest_u256_add_sub_mod256_inverse(x in any_u256(), y in any_u256()) {
        // Act — (x + y) - y mod 2^256
        let sum = x.add_mod256(&y);
        let restored = sum.sub_mod256(&y);

        // Assert — 群公理：加法减法互逆
        prop_assert_eq!(x, restored);
    }

    /// 不变量 4：xor 自反性 —— x ^ x == 0，x ^ 0 == x。
    #[test]
    fn proptest_u256_xor_self_inverse_and_identity(x in any_u256()) {
        // Assert — x ^ x = 0
        prop_assert!(x.xor(&x).is_zero());
        // Assert — x ^ 0 = x
        prop_assert_eq!(x.xor(&U256::ZERO), x);
    }

    /// 不变量 5：模 p 加法交换律 —— x + y ≡ y + x (mod p)。
    /// 用小素数 p=97 避免溢出风险（x, y 模约简后 < p）。
    #[test]
    fn proptest_u256_add_mod_commutativity(xa in 0u64..96, ya in 0u64..96) {
        // Arrange — x, y 已经 < 97（在域内）
        let x = U256::new(xa, 0, 0, 0);
        let y = U256::new(ya, 0, 0, 0);

        // Act
        let xy = x.add_mod(&y, &P97);
        let yx = y.add_mod(&x, &P97);

        // Assert — 加法交换律
        prop_assert_eq!(xy, yx);
        // Assert — 结果仍在域内
        prop_assert!(xy.lt(&P97));
    }

    /// 不变量 6：模 p 乘法逆元 —— a · a^(-1) ≡ 1 (mod p)，a ∈ [1, p-1]。
    /// 这是费马小定理的群律不变量，也是 inv_mod 正确性的核心保障。
    #[test]
    fn proptest_u256_mul_inv_fermat_identity(a in 1u64..97) {
        // Arrange — a 与 97 互素
        let x = U256::new(a, 0, 0, 0);

        // Act
        let inv = x.inv_mod(&P97);
        let product = x.mul_mod(&inv, &P97);

        // Assert — a · a^(-1) ≡ 1 (mod p)
        prop_assert_eq!(product, U256::ONE);
    }

    /// 不变量 7：mul_wide 与单位元 —— mul_wide(x, 1) 的低位 = x，高位 = 0。
    #[test]
    fn proptest_u256_mul_wide_with_one_preserves_value(x in any_u256()) {
        // Act
        let prod = x.mul_wide(&U256::ONE);

        // Assert — 低 4 word = x.words，高 4 word = 0
        for i in 0..4 {
            prop_assert_eq!(prod.words[i], x.words[i]);
        }
        for i in 4..8 {
            prop_assert_eq!(prod.words[i], 0);
        }
    }
}
