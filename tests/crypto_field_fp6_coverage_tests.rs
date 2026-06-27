//! crypto/field/fp6.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/fp6.rs。
//! 覆盖目标：100%（zero/one/is_zero/add/sub/neg/mul/sqr/inv 全方法）。
//!
//! 核心策略：
//! - 代数恒等式验证（x * x^(-1) = 1、sqr == mul(x,x)、neg 加法逆元）
//! - mul 的 Karatsuba 正确性（6 次 Fp2 mul 路径）
//! - inv 的 v³=u 规约正确性（回归 2026-06-21 bug）
//! - 构造器边界（zero/one/is_zero）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2, Fp6};
use proptest::prelude::*;

// ====================================================================
// 辅助
// ====================================================================

fn p() -> U256 {
    Sm9Curve::params().p
}

fn fp2(v_a: u64, v_b: u64) -> Fp2 {
    Fp2::new(
        Fp::new(U256::new(v_a, 0, 0, 0), p()),
        Fp::new(U256::new(v_b, 0, 0, 0), p()),
    )
}

fn fp6(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> Fp6 {
    Fp6 {
        a: fp2(a, b),
        b: fp2(c, d),
        c: fp2(e, f),
    }
}

// ====================================================================
// 构造器
// ====================================================================

/// Fp6::zero 是零元。
#[test]
fn fp6_zero_is_zero_true() {
    let zero = Fp6::zero(p());
    assert!(zero.is_zero());
}

/// Fp6::one 是单位元。
#[test]
fn fp6_one_is_zero_false() {
    let one = Fp6::one(p());
    assert!(!one.is_zero());
    assert!(one.a == Fp2::one(p()));
    assert!(one.b.is_zero());
    assert!(one.c.is_zero());
}

/// Fp6::is_zero 要求三个分量都为零。
#[test]
fn fp6_is_zero_requires_all_components_zero() {
    // 只有 a 非零
    let x = Fp6 {
        a: fp2(1, 0),
        b: Fp2::zero(p()),
        c: Fp2::zero(p()),
    };
    assert!(!x.is_zero());

    // 只有 b 非零
    let x = Fp6 {
        a: Fp2::zero(p()),
        b: fp2(0, 1),
        c: Fp2::zero(p()),
    };
    assert!(!x.is_zero());

    // 只有 c 非零
    let x = Fp6 {
        a: Fp2::zero(p()),
        b: Fp2::zero(p()),
        c: fp2(1, 1),
    };
    assert!(!x.is_zero());
}

// ====================================================================
// add / sub / neg
// ====================================================================

/// Fp6::add 满足交换律。
#[test]
fn fp6_add_commutative() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let y = fp6(7, 8, 9, 10, 11, 12);

    assert_eq!(x.add(&y), y.add(&x));
}

/// Fp6::add 零元是单位元：x + 0 = x。
#[test]
fn fp6_add_zero_is_identity() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let zero = Fp6::zero(p());

    assert_eq!(x.add(&zero), x);
}

/// Fp6::sub 正确：x - x = 0。
#[test]
fn fp6_sub_self_is_zero() {
    let x = fp6(1, 2, 3, 4, 5, 6);

    assert!(x.sub(&x).is_zero());
}

/// Fp6::neg 加法逆元：x + (-x) = 0。
#[test]
fn fp6_neg_additive_inverse() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let neg_x = x.neg();

    assert!(x.add(&neg_x).is_zero());
}

/// Fp6::neg 双重取负等于原始值。
#[test]
fn fp6_neg_double_is_identity() {
    let x = fp6(1, 2, 3, 4, 5, 6);

    assert_eq!(x.neg().neg(), x);
}

// ====================================================================
// mul — Karatsuba 正确性
// ====================================================================

/// Fp6::mul 单位元：x * 1 = x。
#[test]
fn fp6_mul_one_is_identity() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let one = Fp6::one(p());

    assert_eq!(x.mul(&one), x);
}

/// Fp6::mul 零元：x * 0 = 0。
#[test]
fn fp6_mul_zero_is_zero() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let zero = Fp6::zero(p());

    assert!(x.mul(&zero).is_zero());
}

/// Fp6::mul 满足交换律。
#[test]
fn fp6_mul_commutative() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let y = fp6(7, 8, 9, 10, 11, 12);

    assert_eq!(x.mul(&y), y.mul(&x));
}

/// Fp6::mul 满足分配律：x * (y + z) = x*y + x*z。
#[test]
fn fp6_mul_distributive_over_add() {
    let x = fp6(1, 2, 3, 4, 5, 6);
    let y = fp6(7, 8, 9, 10, 11, 12);
    let z = fp6(13, 14, 15, 16, 17, 18);

    let lhs = x.mul(&y.add(&z));
    let rhs = x.mul(&y).add(&x.mul(&z));

    assert_eq!(lhs, rhs);
}

// ====================================================================
// sqr — 平方
// ====================================================================

/// Fp6::sqr 等于 mul(x, x)。
#[test]
fn fp6_sqr_equals_self_mul() {
    let x = fp6(1, 2, 3, 4, 5, 6);

    assert_eq!(x.sqr(), x.mul(&x));
}

/// Fp6::sqr(0) = 0。
#[test]
fn fp6_sqr_zero_is_zero() {
    let zero = Fp6::zero(p());

    assert!(zero.sqr().is_zero());
}

/// Fp6::sqr(1) = 1。
#[test]
fn fp6_sqr_one_is_one() {
    let one = Fp6::one(p());

    assert_eq!(one.sqr(), one);
}

// ====================================================================
// inv — 乘法逆元（关键回归测试）
// ====================================================================

/// Fp6::inv 满足 x * x^(-1) = 1。
#[test]
fn fp6_inv_product_is_one() {
    let x = fp6(1, 2, 3, 4, 5, 6);

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp6::one(p()));
}

/// Fp6::inv 非平凡数据也满足 x * x^(-1) = 1。
#[test]
fn fp6_inv_nontrivial_product_is_one() {
    let x = fp6(0x1234, 0x5678, 0x9ABC, 0xDEF0, 0x1357, 0x2468);

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp6::one(p()));
}

/// Fp6::inv 双重逆等于原始值：(x^(-1))^(-1) = x。
#[test]
fn fp6_inv_double_is_identity() {
    let x = fp6(1, 2, 3, 4, 5, 6);

    assert_eq!(x.inv().inv(), x);
}

/// Fp6::inv(1) = 1。
#[test]
fn fp6_inv_one_is_one() {
    let one = Fp6::one(p());

    assert_eq!(one.inv(), one);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：Fp6::add 满足交换律。
    #[test]
    fn fp6_prop_add_commutative(
        a0 in 1u64..10000, a1 in 1u64..10000,
        b0 in 1u64..10000, b1 in 1u64..10000,
        c0 in 1u64..10000, c1 in 1u64..10000
    ) {
        let x = fp6(a0, a1, b0, b1, c0, c1);
        let y = fp6(c1, c0, b1, b0, a1, a0);

        prop_assert_eq!(x.add(&y), y.add(&x));
    }

    /// 不变量：Fp6::mul 满足交换律。
    #[test]
    fn fp6_prop_mul_commutative(
        a0 in 1u64..1000, a1 in 1u64..1000,
        b0 in 1u64..1000, b1 in 1u64..1000,
        c0 in 1u64..1000, c1 in 1u64..1000
    ) {
        let x = fp6(a0, a1, b0, b1, c0, c1);
        let y = fp6(c1, c0, b1, b0, a1, a0);

        prop_assert_eq!(x.mul(&y), y.mul(&x));
    }

    /// 不变量：Fp6::inv 满足 x * x^(-1) = 1。
    #[test]
    fn fp6_prop_inv_multiplicative_identity(
        a0 in 1u64..1000, a1 in 1u64..1000,
        b0 in 1u64..1000, b1 in 1u64..1000,
        c0 in 1u64..1000, c1 in 1u64..1000
    ) {
        let x = fp6(a0, a1, b0, b1, c0, c1);
        let x_inv = x.inv();
        let product = x.mul(&x_inv);

        prop_assert_eq!(product, Fp6::one(p()));
    }
}
