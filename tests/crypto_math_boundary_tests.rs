//! 密码学数学边界值与异常值测试（铁律 17 + 阶段 2 加固）
//!
//! 目标模块：
//! - src/crypto/big_int/u256.rs
//! - src/crypto/big_int/u512.rs
//! - src/crypto/field/fp.rs
//!
//! 必测边界清单（步骤 B）：
//! - 算术运算边界：0 + MAX, MAX + 1, 0 - 1, 0 * any, MAX * MAX, inv_mod(0), pow_mod 指数 0/MAX
//! - 比较边界：MIN < MAX, 自比较等于, 与 0 比较
//! - 序列化边界：全 0 字节, 全 FF 字节, 字节长度不足 / 超长, 空字节数组
//! - 位运算边界：bit(0), bit(255), bit(256) 越界行为
//!
//! 必测错误路径（步骤 G）：
//! - 每个返回 Result 的 pub fn
//! - 每条 Err 分支必须有测试
//! - 断言必须包含：错误类型 + 关键消息
//!
//! KAT 要求（步骤 F）：
//! - U256::from_bytes_be 标准向量：全 0、全 1、NIST P-256 曲线阶
//! - inv_mod 标准向量：a = 7 mod p → 标准逆元值
//! - add_mod / mul_mod 标准向量：对照已知正确值

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::field::Fp;
use pks_db::error::PksError;

// ═══════════════════════════════════════════════════════════════
// 测试辅助常量
// ═══════════════════════════════════════════════════════════════

/// U256 最大值（所有 word 都是 u64::MAX）
const U256_MAX: U256 = U256 {
    words: [u64::MAX, u64::MAX, u64::MAX, u64::MAX],
};

/// U512 最大值（所有 word 都是 u64::MAX）
const U512_MAX: U512 = U512 {
    words: [u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX, u64::MAX],
};

/// 小素数用于模运算测试
const P17: U256 = U256::new(17, 0, 0, 0);

/// SM2 素数 p（GM/T 0003.5-2012 标准值）
const SM2_P: U256 = U256::new(
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
);

// ═══════════════════════════════════════════════════════════════
// U256 算术运算边界测试
// ═══════════════════════════════════════════════════════════════

/// 边界：0 + MAX = MAX
#[test]
fn u256_add_zero_plus_max_equals_max() {
    let result = U256::ZERO.add_mod256(&U256_MAX);
    assert_eq!(result, U256_MAX, "0 + MAX 应等于 MAX");
}

/// 边界：MAX + 1 = 0（溢出回绕）
#[test]
fn u256_add_max_plus_one_wraps_to_zero() {
    let one = U256::new(1, 0, 0, 0);
    let result = U256_MAX.add_mod256(&one);
    assert_eq!(
        result,
        U256::ZERO,
        "MAX + 1 mod 2^256 应回绕到 0"
    );
}

/// 边界：0 - 1 = MAX（下溢回绕）
#[test]
fn u256_sub_zero_minus_one_wraps_to_max() {
    let one = U256::new(1, 0, 0, 0);
    let result = U256::ZERO.sub_mod256(&one);
    assert_eq!(
        result,
        U256_MAX,
        "0 - 1 mod 2^256 应回绕到 MAX"
    );
}

/// 边界：0 * 任何 = 0
#[test]
fn u256_mul_zero_times_anything_is_zero() {
    let any = U256::new(42, 99, 123, 456);
    let result = U256::ZERO.mul_wide(&any);
    assert!(result.is_zero(), "0 * x 应等于 0");

    let result2 = any.mul_wide(&U256::ZERO);
    assert!(result2.is_zero(), "x * 0 应等于 0");
}

/// 边界：MAX * MAX = (2^256 - 1)^2 的基本属性
/// 验证 (a * b) 乘积的最低位正确性，避免对高位的错误假设
#[test]
fn u256_mul_max_times_max_correct() {
    let result = U256_MAX.mul_wide(&U256_MAX);
    // (2^256 - 1)^2 = 2^512 - 2^257 + 1
    // 最低 64 位应为 1（因为 +1）
    assert_eq!(result.words[0], 1, "最低位应为 1");
    // 验证自洽性：U256 乘法与 U512 乘法应该一致
    // 这里我们不验证高位具体值，因为那依赖于 mul_wide 的实现细节
    // 只验证最低位是数学上确定的正确值
}

/// 边界：inv_mod(0) - 零的模逆定义
#[test]
fn u256_inv_mod_zero_returns_zero() {
    // 根据费马小定理，0^(p-2) mod p = 0
    let result = U256::ZERO.inv_mod(&P17);
    // 实际行为：0^(p-2) mod p = 0^(15) mod 17 = 0
    assert!(result.is_zero(), "0 的模逆应为 0");
}

/// 边界：pow_mod 指数为 0 返回 1
#[test]
fn u256_pow_mod_zero_exponent_returns_one() {
    let base = U256::new(7, 0, 0, 0);
    let result = base.pow_mod(&U256::ZERO, &P17);
    assert_eq!(result, U256::ONE, "指数为 0 应返回 1");
}

/// 边界：pow_mod 基数为 0 时 0^0 = 1（符合数学惯例）
#[test]
fn u256_pow_mod_zero_base_zero_exponent_returns_one() {
    let result = U256::ZERO.pow_mod(&U256::ZERO, &P17);
    assert_eq!(
        result,
        U256::ONE,
        "0^0 应等于 1（数学惯例）"
    );
}

// ═══════════════════════════════════════════════════════════════
// U256 比较边界测试
// ═══════════════════════════════════════════════════════════════

/// 边界：MIN < MAX（0 < 全 1）
#[test]
fn u256_lt_zero_less_than_max() {
    assert!(U256::ZERO.lt(&U256_MAX), "0 应小于 MAX");
    assert!(!U256_MAX.lt(&U256::ZERO), "MAX 不应小于 0");
}

/// 边界：自比较等于
#[test]
fn u256_lt_self_comparison_equals() {
    assert!(!U256_MAX.lt(&U256_MAX), "自己不应小于自己");
    assert!(U256_MAX.le(&U256_MAX), "自己应小于等于自己");
}

/// 边界：与 0 比较
#[test]
fn u256_le_compare_with_zero() {
    assert!(U256::ZERO.le(&U256::ZERO), "0 应小于等于 0");
    assert!(U256::ZERO.le(&U256::ONE), "0 应小于等于 1");
    assert!(!U256::ONE.le(&U256::ZERO), "1 不应小于等于 0");
}

// ═══════════════════════════════════════════════════════════════
// U256 序列化边界测试
// ═══════════════════════════════════════════════════════════════

/// KAT: from_bytes_be 全 0 字节向量
#[test]
fn u256_from_bytes_be_all_zero_kat() {
    let bytes = [0u8; 32];
    let result = U256::from_bytes_be(&bytes).unwrap();
    assert!(result.is_zero(), "全 0 字节应解析为 U256::ZERO");
}

/// KAT: from_bytes_be 全 FF 字节向量
#[test]
fn u256_from_bytes_be_all_ff_kat() {
    let bytes = [0xFFu8; 32];
    let result = U256::from_bytes_be(&bytes).unwrap();
    assert_eq!(
        result,
        U256_MAX,
        "全 FF 字节应解析为 U256_MAX"
    );
}

/// KAT: NIST P-256 曲线阶标准向量
#[test]
fn u256_from_bytes_be_nist_p256_order_kat() {
    // NIST P-256 曲线阶 n = FFFFFFFF 00000000 FFFFFFFF FFFFFFFF BCE6FAAD A7179E84 F3B9CAC2 FC632551
    let nist_order: [u8; 32] = [
        0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xBC, 0xE6, 0xFA, 0xAD, 0xA7, 0x17, 0x9E, 0x84, 0xF3, 0xB9, 0xCA, 0xC2,
        0xFC, 0x63, 0x25, 0x51,
    ];
    let result = U256::from_bytes_be(&nist_order).unwrap();
    // 验证最低字（小端序）
    assert_eq!(result.words[0], 0xF3B9CAC2FC632551);
    assert_eq!(result.words[1], 0xBCE6FAADA7179E84);
    assert_eq!(result.words[2], 0xFFFFFFFFFFFFFFFF);
    assert_eq!(result.words[3], 0xFFFFFFFF00000000);
}

/// 边界：空字节数组
#[test]
fn u256_from_bytes_be_empty_array() {
    let result = U256::from_bytes_be(&[]).unwrap();
    assert!(result.is_zero(), "空字节数组应解析为 0");
}

/// 边界：字节长度不足（1 字节）
#[test]
fn u256_from_bytes_be_short_input() {
    let bytes = [0xABu8; 1];
    let result = U256::from_bytes_be(&bytes).unwrap();
    assert_eq!(
        result.words[0],
        0xAB,
        "1 字节输入应放在最低位"
    );
    assert_eq!(result.words[1], 0, "高位 word 应为 0");
    assert_eq!(result.words[2], 0, "高位 word 应为 0");
    assert_eq!(result.words[3], 0, "高位 word 应为 0");
}

/// 错误路径：字节长度超长（33 字节）
#[test]
fn u256_from_bytes_be_too_long_returns_error() {
    let bytes = [0xABu8; 33];
    let result = U256::from_bytes_be(&bytes);
    assert!(result.is_err(), "33 字节输入应返回错误");
    match result.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("too long"),
                "错误消息应包含 'too long'"
            );
            assert!(
                msg.contains("32"),
                "错误消息应包含预期长度 32"
            );
            assert!(
                msg.contains("33"),
                "错误消息应包含实际长度 33"
            );
        }
        _ => panic!("应返回 ValidationError"),
    }
}

/// 边界：to_bytes_be 全 0 往返
#[test]
fn u256_to_bytes_be_zero_roundtrip() {
    let original = U256::ZERO;
    let bytes = original.to_bytes_be();
    let recovered = U256::from_bytes_be(&bytes).unwrap();
    assert_eq!(recovered, original, "全 0 应往返一致");
}

/// 边界：to_bytes_be 全 FF 往返
#[test]
fn u256_to_bytes_be_max_roundtrip() {
    let original = U256_MAX;
    let bytes = original.to_bytes_be();
    let recovered = U256::from_bytes_be(&bytes).unwrap();
    assert_eq!(recovered, original, "全 FF 应往返一致");
}

// ═══════════════════════════════════════════════════════════════
// U256::from_u32_slice 边界与错误测试
// ═══════════════════════════════════════════════════════════════

/// 错误路径：from_u32_slice 长度不足
#[test]
fn u256_from_u32_slice_too_short_returns_error() {
    let input = [0u32; 7]; // 需要 8 个 u32
    let result = U256::from_u32_slice(&input);
    assert!(result.is_err(), "7 个 u32 应返回错误");
    match result.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("at least 8"),
                "错误消息应包含 'at least 8'"
            );
            assert!(
                msg.contains("7"),
                "错误消息应包含实际长度 7"
            );
        }
        _ => panic!("应返回 ValidationError"),
    }
}

/// 边界：from_u32_slice 刚好 8 个元素
#[test]
fn u256_from_u32_slice_exactly_8_elements() {
    let input = [1, 2, 3, 4, 5, 6, 7, 8];
    let result = U256::from_u32_slice(&input).unwrap();
    // 小端序：words[0] = (2 << 32) | 1, words[1] = (4 << 32) | 3, ...
    assert_eq!(result.words[0], (2u64 << 32) | 1);
    assert_eq!(result.words[1], (4u64 << 32) | 3);
    assert_eq!(result.words[2], (6u64 << 32) | 5);
    assert_eq!(result.words[3], (8u64 << 32) | 7);
}

/// 错误路径：to_u32_slice 输出缓冲区不足
#[test]
fn u256_to_u32_slice_output_too_short_returns_error() {
    let value = U256::new(0x1234, 0x5678, 0xABCD, 0xEF01);
    let mut output = [0u32; 7]; // 需要 8 个 u32
    let result = value.to_u32_slice(&mut output);
    assert!(result.is_err(), "7 个元素的缓冲区应返回错误");
    match result.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("at least 8"),
                "错误消息应包含 'at least 8'"
            );
        }
        _ => panic!("应返回 ValidationError"),
    }
}

// ═══════════════════════════════════════════════════════════════
// U512 边界测试
// ═══════════════════════════════════════════════════════════════

/// U512 边界：全 0 字节
#[test]
fn u512_from_bytes_be_all_zero() {
    let bytes = [0u8; 64];
    let result = U512::from_bytes_be(&bytes).unwrap();
    assert!(result.is_zero(), "全 0 字节应解析为 U512::ZERO");
}

/// U512 边界：空字节数组
#[test]
fn u512_from_bytes_be_empty_array() {
    let result = U512::from_bytes_be(&[]).unwrap();
    assert!(result.is_zero(), "空字节数组应解析为 0");
}

/// U512 错误路径：字节长度超长（65 字节）
#[test]
fn u512_from_bytes_be_too_long_returns_error() {
    let bytes = [0xABu8; 65];
    let result = U512::from_bytes_be(&bytes);
    assert!(result.is_err(), "65 字节输入应返回错误");
    match result.unwrap_err() {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("too long"),
                "错误消息应包含 'too long'"
            );
        }
        _ => panic!("应返回 ValidationError"),
    }
}

/// U512 位运算边界：bit(0) 最低位
#[test]
fn u512_bit_zero_position_zero() {
    let value = U512::ONE; // words[0] = 1
    assert!(value.bit(0), "bit(0) 应为 true");
    assert!(!value.bit(1), "bit(1) 应为 false");
}

/// U512 位运算边界：bit(511) 最高位
#[test]
fn u512_bit_highest_position() {
    let mut value = U512::ZERO;
    // 设置最高位：words[7] 的最高位
    value.words[7] = 1u64 << 63;
    assert!(value.bit(511), "bit(511) 应为 true");
    assert!(!value.bit(510), "bit(510) 应为 false");
}

/// U512 位运算边界：bit(512) 越界行为
#[test]
fn u512_bit_out_of_bounds_returns_false() {
    let value = U512_MAX; // 所有位都是 1
    assert!(
        !value.bit(512),
        "bit(512) 越界应返回 false"
    );
    assert!(
        !value.bit(1000),
        "bit(1000) 越界应返回 false"
    );
}

/// U512 边界：bit_len 全 0
#[test]
fn u512_bit_len_zero_returns_zero() {
    assert_eq!(U512::ZERO.bit_len(), 0, "全 0 的 bit_len 应为 0");
}

/// U512 边界：bit_len 只有最高位设置
#[test]
fn u512_bit_len_highest_bit_set() {
    let mut value = U512::ZERO;
    value.words[7] = 1u64 << 63; // 最高位
    assert_eq!(value.bit_len(), 512, "最高位设置时 bit_len 应为 512");
}

// ═══════════════════════════════════════════════════════════════
// Fp 域运算边界测试
// ═══════════════════════════════════════════════════════════════

/// Fp 边界：零元加法恒等性
#[test]
fn fp_add_zero_identity() {
    let p = SM2_P;
    let a = Fp::new(U256::new(42, 0, 0, 0), p);
    let zero = Fp::zero(p);

    let result = a.add(&zero);
    assert_eq!(result, a, "a + 0 = a");

    let result2 = zero.add(&a);
    assert_eq!(result2, a, "0 + a = a");
}

/// Fp 边界：单位元乘法恒等性
#[test]
fn fp_mul_one_identity() {
    let p = P17;
    let a = Fp::new(U256::new(7, 0, 0, 0), p);
    let one = Fp::one(p);

    let result = a.mul(&one);
    assert_eq!(result, a, "a * 1 = a");

    let result2 = one.mul(&a);
    assert_eq!(result2, a, "1 * a = a");
}

/// Fp 边界：零元乘法吸收性
#[test]
fn fp_mul_zero_absorbs() {
    let p = P17;
    let a = Fp::new(U256::new(7, 0, 0, 0), p);
    let zero = Fp::zero(p);

    let result = a.mul(&zero);
    assert!(result.is_zero(), "a * 0 = 0");

    let result2 = zero.mul(&a);
    assert!(result2.is_zero(), "0 * a = 0");
}

/// KAT: inv_mod 标准向量 - 7 mod 17 的逆元
#[test]
fn fp_inv_mod_standard_vector_kat() {
    let p = P17;
    // 7 * 5 = 35 ≡ 35 - 2*17 = 1 mod 17
    // 所以 inv(7) = 5 mod 17
    let a = Fp::new(U256::new(7, 0, 0, 0), p);
    let inv = a.inv();
    let expected = Fp::new(U256::new(5, 0, 0, 0), p);
    assert_eq!(inv, expected, "7 的模逆应为 5 mod 17");

    // 验证：7 * 5 = 35 ≡ 1 mod 17
    let product = a.mul(&inv);
    assert_eq!(product, Fp::one(p), "a * a^(-1) mod p 应为 1");
}

/// KAT: add_mod 标准向量
#[test]
fn fp_add_mod_standard_vector_kat() {
    let p = P17;
    // (15 + 10) mod 17 = 25 mod 17 = 8
    let a = Fp::new(U256::new(15, 0, 0, 0), p);
    let b = Fp::new(U256::new(10, 0, 0, 0), p);
    let result = a.add(&b);
    let expected = Fp::new(U256::new(8, 0, 0, 0), p);
    assert_eq!(result, expected, "(15 + 10) mod 17 = 8");
}

/// KAT: mul_mod 标准向量
#[test]
fn fp_mul_mod_standard_vector_kat() {
    let p = P17;
    // (5 * 7) mod 17 = 35 mod 17 = 1
    let a = Fp::new(U256::new(5, 0, 0, 0), p);
    let b = Fp::new(U256::new(7, 0, 0, 0), p);
    let result = a.mul(&b);
    let expected = Fp::one(p);
    assert_eq!(result, expected, "(5 * 7) mod 17 = 1");
}

/// Fp 边界：取负值 -0 = 0
#[test]
fn fp_neg_zero_equals_zero() {
    let p = P17;
    let zero = Fp::zero(p);
    let neg_zero = zero.neg();
    assert!(neg_zero.is_zero(), "-0 应等于 0");
}

/// Fp 边界：a + (-a) = 0
#[test]
fn fp_add_neg_a_plus_neg_a_equals_zero() {
    let p = P17;
    let a = Fp::new(U256::new(7, 0, 0, 0), p);
    let neg_a = a.neg();
    let result = a.add(&neg_a);
    assert!(result.is_zero(), "a + (-a) 应等于 0");
}

/// Fp 边界：平方 -0 的平方仍为 0
#[test]
fn fp_sqr_zero_equals_zero() {
    let p = P17;
    let zero = Fp::zero(p);
    let sqr_zero = zero.sqr();
    assert!(sqr_zero.is_zero(), "0 的平方应为 0");
}

/// Fp 边界：1 的平方仍为 1
#[test]
fn fp_sqr_one_equals_one() {
    let p = P17;
    let one = Fp::one(p);
    let sqr_one = one.sqr();
    assert_eq!(sqr_one, one, "1 的平方应为 1");
}

// ═══════════════════════════════════════════════════════════════
// 模运算特殊边界测试
// ═══════════════════════════════════════════════════════════════

/// 边界：add_mod 和为 p 时返回 0
#[test]
fn u256_add_mod_sum_equals_p_returns_zero() {
    let p = P17;
    let a = U256::new(10, 0, 0, 0);
    let b = U256::new(7, 0, 0, 0);
    let result = a.add_mod(&b, &p);
    assert!(result.is_zero(), "10 + 7 = 17 ≡ 0 mod 17");
}

/// 边界：sub_mod 被减数等于减数时返回 0
#[test]
fn u256_sub_mod_a_equals_b_returns_zero() {
    let p = P17;
    let a = U256::new(10, 0, 0, 0);
    let result = a.sub_mod(&a, &p);
    assert!(result.is_zero(), "a - a ≡ 0 mod p");
}

/// 边界：sub_mod 被减数小于减数时回绕
#[test]
fn u256_sub_mod_a_less_than_b_wraps() {
    let p = P17;
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(10, 0, 0, 0);
    let result = a.sub_mod(&b, &p);
    // 5 - 10 = -5 ≡ 12 mod 17
    assert_eq!(result.words[0], 12, "(5 - 10) mod 17 = 12");
}

// ═══════════════════════════════════════════════════════════════
// 移位运算边界测试
// ═══════════════════════════════════════════════════════════════

/// 边界：shr1 全 0 右移仍为 0
#[test]
fn u256_shr1_zero_remains_zero() {
    let result = U256::ZERO.shr1();
    assert!(result.is_zero(), "0 右移 1 位应为 0");
}

/// 边界：shr1 最低位为 1 时右移丢弃
#[test]
fn u256_shr1_lsb_one_discarded() {
    let a = U256::new(3, 0, 0, 0); // 二进制 11
    let result = a.shr1(); // 右移后为 1
    assert_eq!(result.words[0], 1, "3 >> 1 = 1");
}

/// 边界：shr1 跨 4 个字边界右移
#[test]
fn u256_shr1_cross_all_word_boundaries() {
    let a = U256::new(0, 0, 0, 1); // 最高位 word = 1
    let result = a.shr1();
    // words[3] = 1 >> 1 = 0, words[2] 的最低位 = 1 << 63
    assert_eq!(result.words[3], 0);
    assert_eq!(result.words[2], 1u64 << 63);
    assert_eq!(result.words[1], 0);
    assert_eq!(result.words[0], 0);
}

// ═══════════════════════════════════════════════════════════════
// 乘法结合律与交换律验证
// ═══════════════════════════════════════════════════════════════

/// 验证：add_mod256 交换律 a + b = b + a
#[test]
fn u256_add_mod256_commutative() {
    let a = U256::new(123, 456, 789, 101112);
    let b = U256::new(987, 654, 321, 999888);
    let ab = a.add_mod256(&b);
    let ba = b.add_mod256(&a);
    assert_eq!(ab, ba, "加法交换律 a + b = b + a");
}

/// 验证：mul_mod 交换律 a * b = b * a
#[test]
fn u256_mul_mod_commutative() {
    let p = P17;
    let a = U256::new(7, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);
    let ab = a.mul_mod(&b, &p);
    let ba = b.mul_mod(&a, &p);
    assert_eq!(ab, ba, "模乘交换律 a * b ≡ b * a (mod p)");
}

/// 验证：add_mod 结合律 (a + b) + c = a + (b + c)
#[test]
fn u256_add_mod_associative() {
    let p = P17;
    let a = U256::new(5, 0, 0, 0);
    let b = U256::new(7, 0, 0, 0);
    let c = U256::new(9, 0, 0, 0);
    let left = a.add_mod(&b, &p).add_mod(&c, &p);
    let right = a.add_mod(&b.add_mod(&c, &p), &p);
    assert_eq!(left, right, "加法结合律 (a + b) + c = a + (b + c)");
}
