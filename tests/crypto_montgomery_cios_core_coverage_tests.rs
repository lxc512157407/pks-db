//! crypto/field/montgomery/cios_core.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/montgomery/cios_core.rs。
//! 补全已有 sm9_field_algebra_tests.rs 未覆盖的分支：
//! - to_montgomery/from_montgomery 的非 SM9 模数路径（运行时计算 R²）
//! - montgomery_mul_cios 的非 SM9 模数路径（运行时计算 n0_inv）
//! - 边界值：0、1、p-1 的 Montgomery 运算
//! - montgomery_mul_cios_blocked_experiment 一致性
//! - sqr_mod_fast / mul_mod_fast 边界

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::ec::{Sm2Curve, Sm9Curve};
use pks_db::crypto::field::montgomery;
use proptest::prelude::*;

// ====================================================================
// 辅助
// ====================================================================

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

fn sm2_p() -> U256 {
    Sm2Curve::params().p
}

/// 将任意 U256 规约到 [0, p) 范围。
/// Montgomery 域要求输入 < p；proptest 生成的随机 u64 组合可能 ≥ p，
/// 因此通过 U512 中转做一次模约简。
fn reduce_mod(raw: U256, p: &U256) -> U256 {
    U512::from_u256(U256::ZERO, raw).mod_reduce(p)
}

// ====================================================================
// 非 SM9 模数路径（SM2 prime → is_sm9_p 返回 false）
// ====================================================================

/// to_montgomery/from_montgomery roundtrip 在非 SM9 模数上也正确。
#[test]
fn montgomery_roundtrip_sm2_modulus() {
    // Arrange
    let p = sm2_p();
    let x = U256::new(42, 0, 0, 0);

    // Act
    let mont = montgomery::to_montgomery(&x, &p);
    let back = montgomery::from_montgomery(&mont, &p);

    // Assert
    assert_eq!(back, x, "非 SM9 模数 roundtrip 应正确");
}

/// montgomery_mul_cios 在非 SM9 模数上与 mul_mod 一致。
#[test]
fn montgomery_mul_cios_sm2_matches_mul_mod() {
    // Arrange
    let p = sm2_p();
    let a = U256::new(7, 0, 0, 0);
    let b = U256::new(11, 0, 0, 0);

    // Act — 先转 Montgomery 域再乘
    let am = montgomery::to_montgomery(&a, &p);
    let bm = montgomery::to_montgomery(&b, &p);
    let product_m = montgomery::montgomery_mul_cios(&am, &bm, &p);
    let product = montgomery::from_montgomery(&product_m, &p);

    // Assert
    assert_eq!(
        product,
        a.mul_mod(&b, &p),
        "非 SM9 Montgomery 乘法应等于普通模乘"
    );
}

/// montgomery_sqr_cios 在非 SM9 模数上与 sqr_mod 一致。
#[test]
fn montgomery_sqr_cios_sm2_matches_sqr_mod() {
    // Arrange
    let p = sm2_p();
    let a = U256::new(13, 0, 0, 0);

    // Act
    let am = montgomery::to_montgomery(&a, &p);
    let sqr_m = montgomery::montgomery_sqr_cios(&am, &p);
    let sqr = montgomery::from_montgomery(&sqr_m, &p);

    // Assert
    assert_eq!(sqr, a.sqr_mod(&p));
}

// ====================================================================
// SM9 模数路径（快速路径，编译期预计算常量）
// ====================================================================

/// to_montgomery/from_montgomery roundtrip 在 SM9 模数上正确。
#[test]
fn montgomery_roundtrip_sm9_modulus() {
    let p = sm9_p();
    let x = U256::new(0xDEAD_BEEF, 0x1234, 0x5678, 0x9ABC);

    let mont = montgomery::to_montgomery(&x, &p);
    let back = montgomery::from_montgomery(&mont, &p);

    assert_eq!(back, x);
}

/// montgomery_mul_cios 在 SM9 模数上与 mul_mod 一致。
#[test]
fn montgomery_mul_cios_sm9_matches_mul_mod() {
    let p = sm9_p();
    let a = U256::new(0xCAFE, 0xBABE, 0x1234, 0x5678);
    let b = U256::new(0xDEAD, 0xBEEF, 0x9ABC, 0xDEF0);

    let am = montgomery::to_montgomery(&a, &p);
    let bm = montgomery::to_montgomery(&b, &p);
    let product_m = montgomery::montgomery_mul_cios(&am, &bm, &p);
    let product = montgomery::from_montgomery(&product_m, &p);

    assert_eq!(product, a.mul_mod(&b, &p));
}

// ====================================================================
// 边界值
// ====================================================================

/// Montgomery roundtrip 对 0 保持正确。
#[test]
fn montgomery_roundtrip_zero() {
    let p = sm9_p();

    let mont = montgomery::to_montgomery(&U256::ZERO, &p);
    let back = montgomery::from_montgomery(&mont, &p);

    assert_eq!(back, U256::ZERO);
}

/// Montgomery roundtrip 对 1 保持正确。
#[test]
fn montgomery_roundtrip_one() {
    let p = sm9_p();

    let mont = montgomery::to_montgomery(&U256::ONE, &p);
    let back = montgomery::from_montgomery(&mont, &p);

    assert_eq!(back, U256::ONE);
}

/// Montgomery roundtrip 对 p-1 保持正确。
#[test]
fn montgomery_roundtrip_p_minus_one() {
    let p = sm9_p();
    let p_minus_1 = p.sub_mod256(&U256::ONE);

    let mont = montgomery::to_montgomery(&p_minus_1, &p);
    let back = montgomery::from_montgomery(&mont, &p);

    assert_eq!(back, p_minus_1);
}

/// (p-1)² mod p = 1（Montgomery 域验证）。
#[test]
fn montgomery_p_minus_one_squared_is_one() {
    let p = sm9_p();
    let p_minus_1 = p.sub_mod256(&U256::ONE);

    let am = montgomery::to_montgomery(&p_minus_1, &p);
    let sqr_m = montgomery::montgomery_sqr_cios(&am, &p);
    let sqr = montgomery::from_montgomery(&sqr_m, &p);

    assert_eq!(sqr, U256::ONE, "(p-1)² mod p = 1");
}

/// 0 * 0 = 0（Montgomery 域）。
#[test]
fn montgomery_mul_zero_zero_is_zero() {
    let p = sm9_p();

    let zm = montgomery::to_montgomery(&U256::ZERO, &p);
    let product = montgomery::montgomery_mul_cios(&zm, &zm, &p);
    let result = montgomery::from_montgomery(&product, &p);

    assert_eq!(result, U256::ZERO);
}

// ====================================================================
// mul_mod_fast / sqr_mod_fast 边界
// ====================================================================

/// mul_mod_fast 对 0 返回 0。
#[test]
fn mul_mod_fast_zero_returns_zero() {
    let p = sm9_p();

    assert_eq!(
        montgomery::mul_mod_fast(&U256::ZERO, &U256::ZERO, &p),
        U256::ZERO
    );
    assert_eq!(
        montgomery::mul_mod_fast(&U256::new(42, 0, 0, 0), &U256::ZERO, &p),
        U256::ZERO
    );
}

/// mul_mod_fast 对 1 * x = x。
#[test]
fn mul_mod_fast_one_is_identity() {
    let p = sm9_p();
    let x = U256::new(42, 0, 0, 0);

    assert_eq!(montgomery::mul_mod_fast(&U256::ONE, &x, &p), x);
}

/// mul_mod_fast 与 U256::mul_mod 一致。
#[test]
fn mul_mod_fast_matches_mul_mod() {
    let p = sm9_p();
    let a = U256::new(0xCAFE, 0xBABE, 0, 0);
    let b = U256::new(0xDEAD, 0xBEEF, 0, 0);

    assert_eq!(montgomery::mul_mod_fast(&a, &b, &p), a.mul_mod(&b, &p));
}

/// sqr_mod_fast 对 0 返回 0。
#[test]
fn sqr_mod_fast_zero_returns_zero() {
    let p = sm9_p();

    assert_eq!(montgomery::sqr_mod_fast(&U256::ZERO, &p), U256::ZERO);
}

/// sqr_mod_fast 对 1 返回 1。
#[test]
fn sqr_mod_fast_one_returns_one() {
    let p = sm9_p();

    assert_eq!(montgomery::sqr_mod_fast(&U256::ONE, &p), U256::ONE);
}

/// sqr_mod_fast 与 U256::sqr_mod 一致。
#[test]
fn sqr_mod_fast_matches_sqr_mod() {
    let p = sm9_p();
    let a = U256::new(0xCAFE, 0xBABE, 0x1234, 0x5678);

    assert_eq!(montgomery::sqr_mod_fast(&a, &p), a.sqr_mod(&p));
}

// ====================================================================
// mul_wide_fast
// ====================================================================

/// mul_wide_fast 与 U256::mul_wide 一致。
#[test]
fn mul_wide_fast_matches_reference() {
    let a = U256::new(u64::MAX, u64::MAX, u64::MAX, u64::MAX);
    let b = U256::new(u64::MAX, 0, 0, 0);

    let fast = montgomery::mul_wide_fast(&a, &b);
    let reference = a.mul_wide(&b).words;

    assert_eq!(fast, reference);
}

// ====================================================================
// montgomery_mul_cios_blocked_experiment 一致性
// ====================================================================

/// montgomery_mul_cios_blocked_experiment 与 montgomery_mul_cios 一致。
#[test]
fn montgomery_blocked_experiment_matches_main() {
    let p = sm9_p();
    let a = U256::new(0xCAFE, 0xBABE, 0x1234, 0x5678);
    let b = U256::new(0xDEAD, 0xBEEF, 0x9ABC, 0xDEF0);

    let am = montgomery::to_montgomery(&a, &p);
    let bm = montgomery::to_montgomery(&b, &p);

    let main_result = montgomery::montgomery_mul_cios(&am, &bm, &p);
    let blocked_result = montgomery::montgomery_mul_cios_blocked_experiment(&am, &bm, &p);

    assert_eq!(main_result, blocked_result);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：to_montgomery → from_montgomery roundtrip 保持一致（SM9 模数）。
    /// 注意：Montgomery 域要求输入 < p，所以先取模。
    #[test]
    fn mont_roundtrip_sm9(w0: u64, w1: u64, w2: u64, w3: u64) {
        let p = sm9_p();
        let raw = U256::new(w0, w1, w2, w3);
        let x = reduce_mod(raw, &p);

        let mont = montgomery::to_montgomery(&x, &p);
        let back = montgomery::from_montgomery(&mont, &p);

        prop_assert_eq!(back, x);
    }

    /// 不变量：montgomery_mul_cios 等于 mul_mod_fast（SM9 模数）。
    #[test]
    fn mont_mul_equals_mul_mod_sm9(w0: u64, w1: u64, w2: u64, w3: u64) {
        let p = sm9_p();
        let a_raw = U256::new(w0, w1, w2, w3);
        let b_raw = U256::new(w3, w2, w1, w0);
        let a = reduce_mod(a_raw, &p);
        let b = reduce_mod(b_raw, &p);

        let am = montgomery::to_montgomery(&a, &p);
        let bm = montgomery::to_montgomery(&b, &p);
        let product_m = montgomery::montgomery_mul_cios(&am, &bm, &p);
        let product = montgomery::from_montgomery(&product_m, &p);

        prop_assert_eq!(product, a.mul_mod(&b, &p));
    }

    /// 不变量：montgomery_sqr_cios 等于 sqr_mod（SM2 模数，非 SM9 路径）。
    #[test]
    fn mont_sqr_sm2_matches_sqr_mod(w0: u64, w1: u64, w2: u64, w3: u64) {
        let p = sm2_p();
        let raw = U256::new(w0, w1, w2, w3);
        let a = reduce_mod(raw, &p);

        let am = montgomery::to_montgomery(&a, &p);
        let sqr_m = montgomery::montgomery_sqr_cios(&am, &p);
        let sqr = montgomery::from_montgomery(&sqr_m, &p);

        prop_assert_eq!(sqr, a.sqr_mod(&p));
    }
}
