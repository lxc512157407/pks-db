//! crypto::safegcd 覆盖率驱动集成测试
//!
//! 对标源文件：src/crypto/safegcd.rs（safegcd_modinv — Bernstein-Yang 常量时间模逆）
//!
//! 不变量：safegcd_modinv(a, p).unwrap() * a ≡ 1 (mod p)
//! 覆盖分支：
//! - 正常路径：a 与奇素数 p 互素 → Some(inv)，inv*a ≡ 1 (mod p)
//! - a = 0 → None（零无逆元）
//! - a 与 p 不互素（a=p 的倍数）→ None（CtOption.is_none 路径）
//! - p 为偶数 → None（Odd::new 失败路径）
//! - 边界：a=1（自逆）、a=p-1（自逆，(p-1)²≡1）、a=p（≡0，无逆元）
//!
//! 验证用 mul_mod 复用项目已实现的 U256::mul_mod（禁止重复造轮子，铁律核心原则）。
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::safegcd::safegcd_modinv;

// ====================================================================
// 辅助构造
// ====================================================================

/// 大端 hex → U256。
fn h(hex: &str) -> U256 {
    let bytes = hex_to_bytes(hex);
    U256::from_bytes_be(&bytes).expect("合法 hex 应构造成功")
}

/// 十六进制字符串 → 字节（大端）。
fn hex_to_bytes(s: &str) -> Vec<u8> {
    let s = s.strip_prefix("0x").unwrap_or(s);
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// U256 值 1（用于断言）。
fn one() -> U256 {
    U256 {
        words: [1, 0, 0, 0],
    }
}

/// SM2 曲线的素数 p（奇素数，国标参数）。
fn sm2_p() -> U256 {
    h("FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF")
}

/// 小奇素数（2^64 - 59 = 18446744073709551557），用于快速边界测试。
fn small_prime() -> U256 {
    h("FFFFFFFFFFFFFFC5")
}

/// 大端字节减 1（用于计算 p-1）。
fn dec_be(bytes: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(bytes);
    let mut borrow: i32 = 1;
    for i in (0..32).rev() {
        let diff = out[i] as i32 - borrow;
        if diff < 0 {
            out[i] = (diff + 256) as u8;
            borrow = 1;
        } else {
            out[i] = diff as u8;
            borrow = 0;
        }
    }
    out
}

// ====================================================================
// 正常路径：逆元正确性（inv * a ≡ 1 mod p）
// ====================================================================

/// safegcd_modinv 返回的逆元满足 inv * a ≡ 1 (mod p)（SM2 p）。
#[test]
fn safegcd_modinv_inverse_correct_on_sm2_prime() {
    // Arrange
    let p = sm2_p();
    let a = h("123456789ABCDEF0112233445566778899AABBCCDDEEFF001122334455667788");

    // Act
    let inv = safegcd_modinv(&a, &p).expect("a 与奇素数 p 互素时应有逆元");

    // Assert — inv * a mod p == 1
    assert_eq!(inv.mul_mod(&a, &p), one(), "inv * a mod p 应为 1");
}

/// safegcd_modinv 在小素数上的逆元正确性。
#[test]
fn safegcd_modinv_small_prime_inverse() {
    // Arrange
    let p = small_prime();
    let a = h("0000000000000000000000000000000000000000000000000000000000000042");

    // Act
    let inv = safegcd_modinv(&a, &p).expect("42 与小素数互素");

    // Assert
    assert_eq!(inv.mul_mod(&a, &p), one(), "inv * 42 mod p 应为 1");
}

// ====================================================================
// 边界值
// ====================================================================

/// a = 1 的逆元是 1（自逆）。
#[test]
fn safegcd_modinv_one_is_one() {
    // Arrange
    let p = sm2_p();

    // Act
    let inv = safegcd_modinv(&one(), &p).expect("1 有逆元");

    // Assert
    assert_eq!(inv, one(), "1 的逆元应为 1");
}

/// a = p-1 的逆元满足 (p-1)² ≡ 1 mod p。
#[test]
fn safegcd_modinv_p_minus_one_squared_is_one() {
    // Arrange
    let p = sm2_p();
    let pm1 = U256::from_bytes_be(&dec_be(&p.to_bytes_be())).expect("p-1 合法");

    // Act
    let inv = safegcd_modinv(&pm1, &p).expect("p-1 有逆元");

    // Assert — (p-1) * inv mod p == 1（inv 也是 p-1）
    assert_eq!(inv.mul_mod(&pm1, &p), one(), "(p-1) 的逆元乘 (p-1) 应为 1");
}

/// a = 2 的逆元满足 2 * inv ≡ 1 (mod p)。
#[test]
fn safegcd_modinv_two_inverse() {
    // Arrange
    let p = sm2_p();
    let two = U256 {
        words: [2, 0, 0, 0],
    };

    // Act
    let inv = safegcd_modinv(&two, &p).expect("2 与奇素数互素");

    // Assert
    assert_eq!(inv.mul_mod(&two, &p), one(), "2 * inv mod p 应为 1");
}

// ====================================================================
// 错误路径：返回 None
// ====================================================================

/// a = 0 → None（零无逆元）。
#[test]
fn safegcd_modinv_zero_returns_none() {
    // Arrange
    let p = sm2_p();
    let zero = U256 {
        words: [0, 0, 0, 0],
    };

    // Act
    let result = safegcd_modinv(&zero, &p);

    // Assert
    assert!(result.is_none(), "零无逆元应返回 None");
}

/// a = p → None（p mod p = 0，无逆元）。
#[test]
fn safegcd_modinv_a_equals_p_returns_none() {
    // Arrange
    let p = sm2_p();

    // Act — a == p 等价于 0 mod p
    let result = safegcd_modinv(&p, &p);

    // Assert
    assert!(result.is_none(), "a == p 等价于 0 mod p，无逆元");
}

/// p 为偶数 → None（Odd::new 失败路径）。
#[test]
fn safegcd_modinv_even_modulus_returns_none() {
    // Arrange — 偶数「模数」（非法输入）
    let even = h("0000000000000000000000000000000000000000000000000000000000000010"); // 16
    let a = U256 {
        words: [3, 0, 0, 0],
    };

    // Act
    let result = safegcd_modinv(&a, &even);

    // Assert — 偶数模数，Odd::new 失败，返回 None
    assert!(result.is_none(), "偶数模数应返回 None（Odd::new 失败）");
}

/// a 与 p 不互素（a = 2p，必为 p 的倍数）→ None。
#[test]
fn safegcd_modinv_non_coprime_returns_none() {
    // Arrange — 小素数 p，a = 2p（gcd(a,p)=p≠1）
    // 注意：small_prime() ≈ 2^64，2p ≈ 2^65 必然溢出单 word，
    // 必须用 overflowing_mul 传播进位到下一个 word，否则 wrapping 会丢失
    // 高位，导致 a 不再是 p 的倍数（与 p 互素），测试失效。
    let p = small_prime();
    let p_val = p.words[0]; // p 在低 64 位
    let (a_val, overflowed) = p_val.overflowing_mul(2);
    let a = U256 {
        words: [a_val, overflowed as u64, 0, 0],
    };

    // Act
    let result = safegcd_modinv(&a, &p);

    // Assert — a = 2p ≡ 0 mod p，无逆元
    assert!(result.is_none(), "a = 2p ≡ 0 mod p 应返回 None");
}

// ====================================================================
// 双重逆元不变量：inv(inv(a)) == a
// ====================================================================

/// safegcd_modinv(safegcd_modinv(a, p), p) == a。
#[test]
fn safegcd_modinv_double_inverse_restores_original() {
    // Arrange
    let p = sm2_p();
    let a = h("0DEADBEEFCAFEBABE1234567890ABCDEF1111222233334444555566667777888");

    // Act — 求两次逆元
    let inv1 = safegcd_modinv(&a, &p).expect("第一次逆元");
    let inv2 = safegcd_modinv(&inv1, &p).expect("第二次逆元");

    // Assert — 双重逆元应还原为 a
    assert_eq!(inv2, a, "inv(inv(a)) 应等于 a");
}

// ====================================================================
// 不变量（proptest）— 逆元定义验证
// ====================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：对任意非零 a（与 p 互素），safegcd_modinv(a, p) * a ≡ 1 (mod p)。
    #[test]
    fn safegcd_inverse_satisfies_definition(
        w0 in 1u64..u64::MAX,  // 避免 0
        w1 in 0u64..u64::MAX,
    ) {
        // Arrange — 构造非零 a，仅低 2 word 非零
        let p = sm2_p();
        let a = U256 { words: [w0, w1, 0, 0] };

        // Act
        let inv = match safegcd_modinv(&a, &p) {
            Some(inv) => inv,
            None => return Ok(()), // 极小概率不互素，跳过
        };

        // Assert — inv * a mod p == 1
        let product = inv.mul_mod(&a, &p);
        prop_assert_eq!(product, one(), "inv * a mod p 应为 1");
    }
}
