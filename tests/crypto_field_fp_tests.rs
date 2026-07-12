//! crypto/field/fp.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/fp.rs。
//! 补全已有 sm9_field_algebra_tests.rs 未直接覆盖的分支：
//! - Fp::zero/one/is_zero/new 构造器
//! - Fp::inv 的 safegcd 成功路径 + Fermat fallback 路径（v=0）
//! - Fp::neg 的零元/非零元分支
//! - Fp::mul/sqr 的 SM9_P 路径 + 非 SM9_P 路径（SM2 模数）
//! - Fp2::zero/one/is_zero/new 构造器
//! - Fp2::mul_by_i 独立验证
//! - Fp2::conj 独验证
//! - Fp2::inv 正确性

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{Sm2Curve, Sm9Curve};
use pks_db::crypto::field::{Fp, Fp2};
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

// ====================================================================
// Fp 构造器
// ====================================================================

/// Fp::new 正确存储 v 和 p。
#[test]
fn fp_new_stores_value_and_modulus() {
    // Arrange
    let p = sm9_p();
    let v = U256::new(42, 0, 0, 0);

    // Act
    let fp = Fp::new(v, p);

    // Assert
    assert_eq!(fp.v, v);
    assert_eq!(fp.p, p);
}

/// Fp::zero 构造零元，is_zero 返回 true。
#[test]
fn fp_zero_is_zero_true() {
    // Arrange
    let p = sm9_p();

    // Act
    let zero = Fp::zero(p);

    // Assert
    assert!(zero.is_zero());
    assert_eq!(zero.v, U256::ZERO);
}

/// Fp::one 构造单位元，is_zero 返回 false。
#[test]
fn fp_one_is_zero_false() {
    // Arrange
    let p = sm9_p();

    // Act
    let one = Fp::one(p);

    // Assert
    assert!(!one.is_zero());
    assert_eq!(one.v, U256::ONE);
}

/// Fp 非零元素 is_zero 返回 false。
#[test]
fn fp_non_zero_is_zero_false() {
    // Arrange
    let p = sm9_p();

    // Act
    let val = Fp::new(U256::new(123, 0, 0, 0), p);

    // Assert
    assert!(!val.is_zero());
}

// ====================================================================
// Fp::neg — 零元/非零元分支
// ====================================================================

/// Fp::neg 对零元返回零元（mask 分支：is_zero=true）。
#[test]
fn fp_neg_zero_returns_zero() {
    // Arrange
    let p = sm9_p();
    let zero = Fp::zero(p);

    // Act
    let neg_zero = zero.neg();

    // Assert — 零元的加法逆元仍为零
    assert!(neg_zero.is_zero());
}

/// Fp::neg 对非零元返回正确的加法逆元：a + (-a) = 0。
#[test]
fn fp_neg_non_zero_adds_to_zero() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(100, 0, 0, 0), p);

    // Act
    let neg_a = a.neg();
    let sum = a.add(&neg_a);

    // Assert
    assert!(sum.is_zero(), "a + (-a) 应等于 0");
}

/// Fp::neg 双重取负等于原始值。
#[test]
fn fp_neg_double_negation_is_identity() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(0xDEAD_BEEF, 0, 0, 0), p);

    // Act
    let double_neg = a.neg().neg();

    // Assert
    assert_eq!(double_neg, a);
}

// ====================================================================
// Fp::inv — safegcd 成功路径 + Fermat fallback
// ====================================================================

/// Fp::inv 对非零元素：a * a^(-1) = 1（SM9 模数，safegcd 路径）。
#[test]
fn fp_inv_non_zero_sm9_produces_one_when_multiplied() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(42, 0, 0, 0), p);

    // Act
    let a_inv = a.inv();
    let product = a.mul(&a_inv);

    // Assert
    assert_eq!(product, Fp::one(p), "a * a^(-1) 应等于 1（SM9 路径）");
}

/// Fp::inv 对非零元素：a * a^(-1) = 1（SM2 模数，非 SM9_P 路径）。
#[test]
fn fp_inv_non_zero_sm2_produces_one_when_multiplied() {
    // Arrange
    let p = sm2_p();
    let a = Fp::new(U256::new(42, 0, 0, 0), p);

    // Act
    let a_inv = a.inv();
    let product = a.mul(&a_inv);

    // Assert
    assert_eq!(product, Fp::one(p), "a * a^(-1) 应等于 1（SM2 路径）");
}

/// Fp::inv 对零元走 Fermat fallback（safegcd 返回 None）。
#[test]
fn fp_inv_zero_uses_fermat_fallback() {
    // Arrange
    let p = sm9_p();
    let zero = Fp::zero(p);

    // Act — safegcd 对零返回 None，fallback 到 Fermat
    let result = zero.inv();

    // Assert — 不 panic 即可（零的逆元数学上未定义，但代码不应崩溃）
    // Fermat fallback: 0^(p-2) mod p = 0
    assert!(result.v.is_zero(), "0 的逆元 Fermat fallback 应为 0");
}

// ====================================================================
// Fp::mul / Fp::sqr — SM9_P 路径 vs 非 SM9_P 路径
// ====================================================================

/// Fp::mul 在 SM9 模数上（Montgomery 快速路径）结果正确。
#[test]
fn fp_mul_sm9_modulus_correct() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(3, 0, 0, 0), p);
    let b = Fp::new(U256::new(7, 0, 0, 0), p);

    // Act
    let product = a.mul(&b);

    // Assert — 3 * 7 = 21 mod p
    assert_eq!(product.v, U256::new(21, 0, 0, 0));
}

/// Fp::mul 在 SM2 模数上（非 Montgomery 路径）结果正确。
#[test]
fn fp_mul_sm2_modulus_correct() {
    // Arrange
    let p = sm2_p();
    let a = Fp::new(U256::new(3, 0, 0, 0), p);
    let b = Fp::new(U256::new(7, 0, 0, 0), p);

    // Act
    let product = a.mul(&b);

    // Assert
    assert_eq!(product.v, U256::new(21, 0, 0, 0));
}

/// Fp::sqr 在 SM9 模数上（Montgomery 快速路径）结果正确。
#[test]
fn fp_sqr_sm9_modulus_correct() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(5, 0, 0, 0), p);

    // Act
    let square = a.sqr();

    // Assert — 5² = 25
    assert_eq!(square.v, U256::new(25, 0, 0, 0));
}

/// Fp::sqr 在 SM2 模数上（非 Montgomery 路径）结果正确。
#[test]
fn fp_sqr_sm2_modulus_correct() {
    // Arrange
    let p = sm2_p();
    let a = Fp::new(U256::new(5, 0, 0, 0), p);

    // Act
    let square = a.sqr();

    // Assert
    assert_eq!(square.v, U256::new(25, 0, 0, 0));
}

/// Fp::sqr 等于 Fp::mul(x, x)（SM9 路径）。
#[test]
fn fp_sqr_equals_self_mul_sm9() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(0xCAFE_BABE, 0x1234, 0, 0), p);

    // Act
    let sqr = a.sqr();
    let mul = a.mul(&a);

    // Assert
    assert_eq!(sqr, mul);
}

// ====================================================================
// Fp::add / Fp::sub
// ====================================================================

/// Fp::add 正确计算模加法。
#[test]
fn fp_add_correct() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(10, 0, 0, 0), p);
    let b = Fp::new(U256::new(20, 0, 0, 0), p);

    // Act
    let sum = a.add(&b);

    // Assert
    assert_eq!(sum.v, U256::new(30, 0, 0, 0));
}

/// Fp::sub 正确计算模减法。
#[test]
fn fp_sub_correct() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(30, 0, 0, 0), p);
    let b = Fp::new(U256::new(10, 0, 0, 0), p);

    // Act
    let diff = a.sub(&b);

    // Assert
    assert_eq!(diff.v, U256::new(20, 0, 0, 0));
}

/// Fp::sub 小减大得到模补数（不溢出）。
#[test]
fn fp_sub_smaller_from_larger_wraps_mod() {
    // Arrange
    let p = sm9_p();
    let small = Fp::new(U256::new(5, 0, 0, 0), p);
    let large = Fp::new(U256::new(10, 0, 0, 0), p);

    // Act
    let result = small.sub(&large);

    // Assert — (5 - 10) mod p = p - 5
    let expected = p.sub_mod256(&U256::new(5, 0, 0, 0));
    assert_eq!(result.v, expected);
}

// ====================================================================
// Fp2 构造器
// ====================================================================

/// Fp2::zero 是零元。
#[test]
fn fp2_zero_is_zero_true() {
    // Arrange
    let p = sm9_p();

    // Act
    let zero = Fp2::zero(p);

    // Assert
    assert!(zero.is_zero());
}

/// Fp2::one 是单位元（a=1, b=0）。
#[test]
fn fp2_one_is_zero_false() {
    // Arrange
    let p = sm9_p();

    // Act
    let one = Fp2::one(p);

    // Assert
    assert!(!one.is_zero());
    assert!(one.a == Fp::one(p));
    assert!(one.b.is_zero());
}

/// Fp2::new(a, 0) 的 is_zero 取决于 a。
#[test]
fn fp2_is_zero_requires_both_components_zero() {
    // Arrange
    let p = sm9_p();

    // Act — 只有 a 非零
    let val = Fp2::new(Fp::new(U256::new(1, 0, 0, 0), p), Fp::zero(p));

    // Assert
    assert!(!val.is_zero(), "a 非零时 Fp2 不为零");

    // Act — 只有 b 非零
    let val2 = Fp2::new(Fp::zero(p), Fp::new(U256::new(1, 0, 0, 0), p));

    // Assert
    assert!(!val2.is_zero(), "b 非零时 Fp2 不为零");
}

// ====================================================================
// Fp2::mul_by_i — u-乘法
// ====================================================================

/// Fp2::mul_by_i 对零元返回零元。
#[test]
fn fp2_mul_by_i_zero_returns_zero() {
    // Arrange
    let p = sm9_p();
    let zero = Fp2::zero(p);

    // Act
    let result = zero.mul_by_i();

    // Assert
    assert!(result.is_zero());
}

/// Fp2::mul_by_i 公式验证：(a + bu) * u = -2b + au。
#[test]
fn fp2_mul_by_i_formula_correct() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(3, 0, 0, 0), p);
    let b = Fp::new(U256::new(5, 0, 0, 0), p);
    let x = Fp2::new(a, b);

    // Act
    let result = x.mul_by_i();

    // Assert — -2b + au → a_component = -2b, b_component = a
    let two = Fp::new(U256::new(2, 0, 0, 0), p);
    let expected_a = b.neg().mul(&two); // -2 * 5 = -10
    let expected_b = a; // 3

    assert_eq!(result.a, expected_a, "mul_by_i 的 a 分量应为 -2b");
    assert_eq!(result.b, expected_b, "mul_by_i 的 b 分量应为 a");
}

/// Fp2::mul_by_i 两次等于乘以 u² = -2。
#[test]
fn fp2_mul_by_i_twice_equals_mul_by_neg2() {
    // Arrange
    let p = sm9_p();
    let x = Fp2::new(
        Fp::new(U256::new(7, 0, 0, 0), p),
        Fp::new(U256::new(11, 0, 0, 0), p),
    );

    // Act
    let twice = x.mul_by_i().mul_by_i();
    let neg_two = Fp::new(p.sub_mod256(&U256::new(2, 0, 0, 0)), p);
    let expected = Fp2::new(x.a.mul(&neg_two), x.b.mul(&neg_two));

    // Assert — u² = -2，所以 mul_by_i 两次 = 乘以 -2
    assert_eq!(twice, expected);
}

// ====================================================================
// Fp2::conj — 共轭
// ====================================================================

/// Fp2::conj 公式验证：(a + bu)^conj = a - bu。
#[test]
fn fp2_conj_negates_b_component() {
    // Arrange
    let p = sm9_p();
    let a = Fp::new(U256::new(3, 0, 0, 0), p);
    let b = Fp::new(U256::new(5, 0, 0, 0), p);
    let x = Fp2::new(a, b);

    // Act
    let conj = x.conj();

    // Assert — a 不变，b 取负
    assert_eq!(conj.a, a, "conj 的 a 分量不变");
    assert_eq!(conj.b, b.neg(), "conj 的 b 分量取负");
}

/// Fp2::conj 双重共轭等于原始值。
#[test]
fn fp2_conj_double_is_identity() {
    // Arrange
    let p = sm9_p();
    let x = Fp2::new(
        Fp::new(U256::new(7, 0, 0, 0), p),
        Fp::new(U256::new(11, 0, 0, 0), p),
    );

    // Act
    let double_conj = x.conj().conj();

    // Assert
    assert_eq!(double_conj, x);
}

// ====================================================================
// Fp2::inv — 逆元正确性
// ====================================================================

/// Fp2::inv 满足 x * x^(-1) = 1。
#[test]
fn fp2_inv_product_is_one() {
    // Arrange
    let p = sm9_p();
    let x = Fp2::new(
        Fp::new(U256::new(3, 0, 0, 0), p),
        Fp::new(U256::new(5, 0, 0, 0), p),
    );

    // Act
    let x_inv = x.inv();
    let product = x.mul(&x_inv);

    // Assert
    assert_eq!(product, Fp2::one(p), "x * x^(-1) 应等于 1");
}

/// Fp2::neg 取负正确。
#[test]
fn fp2_neg_correct() {
    // Arrange
    let p = sm9_p();
    let x = Fp2::new(
        Fp::new(U256::new(3, 0, 0, 0), p),
        Fp::new(U256::new(5, 0, 0, 0), p),
    );

    // Act
    let neg_x = x.neg();
    let sum = x.add(&neg_x);

    // Assert
    assert!(sum.is_zero(), "x + (-x) 应等于零");
}

// ====================================================================
// Fp2::sqr — 平方
// ====================================================================

/// Fp2::sqr 等于 Fp2::mul(x, x)。
#[test]
fn fp2_sqr_equals_self_mul() {
    // Arrange
    let p = sm9_p();
    let x = Fp2::new(
        Fp::new(U256::new(7, 0, 0, 0), p),
        Fp::new(U256::new(11, 0, 0, 0), p),
    );

    // Act
    let sqr = x.sqr();
    let mul = x.mul(&x);

    // Assert
    assert_eq!(sqr, mul);
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：Fp::add 满足交换律 a + b = b + a。
    #[test]
    fn fp_add_commutative(a_val in 1u64..10000, b_val in 1u64..10000) {
        let p = sm9_p();
        let a = Fp::new(U256::new(a_val, 0, 0, 0), p);
        let b = Fp::new(U256::new(b_val, 0, 0, 0), p);

        prop_assert_eq!(a.add(&b), b.add(&a));
    }

    /// 不变量：Fp::mul 满足交换律。
    #[test]
    fn fp_mul_commutative(a_val in 1u64..10000, b_val in 1u64..10000) {
        let p = sm9_p();
        let a = Fp::new(U256::new(a_val, 0, 0, 0), p);
        let b = Fp::new(U256::new(b_val, 0, 0, 0), p);

        prop_assert_eq!(a.mul(&b), b.mul(&a));
    }

    /// 不变量：Fp::neg 满足 a + (-a) = 0。
    #[test]
    fn fp_neg_additive_inverse(a_val in 1u64..100000) {
        let p = sm9_p();
        let a = Fp::new(U256::new(a_val, 0, 0, 0), p);

        let neg_a = a.neg();
        let sum = a.add(&neg_a);

        prop_assert!(sum.is_zero());
    }

    /// 不变量：Fp2::inv 满足 x * x^(-1) = 1。
    #[test]
    fn fp2_inv_multiplicative_identity(a_val in 1u64..10000, b_val in 1u64..10000) {
        let p = sm9_p();
        let x = Fp2::new(
            Fp::new(U256::new(a_val, 0, 0, 0), p),
            Fp::new(U256::new(b_val, 0, 0, 0), p),
        );

        let x_inv = x.inv();
        let product = x.mul(&x_inv);

        prop_assert_eq!(product, Fp2::one(p));
    }
}
