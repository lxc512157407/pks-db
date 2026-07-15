//! crypto/big_int/u512_div.rs 行为深度加固测试
//!
//! 对标源文件：src/crypto/big_int/u512_div.rs（U512 除法 / 模约简）。
//! 定位：crypto_auxiliary_boundary_tests 已覆盖 div_rem 的若干精确 KAT 值（24.6%）；
//! 本文件补齐 **div_rem_1024 / try_div_rem_1024 / mod_reduce** + **proptest 代数不变量**。
//!
//! 加固要点（test-quality-hardening 7 步）：
//! - 步骤 B：div_rem 边界（除数=1 / 被除数=0 / 被除数<除数 / 被除数=除数）
//! - 步骤 C：proptest ≥3（余数<除数 / div_rem↔mod_reduce 交叉一致 / d·q+r=a 恒等）
//! - 步骤 F：U512 大数除法无国标向量，用代数恒等式作等价 KAT
//! - 步骤 G：try_div_rem_1024 商超 512 位返回 Err；div_rem_1024 同输入 panic

use pks_db::crypto::big_int::{U256, U512};
use proptest::prelude::*;
use std::cmp::Ordering;

fn u256_from_bytes(b: &[u8]) -> U256 {
    U256::from_bytes_be(b).expect("32 字节应构造合法 U256")
}

fn u512_from_bytes(b: &[u8]) -> U512 {
    U512::from_bytes_be(b).expect("64 字节应构造合法 U512")
}

// ===========================================================================
// div_rem 边界（步骤 B）
// ===========================================================================

/// 除数 = 1：商 = 被除数，余数 = 0。
#[test]
fn div_rem_by_one_returns_dividend_with_zero_remainder() {
    let a = u512_from_bytes(&[0x11u8; 64]);
    let one = u256_from_bytes(&{
        let mut b = [0u8; 32];
        b[31] = 1;
        b
    });

    let (q, r) = a.div_rem(&one);

    assert_eq!(q.compare(&a), Ordering::Equal, "除以 1 商应为被除数");
    assert!(r.is_zero(), "除以 1 余数应为 0");
}

/// 被除数 = 0：商 = 0，余数 = 0。
#[test]
fn div_rem_zero_dividend_yields_zero_quotient_and_remainder() {
    let zero = U512::ZERO;
    let d = u256_from_bytes(&[0x07u8; 32]);

    let (q, r) = zero.div_rem(&d);

    assert!(q.is_zero(), "0/d 商应为 0");
    assert!(r.is_zero(), "0/d 余数应为 0");
}

/// 被除数 < 除数：商 = 0，余数 = 被除数。
#[test]
fn div_rem_smaller_dividend_yields_zero_quotient_and_self_remainder() {
    // 被除数仅低 8 位非零（很小），除数很大
    let mut a_bytes = [0u8; 64];
    a_bytes[63] = 0x05;
    let a = u512_from_bytes(&a_bytes);
    let d = u256_from_bytes(&[0xFFu8; 32]);

    let (q, r) = a.div_rem(&d);

    assert!(q.is_zero(), "被除数<除数商应为 0");
    assert_eq!(r.to_bytes_be()[31], 0x05, "余数应等于被除数低字节");
    assert!(r.lt(&d), "余数应 < 除数");
}

/// 被除数 = 除数（放在低 256 位）：商 = 1，余数 = 0。
#[test]
fn div_rem_dividend_equals_divisor_yields_quotient_one() {
    let d = u256_from_bytes(&[0x2Au8; 32]);
    let a = U512::from_u256(U256::ZERO, d);

    let (q, r) = a.div_rem(&d);

    assert_eq!(
        q.compare(&U512::ONE),
        Ordering::Equal,
        "被除数=除数商应为 1"
    );
    assert!(r.is_zero(), "被除数=除数余数应为 0");
}

// ===========================================================================
// mod_reduce：与 div_rem 余数交叉一致（独立实现互验）
// ===========================================================================

/// mod_reduce 的结果必须 < p，且恒等于 div_rem 的余数（两条独立代码路径互验）。
#[test]
fn mod_reduce_result_below_modulus_and_equals_div_rem_remainder() {
    let a = u512_from_bytes(&[0x6Cu8; 64]);
    let p = u256_from_bytes(&[0x31u8; 32]);

    let reduced = a.mod_reduce(&p);
    let (_, div_rem_r) = a.div_rem(&p);

    assert!(reduced.lt(&p), "mod_reduce 结果应 < p");
    assert_eq!(
        reduced.to_bytes_be(),
        div_rem_r.to_bytes_be(),
        "mod_reduce 与 div_rem 余数必须一致（独立实现互验）"
    );
}

// ===========================================================================
// div_rem_1024 / try_div_rem_1024
// ===========================================================================

/// try_div_rem_1024 正常路径：hi=0 时被除数 = lo（≤ 512 位），商必然 ≤ 512 位。
#[test]
fn try_div_rem_1024_normal_case_returns_correct_quotient_and_remainder() {
    // Arrange — hi=0 保证商 ≤ 512 位（被除数 = lo < 2^512）
    let d = u256_from_bytes(&[0x09u8; 32]);
    let hi = U512::ZERO;
    let lo = u512_from_bytes(&[0x33u8; 64]);

    // Act
    let (q, r) = U512::try_div_rem_1024(&hi, &lo, &d).expect("商 ≤ 512 位应成功");

    // Assert — 余数 < 除数，商非零（lo > d）
    assert!(r.lt(&d), "余数应 < 除数");
    assert!(!q.is_zero(), "商应非零");
}

/// try_div_rem_1024 商超过 512 位时返回 Err（hi 显著大于除数）。
#[test]
fn try_div_rem_1024_returns_err_when_quotient_exceeds_512_bits() {
    let one = u256_from_bytes(&{
        let mut b = [0u8; 32];
        b[31] = 1;
        b
    });
    // hi = 2^256（高位 word=1），divisor=1 → 商 = 2^768 > 2^512
    let hi = U512::from_u256(U256::new(0, 0, 0, 1), U256::ZERO);
    let lo = U512::ZERO;

    let result = U512::try_div_rem_1024(&hi, &lo, &one);

    assert!(result.is_err(), "商超 512 位应返回 Err 而非静默截断");
    let err = result.unwrap_err();
    assert!(
        err.contains("512") || err.contains("exceeds"),
        "错误消息应说明商超 512 位，实际：{err}"
    );
}

/// div_rem_1024 在商超 512 位时 panic（与 try 版的 Err 对应）。
#[test]
fn div_rem_1024_panics_when_quotient_exceeds_512_bits() {
    let one = u256_from_bytes(&{
        let mut b = [0u8; 32];
        b[31] = 1;
        b
    });
    let hi = U512::from_u256(U256::new(0, 0, 0, 1), U256::ZERO);
    let lo = U512::ZERO;

    // 商 = 2^768 > 2^512 → expect panic（禁止 release 静默截断，铁律 9）
    let panicked = std::panic::catch_unwind(|| {
        U512::div_rem_1024(&hi, &lo, &one);
    })
    .is_err();

    assert!(panicked, "div_rem_1024 商超 512 位必须 panic 而非静默截断");
}

// ===========================================================================
// proptest 不变量（步骤 C，≥3）
// ===========================================================================

/// 生成非零 U256（32 字节；若全零则置末字节为 1 保证非零）。
fn nonzero_u256(b: Vec<u8>) -> U256 {
    let mut bytes: [u8; 32] = b.try_into().expect("32 字节");
    if bytes.iter().all(|&x| x == 0) {
        bytes[31] = 1;
    }
    U256::from_bytes_be(&bytes).expect("非零 32 字节应构造合法 U256")
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// C1 余数不变量：对任意被除数与非零除数，余数严格 < 除数。
    #[test]
    fn div_rem_remainder_strictly_less_than_divisor(
        a_bytes in prop::collection::vec(any::<u8>(), 64),
        d_bytes in prop::collection::vec(any::<u8>(), 32)
    ) {
        let a = u512_from_bytes(&a_bytes);
        let d = nonzero_u256(d_bytes);

        let (_q, r) = a.div_rem(&d);
        prop_assert!(r.lt(&d), "余数必须严格 < 除数");
    }

    /// C2 交叉一致：div_rem 的余数恒等于 mod_reduce 的结果（独立实现互验）。
    #[test]
    fn div_rem_remainder_equals_mod_reduce(
        a_bytes in prop::collection::vec(any::<u8>(), 64),
        d_bytes in prop::collection::vec(any::<u8>(), 32)
    ) {
        let a = u512_from_bytes(&a_bytes);
        let d = nonzero_u256(d_bytes);

        let (_, r) = a.div_rem(&d);
        let m = a.mod_reduce(&d);
        prop_assert_eq!(r.to_bytes_be(), m.to_bytes_be(),
            "div_rem 余数必须 == mod_reduce 结果");
    }

    /// C3 除法恒等式：d·q + r == a（d 视为 U512 低 256 位，mul_wide 高半必为 0）。
    #[test]
    fn division_identity_divisor_times_quotient_plus_remainder_equals_dividend(
        a_bytes in prop::collection::vec(any::<u8>(), 64),
        d_bytes in prop::collection::vec(any::<u8>(), 32)
    ) {
        let a = u512_from_bytes(&a_bytes);
        let d = nonzero_u256(d_bytes);

        let (q, r) = a.div_rem(&d);

        // d 作为 U512（低 256 位）
        let d_u512 = U512::from_u256(U256::ZERO, d.clone());
        let (prod_hi, prod_lo) = d_u512.mul_wide(&q);
        // d·q ≤ a < 2^512 ⇒ 高半必为 0
        prop_assert!(prod_hi.is_zero(), "d·q < 2^512 高半应为 0");
        // d·q + r == a
        let r_u512 = U512::from_u256(U256::ZERO, r.clone());
        let sum = prod_lo.add(&r_u512);
        prop_assert_eq!(sum.compare(&a), Ordering::Equal,
            "d·q + r 必须恒等于被除数 a");
    }
}
