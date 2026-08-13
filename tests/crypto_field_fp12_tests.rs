#![allow(clippy::too_many_arguments)]
//! crypto/field/fp12.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/fp12.rs。
//! 覆盖目标：100%（zero/one/is_zero/add/sub/mul/sqr/inv/frobenius/pow/pow_u512/
//!   mul_by_line/pow_u128/conj/frobenius_p/frobenius_p2/frobenius_p3 + LineEval struct）。
//!
//! 核心策略：
//! - 代数恒等式验证（x * x^(-1) = 1、sqr == mul(x,x)、共轭同态）
//! - mul 的正确性（Karatsuba 技巧：3 次 Fp6 mul 替代 4 次）
//! - inv 的 norm 公式正确性（w²=v 规约）
//! - mul_by_line 稀疏乘法正确性（LineEval 仅 3 个 Fp2 槽位）
//! - Frobenius 系列方法一致性（frobenius_p == frobenius, frobenius_p2 == frobenius², frobenius_p3 == frobenius³）

use pks_db::crypto::big_int::{U256, U512};
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2, Fp6, Fp12, LineEval};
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

fn fp12(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    b0: u64,
    b1: u64,
    b2: u64,
    b3: u64,
    b4: u64,
    b5: u64,
) -> Fp12 {
    Fp12 {
        a: fp6(a0, a1, a2, a3, a4, a5),
        b: fp6(b0, b1, b2, b3, b4, b5),
    }
}

fn line_eval(a: u64, aa: u64, b: u64, bb: u64, c: u64, cc: u64) -> LineEval {
    LineEval {
        a: fp2(a, aa),
        b: fp2(b, bb),
        c: fp2(c, cc),
    }
}

/// 非平凡 Fp12 元素（所有 12 个 Fp2 分量均非零）
fn nontrivial() -> Fp12 {
    fp12(1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12)
}

// ====================================================================
// 构造器
// ====================================================================

/// Fp12::zero 是零元。
#[test]
fn fp12_zero_is_zero_true() {
    let zero = Fp12::zero(p());
    assert!(zero.is_zero());
}

/// Fp12::one 不是零元，且结构为 a=1, b=0。
#[test]
fn fp12_one_is_not_zero() {
    let one = Fp12::one(p());
    assert!(!one.is_zero());
    assert_eq!(one.a, Fp6::one(p()));
    assert!(one.b.is_zero());
}

/// Fp12::is_zero 要求两个 Fp6 分量都为零。
#[test]
fn fp12_is_zero_requires_both_components_zero() {
    // 只有 a 非零
    let x = Fp12 {
        a: nontrivial().a,
        b: Fp6::zero(p()),
    };
    assert!(!x.is_zero());

    // 只有 b 非零
    let x = Fp12 {
        a: Fp6::zero(p()),
        b: nontrivial().b,
    };
    assert!(!x.is_zero());
}

// ====================================================================
// add / sub
// ====================================================================

/// Fp12::add 满足交换律。
#[test]
fn fp12_add_commutative() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    assert_eq!(x.add(&y), y.add(&x));
}

/// Fp12::add 零元是单位元：x + 0 = x。
#[test]
fn fp12_add_zero_is_identity() {
    let x = nontrivial();
    let zero = Fp12::zero(p());

    assert_eq!(x.add(&zero), x);
}

/// Fp12::sub 正确：x - x = 0。
#[test]
fn fp12_sub_self_is_zero() {
    let x = nontrivial();

    assert!(x.sub(&x).is_zero());
}

/// Fp12::add/sub 可逆：x - y + y = x。
#[test]
fn fp12_sub_add_inverse() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    assert_eq!(x.sub(&y).add(&y), x);
}

// ====================================================================
// mul — Karatsuba 3-mul 技巧
// ====================================================================

/// Fp12::mul 单位元：x * 1 = x。
#[test]
fn fp12_mul_one_is_identity() {
    let x = nontrivial();
    let one = Fp12::one(p());

    assert_eq!(x.mul(&one), x);
}

/// Fp12::mul 零元：x * 0 = 0。
#[test]
fn fp12_mul_zero_is_zero() {
    let x = nontrivial();
    let zero = Fp12::zero(p());

    assert!(x.mul(&zero).is_zero());
}

/// Fp12::mul 满足交换律。
#[test]
fn fp12_mul_commutative() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    assert_eq!(x.mul(&y), y.mul(&x));
}

/// Fp12::mul 满足分配律：x * (y + z) = x*y + x*z。
#[test]
fn fp12_mul_distributive_over_add() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);
    let z = fp12(25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36);

    let lhs = x.mul(&y.add(&z));
    let rhs = x.mul(&y).add(&x.mul(&z));

    assert_eq!(lhs, rhs);
}

/// Fp12::mul 满足结合律：(x * y) * z = x * (y * z)。
#[test]
fn fp12_mul_associative() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);
    let z = fp12(25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36);

    let lhs = x.mul(&y).mul(&z);
    let rhs = x.mul(&y.mul(&z));

    assert_eq!(lhs, rhs);
}

// ====================================================================
// sqr — 平方
// ====================================================================

/// Fp12::sqr 等于 mul(x, x)。
#[test]
fn fp12_sqr_equals_self_mul() {
    let x = nontrivial();

    assert_eq!(x.sqr(), x.mul(&x));
}

/// Fp12::sqr(0) = 0。
#[test]
fn fp12_sqr_zero_is_zero() {
    let zero = Fp12::zero(p());

    assert!(zero.sqr().is_zero());
}

/// Fp12::sqr(1) = 1。
#[test]
fn fp12_sqr_one_is_one() {
    let one = Fp12::one(p());

    assert_eq!(one.sqr(), one);
}

/// Fp12::sqr 不同元素不同结果（非退化）。
#[test]
fn fp12_sqr_different_inputs_different_outputs() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    assert_ne!(x.sqr(), y.sqr());
}

// ====================================================================
// inv — 乘法逆元（w²=v 规约正确性）
// ====================================================================

/// Fp12::inv 满足 x * x^(-1) = 1。
#[test]
fn fp12_inv_product_is_one() {
    let x = nontrivial();

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp12::one(p()));
}

/// Fp12::inv 非平凡数据也满足 x * x^(-1) = 1。
#[test]
fn fp12_inv_nontrivial_product_is_one() {
    let x = fp12(
        0x1234, 0x5678, 0x9ABC, 0xDEF0, 0x1357, 0x2468, 0x369C, 0x48B0, 0x5A1E, 0x6C32, 0x7E46,
        0x805A,
    );

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp12::one(p()));
}

/// Fp12::inv 双重逆等于原始值：(x^(-1))^(-1) = x。
#[test]
fn fp12_inv_double_is_identity() {
    let x = nontrivial();

    assert_eq!(x.inv().inv(), x);
}

/// Fp12::inv(1) = 1。
#[test]
fn fp12_inv_one_is_one() {
    let one = Fp12::one(p());

    assert_eq!(one.inv(), one);
}

/// Fp12::inv 仅实部非零也正确（b=0 则 inv(a) = 1/a）。
#[test]
fn fp12_inv_real_only_correct() {
    // b=0 时 norm = a²，inv = a / a² = 1/a
    let x = Fp12 {
        a: fp6(1, 2, 3, 4, 5, 6),
        b: Fp6::zero(p()),
    };

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp12::one(p()));
}

/// Fp12::inv 仅虚部非零也正确（a=0 则 inv(b·w) = -b·w / (b²·v)）。
#[test]
fn fp12_inv_imaginary_only_correct() {
    // a=0, b≠0, inv = -b·w / (b²·v)
    let x = Fp12 {
        a: Fp6::zero(p()),
        b: fp6(1, 2, 3, 4, 5, 6),
    };

    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    assert_eq!(product, Fp12::one(p()));
}

// ====================================================================
// frobenius — Frobenius 自同构
// ====================================================================

/// Fp12::frobenius 零元映射到零元。
#[test]
fn fp12_frobenius_zero_is_zero() {
    let zero = Fp12::zero(p());

    assert!(zero.frobenius().is_zero());
}

/// Fp12::frobenius 单位元映射到单位元。
#[test]
fn fp12_frobenius_one_is_one() {
    let one = Fp12::one(p());

    assert_eq!(one.frobenius(), one);
}

/// Fp12::frobenius 是同态：fr(x * y) = fr(x) * fr(y)。
#[test]
fn fp12_frobenius_multiplicative_homomorphism() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    let lhs = x.mul(&y).frobenius();
    let rhs = x.frobenius().mul(&y.frobenius());

    assert_eq!(lhs, rhs);
}

/// Fp12::frobenius 确定性：相同输入相同输出。
#[test]
fn fp12_frobenius_deterministic() {
    let x = nontrivial();

    let f1 = x.frobenius();
    let f2 = x.frobenius();

    assert_eq!(f1, f2);
}

// ====================================================================
// pow / pow_u512 / pow_u128 — 幂运算
// ====================================================================

/// Fp12::pow 0 次幂 = 1。
#[test]
fn fp12_pow_zero_is_one() {
    let x = nontrivial();
    let exp = U256::new(0, 0, 0, 0);

    assert_eq!(x.pow(&exp), Fp12::one(p()));
}

/// Fp12::pow 1 次幂 = 自身。
#[test]
fn fp12_pow_one_is_self() {
    let x = nontrivial();
    let exp = U256::new(1, 0, 0, 0);

    assert_eq!(x.pow(&exp), x);
}

/// Fp12::pow 2 次幂 = sqr。
#[test]
fn fp12_pow_two_equals_sqr() {
    let x = nontrivial();
    let exp = U256::new(2, 0, 0, 0);

    assert_eq!(x.pow(&exp), x.sqr());
}

/// Fp12::pow 乘法性质：x^(a+b) = x^a * x^b。
#[test]
fn fp12_pow_additive_exponent() {
    let x = nontrivial();
    let a = U256::new(3, 0, 0, 0);
    let b = U256::new(5, 0, 0, 0);
    let a_plus_b = U256::new(8, 0, 0, 0);

    let lhs = x.pow(&a_plus_b);
    let rhs = x.pow(&a).mul(&x.pow(&b));

    assert_eq!(lhs, rhs);
}

/// Fp12::pow_u512 0 次幂 = 1。
#[test]
fn fp12_pow_u512_zero_is_one() {
    let x = nontrivial();

    assert_eq!(x.pow_u512(&U512::ZERO), Fp12::one(p()));
}

/// Fp12::pow_u512 1 次幂 = 自身。
#[test]
fn fp12_pow_u512_one_is_self() {
    let x = nontrivial();

    assert_eq!(x.pow_u512(&U512::ONE), x);
}

/// Fp12::pow_u128 0 次幂 = 1。
#[test]
fn fp12_pow_u128_zero_is_one() {
    let x = nontrivial();

    assert_eq!(x.pow_u128(0), Fp12::one(p()));
}

/// Fp12::pow_u128 1 次幂 = 自身。
#[test]
fn fp12_pow_u128_one_is_self() {
    let x = nontrivial();

    assert_eq!(x.pow_u128(1), x);
}

/// Fp12::pow_u128 2 次幂 = sqr。
#[test]
fn fp12_pow_u128_two_equals_sqr() {
    let x = nontrivial();

    assert_eq!(x.pow_u128(2), x.sqr());
}

/// Fp12::pow_u128 大指数正确且与乘法一致性。
#[test]
fn fp12_pow_u128_large_exponent_consistent() {
    let x = nontrivial();

    // 验证 pow(x, 5) = x * sqr(x) * sqr(x)
    let expected = x.mul(&x.sqr()).mul(&x.sqr());
    assert_eq!(x.pow_u128(5), expected);
}

// ====================================================================
// conj — 共轭
// ====================================================================

/// Fp12::conj 双重共轭等于原始值。
#[test]
fn fp12_conj_double_is_identity() {
    let x = nontrivial();

    assert_eq!(x.conj().conj(), x);
}

/// Fp12::conj 零元共轭 = 零元。
#[test]
fn fp12_conj_zero_is_zero() {
    let zero = Fp12::zero(p());

    assert!(zero.conj().is_zero());
}

/// Fp12::conj 单位元共轭 = 单位元。
#[test]
fn fp12_conj_one_is_one() {
    let one = Fp12::one(p());

    assert_eq!(one.conj(), one);
}

/// Fp12::conj 加法同态：conj(x + y) = conj(x) + conj(y)。
#[test]
fn fp12_conj_additive_homomorphism() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    let lhs = x.add(&y).conj();
    let rhs = x.conj().add(&y.conj());

    assert_eq!(lhs, rhs);
}

/// Fp12::conj 乘法同态：conj(x * y) = conj(x) * conj(y)。
#[test]
fn fp12_conj_multiplicative_homomorphism() {
    let x = nontrivial();
    let y = fp12(13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24);

    let lhs = x.mul(&y).conj();
    let rhs = x.conj().mul(&y.conj());

    assert_eq!(lhs, rhs);
}

// ====================================================================
// frobenius_p / frobenius_p2 / frobenius_p3 — 便捷别名
// ====================================================================

/// Fp12::frobenius_p 等价于 frobenius()。
#[test]
fn fp12_frobenius_p_equals_frobenius() {
    let x = nontrivial();

    assert_eq!(x.frobenius_p(), x.frobenius());
}

/// Fp12::frobenius_p2 等价于 frobenius 两次。
#[test]
fn fp12_frobenius_p2_equals_frobenius_twice() {
    let x = nontrivial();

    assert_eq!(x.frobenius_p2(), x.frobenius().frobenius());
}

/// Fp12::frobenius_p3 等价于 frobenius 三次。
#[test]
fn fp12_frobenius_p3_equals_frobenius_thrice() {
    let x = nontrivial();

    assert_eq!(x.frobenius_p3(), x.frobenius().frobenius().frobenius());
}

// ====================================================================
// mul_by_line — 稀疏线函数乘法（R-ate Miller loop 核心）
// ====================================================================

/// Fp12::mul_by_line 确定性：相同输入相同输出。
#[test]
fn fp12_mul_by_line_deterministic() {
    let x = nontrivial();
    let l = line_eval(1, 2, 3, 4, 5, 6);

    let r1 = x.mul_by_line(&l);
    let r2 = x.mul_by_line(&l);

    assert_eq!(r1, r2);
}

/// Fp12::mul_by_line 全零线函数结果为零。
#[test]
fn fp12_mul_by_line_zero_line_is_zero() {
    let x = nontrivial();
    let l = LineEval {
        a: Fp2::zero(p()),
        b: Fp2::zero(p()),
        c: Fp2::zero(p()),
    };

    assert!(x.mul_by_line(&l).is_zero());
}

/// Fp12::mul_by_line 非零线函数结果非零。
#[test]
fn fp12_mul_by_line_nontrivial_line_is_nontrivial() {
    let x = nontrivial();
    let l = line_eval(1, 2, 3, 4, 5, 6);

    assert!(!x.mul_by_line(&l).is_zero());
}

/// Fp12::mul_by_line 不同线函数不同结果。
#[test]
fn fp12_mul_by_line_different_lines_different() {
    let x = nontrivial();
    let l1 = line_eval(1, 2, 3, 4, 5, 6);
    let l2 = line_eval(7, 8, 9, 10, 11, 12);

    assert_ne!(x.mul_by_line(&l1), x.mul_by_line(&l2));
}

/// Fp12::mul_by_line 对单位元：1 * line 结果非零。
#[test]
fn fp12_mul_by_line_one_times_line_is_nontrivial() {
    let one = Fp12::one(p());
    let l = line_eval(1, 2, 3, 4, 5, 6);

    assert!(!one.mul_by_line(&l).is_zero());
}

/// Fp12::mul_by_line 只有 a 系数非零的线函数。
#[test]
fn fp12_mul_by_line_only_a_coefficient() {
    let x = nontrivial();
    let l = LineEval {
        a: fp2(1, 2),
        b: Fp2::zero(p()),
        c: Fp2::zero(p()),
    };

    assert!(!x.mul_by_line(&l).is_zero());
}

/// Fp12::mul_by_line 只有 b/c 系数非零的线函数。
#[test]
fn fp12_mul_by_line_only_bc_coefficients() {
    let x = nontrivial();
    let l = LineEval {
        a: Fp2::zero(p()),
        b: fp2(3, 4),
        c: fp2(5, 6),
    };

    assert!(!x.mul_by_line(&l).is_zero());
}

/// Fp12::mul_by_line 零元乘线 = 零。
#[test]
fn fp12_mul_by_line_zero_element_times_line_is_zero() {
    let zero = Fp12::zero(p());
    let l = line_eval(1, 2, 3, 4, 5, 6);

    assert!(zero.mul_by_line(&l).is_zero());
}

// ====================================================================
// LineEval struct — 结构体完整性
// ====================================================================

/// LineEval 字段可以构造并访问。
#[test]
fn line_eval_construction_and_field_access() {
    let l = LineEval {
        a: fp2(1, 2),
        b: fp2(3, 4),
        c: fp2(5, 6),
    };

    assert_eq!(l.a, fp2(1, 2));
    assert_eq!(l.b, fp2(3, 4));
    assert_eq!(l.c, fp2(5, 6));
}

/// LineEval 派生 Clone（独立副本）。
#[test]
fn line_eval_clone_is_independent() {
    let l = LineEval {
        a: fp2(1, 2),
        b: fp2(3, 4),
        c: fp2(5, 6),
    };
    let l2 = l;
    let l3 = l2;

    assert_eq!(l2.a, fp2(1, 2));
    assert_eq!(l3.a, fp2(1, 2));
}

/// LineEval 派生 Debug（格式化不 panic）。
#[test]
fn line_eval_debug_formats() {
    let l = LineEval {
        a: fp2(1, 2),
        b: fp2(3, 4),
        c: fp2(5, 6),
    };

    let s = format!("{:?}", l);
    assert!(!s.is_empty());
}

// ====================================================================
// Fp12 结构体完整性
// ====================================================================

/// Fp12 派生 Clone：独立副本相等。
#[test]
fn fp12_clone_produces_equal_copy() {
    let x = nontrivial();
    let y = x;
    assert_eq!(y, x);
}

/// Fp12 派生 Copy：赋值后原值仍可用。
#[test]
fn fp12_copy_allows_reuse() {
    let x = nontrivial();
    let y = x;
    let z = y; // y 是 Copy，赋值后 x 仍可用

    assert_eq!(x, z);
}

/// Fp12 派生 Debug（格式化不 panic）。
#[test]
fn fp12_debug_formats() {
    let x = nontrivial();
    let s = format!("{:?}", x);
    assert!(!s.is_empty());
}

/// Fp12 派生 PartialEq：相等检测。
#[test]
fn fp12_eq_reflexive() {
    let x = nontrivial();
    assert_eq!(x, x);
}

/// Fp12 派生 PartialEq：不相等检测。
#[test]
fn fp12_eq_different() {
    let x = nontrivial();
    let y = fp12(99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99);
    assert_ne!(x, y);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：Fp12::add 满足交换律。
    #[test]
    fn fp12_prop_add_commutative(
        a0 in 1u64..1000, a1 in 1u64..1000,
        a2 in 1u64..1000, a3 in 1u64..1000,
        a4 in 1u64..1000, a5 in 1u64..1000,
        b0 in 1u64..1000, b1 in 1u64..1000,
        b2 in 1u64..1000, b3 in 1u64..1000,
        b4 in 1u64..1000, b5 in 1u64..1000,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);
        let y = fp12(b5, b4, b3, b2, b1, b0, a5, a4, a3, a2, a1, a0);

        prop_assert_eq!(x.add(&y), y.add(&x));
    }

    /// 不变量：Fp12::mul 满足交换律。
    #[test]
    fn fp12_prop_mul_commutative(
        a0 in 1u64..500, a1 in 1u64..500,
        a2 in 1u64..500, a3 in 1u64..500,
        a4 in 1u64..500, a5 in 1u64..500,
        b0 in 1u64..500, b1 in 1u64..500,
        b2 in 1u64..500, b3 in 1u64..500,
        b4 in 1u64..500, b5 in 1u64..500,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);
        let y = fp12(b5, b4, b3, b2, b1, b0, a5, a4, a3, a2, a1, a0);

        prop_assert_eq!(x.mul(&y), y.mul(&x));
    }

    /// 不变量：Fp12::inv 满足 x * x^(-1) = 1。
    #[test]
    fn fp12_prop_inv_multiplicative_identity(
        a0 in 1u64..500, a1 in 1u64..500,
        a2 in 1u64..500, a3 in 1u64..500,
        a4 in 1u64..500, a5 in 1u64..500,
        b0 in 1u64..500, b1 in 1u64..500,
        b2 in 1u64..500, b3 in 1u64..500,
        b4 in 1u64..500, b5 in 1u64..500,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);
        let x_inv = x.inv();
        let product = x.mul(&x_inv);

        prop_assert_eq!(product, Fp12::one(p()));
    }

    /// 不变量：Fp12::sqr 等于 mul(x, x)。
    #[test]
    fn fp12_prop_sqr_equals_self_mul(
        a0 in 1u64..500, a1 in 1u64..500,
        a2 in 1u64..500, a3 in 1u64..500,
        a4 in 1u64..500, a5 in 1u64..500,
        b0 in 1u64..500, b1 in 1u64..500,
        b2 in 1u64..500, b3 in 1u64..500,
        b4 in 1u64..500, b5 in 1u64..500,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);

        prop_assert_eq!(x.sqr(), x.mul(&x));
    }

    /// 不变量：Fp12::conj 加法同态：conj(x + y) = conj(x) + conj(y)。
    #[test]
    fn fp12_prop_conj_additive_homomorphism(
        a0 in 1u64..1000, a1 in 1u64..1000,
        a2 in 1u64..1000, a3 in 1u64..1000,
        a4 in 1u64..1000, a5 in 1u64..1000,
        b0 in 1u64..1000, b1 in 1u64..1000,
        b2 in 1u64..1000, b3 in 1u64..1000,
        b4 in 1u64..1000, b5 in 1u64..1000,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);
        let y = fp12(b5, b4, b3, b2, b1, b0, a5, a4, a3, a2, a1, a0);

        let lhs = x.add(&y).conj();
        let rhs = x.conj().add(&y.conj());

        prop_assert_eq!(lhs, rhs);
    }

    /// 不变量：Fp12::pow_u128 满足 x^(a+b) = x^a * x^b。
    #[test]
    fn fp12_prop_pow_u128_additive_exponent(
        a0 in 1u64..500, a1 in 1u64..500,
        a2 in 1u64..500, a3 in 1u64..500,
        a4 in 1u64..500, a5 in 1u64..500,
        b0 in 1u64..500, b1 in 1u64..500,
        b2 in 1u64..500, b3 in 1u64..500,
        b4 in 1u64..500, b5 in 1u64..500,
        ea in 1u128..10, eb in 1u128..10,
    ) {
        let x = fp12(a0, a1, a2, a3, a4, a5, b0, b1, b2, b3, b4, b5);

        let lhs = x.pow_u128(ea + eb);
        let rhs = x.pow_u128(ea).mul(&x.pow_u128(eb));

        prop_assert_eq!(lhs, rhs);
    }
}
