//! crypto/safegcd.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/safegcd.rs（safegcd_modinv — Bernstein-Yang 模逆）。
//! 覆盖目标：100%（Some 正常路径 + None 两个分支：p 偶数 / a 为零或不互素）。
//!
//! 设计：
//! - 用小素数 p=7、p=97 等 u64 范围值构造 U256，验证 a*inv ≡ 1 (mod p)。
//! - None 分支 1：p 为偶数 → Odd::new 失败 → None。
//! - None 分支 2：a=0 → invert_odd_mod 返回 CtOption(None)。
//! - 确定性：相同输入相同输出。
//!
//! U256::new(a,b,c,d) 为小端序（a 是 words[0] 最低位）。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::safegcd::safegcd_modinv;
use proptest::prelude::*;

// ====================================================================
// 正常路径 — 小素数模逆精确验证
// ====================================================================

/// p=7, a=3 → 逆元=5（因为 3*5=15≡1 mod 7）。
#[test]
fn safegcd_modinv_small_prime_p7_a3() {
    // Arrange — 小端 U256
    let p = U256::new(7, 0, 0, 0);
    let a = U256::new(3, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a, &p);

    // Assert
    let inv = inv.expect("3 与 7 互素，应有逆元");
    assert_eq!(inv.words[0], 5, "3^(-1) mod 7 = 5（3*5=15≡1）");
    // 高位 words 应为零
    assert_eq!(inv.words[1], 0);
    assert_eq!(inv.words[2], 0);
    assert_eq!(inv.words[3], 0);
}

/// p=7, a=1 → 逆元=1（1 是乘法单位元）。
#[test]
fn safegcd_modinv_one_is_one() {
    // Arrange
    let p = U256::new(7, 0, 0, 0);
    let a = U256::new(1, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a, &p).expect("1 的逆元恒为 1");

    // Assert
    assert_eq!(inv.words[0], 1);
}

/// p=7, a=6 → 逆元=6（因为 6*6=36≡1 mod 7，6≡-1，(-1)^2=1）。
#[test]
fn safegcd_modinv_p7_a6() {
    // Arrange
    let p = U256::new(7, 0, 0, 0);
    let a = U256::new(6, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a, &p).expect("6 与 7 互素");

    // Assert — 6^(-1) mod 7 = 6
    assert_eq!(inv.words[0], 6);
}

/// p=97, a=50 → 验证 a*inv mod p == 1（间接验证，用 u64 算术）。
#[test]
fn safegcd_modinv_p97_a50_verifies() {
    // Arrange
    let p_val: u64 = 97;
    let a_val: u64 = 50;
    let p = U256::new(p_val, 0, 0, 0);
    let a = U256::new(a_val, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a, &p).expect("50 与 97 互素");

    // Assert — inv * a mod p == 1（用 u64 验证，结果 < p=97）
    let inv_val = inv.words[0];
    assert!(inv_val < p_val, "逆元应 < p，实际 {}", inv_val);
    let product = (a_val * inv_val) % p_val;
    assert_eq!(product, 1, "50 * {} mod 97 应为 1", inv_val);
}

/// p=97, a=96(=p-1) → 逆元=96（(-1)^2=1）。
#[test]
fn safegcd_modinv_p97_minus1() {
    // Arrange
    let p = U256::new(97, 0, 0, 0);
    let a = U256::new(96, 0, 0, 0);

    // Act
    let inv = safegcd_modinv(&a, &p).expect("96 与 97 互素");

    // Assert
    assert_eq!(inv.words[0], 96, "96^(-1) mod 97 = 96");
}

// ====================================================================
// None 分支 1：p 为偶数
// ====================================================================

/// p=4（偶数）→ Odd::new 失败 → None。
#[test]
fn safegcd_modinv_even_modulus_returns_none() {
    // Arrange
    let p_even = U256::new(4, 0, 0, 0);
    let a = U256::new(3, 0, 0, 0);

    // Act
    let result = safegcd_modinv(&a, &p_even);

    // Assert
    assert!(result.is_none(), "偶数模数应返回 None");
}

/// p=2（最小偶素数，但 safegcd 要求奇数）→ None。
#[test]
fn safegcd_modinv_two_returns_none() {
    // Arrange
    let p = U256::new(2, 0, 0, 0);
    let a = U256::new(1, 0, 0, 0);

    // Act + Assert
    assert!(safegcd_modinv(&a, &p).is_none(), "p=2（偶数）应返回 None");
}

/// p=0（偶数且零）→ None。
#[test]
fn safegcd_modinv_zero_modulus_returns_none() {
    // Arrange
    let p = U256::ZERO;
    let a = U256::new(5, 0, 0, 0);

    // Act + Assert
    assert!(safegcd_modinv(&a, &p).is_none(), "p=0 应返回 None");
}

// ====================================================================
// None 分支 2：a=0（或与 p 不互素）
// ====================================================================

/// a=0, p=7 → None（零无逆元）。
#[test]
fn safegcd_modinv_zero_a_returns_none() {
    // Arrange
    let p = U256::new(7, 0, 0, 0);
    let a = U256::ZERO;

    // Act + Assert
    assert!(safegcd_modinv(&a, &p).is_none(), "a=0 无逆元");
}

// ====================================================================
// 确定性
// ====================================================================

/// 相同输入两次调用产出相同结果。
#[test]
fn safegcd_modinv_is_deterministic() {
    // Arrange
    let p = U256::new(97, 0, 0, 0);
    let a = U256::new(50, 0, 0, 0);

    // Act
    let inv1 = safegcd_modinv(&a, &p);
    let inv2 = safegcd_modinv(&a, &p);

    // Assert
    assert_eq!(inv1, inv2, "相同输入应产出相同逆元");
}

/// 不同 a 产出不同逆元（p=97 下 50 和 51 的逆元不同）。
#[test]
fn safegcd_modinv_different_a_different_result() {
    // Arrange
    let p = U256::new(97, 0, 0, 0);
    let a1 = U256::new(50, 0, 0, 0);
    let a2 = U256::new(51, 0, 0, 0);

    // Act
    let inv1 = safegcd_modinv(&a1, &p).expect("50 有逆元");
    let inv2 = safegcd_modinv(&a2, &p).expect("51 有逆元");

    // Assert
    assert_ne!(inv1, inv2, "不同 a 应产出不同逆元");
}

// ====================================================================
// 大素数 — SM2 曲线参数级验证
// ====================================================================

/// SM2 p 值（奇素数）下 1 的逆元仍为 1。
///
/// SM2 p = FFFFFFFE_FFFFFFFF_FFFFFFFF_FFFFFFFF_FFFFFFFF_00000000_FFFFFFFF_FFFFFFFF
#[test]
fn safegcd_modinv_sm2_p_one_is_one() {
    // Arrange — SM2 p 小端 words
    let p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );
    let a = U256::ONE;

    // Act
    let inv = safegcd_modinv(&a, &p).expect("1 在任何域都有逆元 1");

    // Assert
    assert_eq!(inv.words[0], 1);
    assert_eq!(inv.words[1], 0);
    assert_eq!(inv.words[2], 0);
    assert_eq!(inv.words[3], 0);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 任意 a ∈ [1, p-1]，a 与奇素数 p 互素时，a*inv mod p == 1。
    /// 用 p=97（奇素数），a ∈ [1,96] 全部与 97 互素（97 是素数）。
    #[test]
    fn safegcd_inverse_satisfies_definition(a_val in 1u64..97) {
        let p = U256::new(97, 0, 0, 0);
        let a = U256::new(a_val, 0, 0, 0);

        let inv = safegcd_modinv(&a, &p);
        prop_assert!(inv.is_some(), "a={} 与素数 97 互素，应有逆元", a_val);

        let inv_val = inv.unwrap().words[0];
        let product = (a_val * inv_val) % 97;
        prop_assert_eq!(product, 1u64, "a*inv mod p 应为 1");
    }

    /// 任意偶数 p，safegcd_modinv 恒返回 None。
    #[test]
    fn safegcd_even_p_always_none(p_val in 2u64..1000) {
        prop_assume!(p_val % 2 == 0);
        let p = U256::new(p_val, 0, 0, 0);
        let a = U256::new(3, 0, 0, 0);

        let result = safegcd_modinv(&a, &p);
        prop_assert!(result.is_none(), "偶数 p 应返回 None");
    }
}
