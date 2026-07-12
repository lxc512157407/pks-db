//! crypto::field::montgomery::types::fp6 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/montgomery/types/fp6.rs（Fp6Mont 试验类型）。
//! 覆盖目标：100%（new/zero/one/to_u256_triple/add/sub/neg/mul/sqr/inv/
//!   mul_by_v/mul_by_fp2/mul_by_sparse_v_v2/pow_u256 全方法）。
//!
//! 核心策略（对照 fp6.rs 的 Fp6 测试模式）：
//! - 代数恒等式：inv(x)*x ≡ 1、sqr(x) == mul(x,x)、neg(x)+x == zero
//! - mul Karatsuba 正确性（6 次 Fp2Mont::mul 路径）
//! - inv 的 v³=u 规约正确性（源码踩坑点：范数漏乘 u 会导致 Fp12::inv 失败）
//! - mul_by_v 等价于 mul(v)、mul_by_fp2 逐分量乘、mul_by_sparse_v_v2 稀疏乘
//! - pow_u256: pow(0)=1, pow(1)=x
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::montgomery::{Fp2Mont, Fp6Mont};
use proptest::prelude::*;

// ====================================================================
// 辅助构造
// ====================================================================

/// SM9 素数 p（256-bit 奇素数，国标参数）。
fn p() -> U256 {
    Sm9Curve::params().p
}

/// 用 6 个 u64 构造 Fp6Mont：a=(a0,a1), b=(b0,b1), c=(c0,c1)。
fn fp6(a0: u64, a1: u64, b0: u64, b1: u64, c0: u64, c1: u64) -> Fp6Mont {
    Fp6Mont::new(
        (U256::new(a0, 0, 0, 0), U256::new(a1, 0, 0, 0)),
        (U256::new(b0, 0, 0, 0), U256::new(b1, 0, 0, 0)),
        (U256::new(c0, 0, 0, 0), U256::new(c1, 0, 0, 0)),
        p(),
    )
}

/// Fp6Mont 单位元。
fn one() -> Fp6Mont {
    Fp6Mont::one(p())
}

/// Fp6Mont 零元。
fn zero() -> Fp6Mont {
    Fp6Mont::zero(p())
}

/// Fp2Mont 辅助构造。
fn fp2(a: u64, b: u64) -> Fp2Mont {
    Fp2Mont::new(U256::new(a, 0, 0, 0), U256::new(b, 0, 0, 0), p())
}

// ====================================================================
// 构造器：zero / one / to_u256_triple
// ====================================================================

/// zero 的三分量都应为 0。
#[test]
fn fp6mont_zero_components_all_zero() {
    // Act
    let z = zero();

    // Assert — to_u256_triple 还原后全零
    let ((a0, a1), (b0, b1), (c0, c1)) = z.to_u256_triple();
    assert_eq!(a0, U256::ZERO);
    assert_eq!(a1, U256::ZERO);
    assert_eq!(b0, U256::ZERO);
    assert_eq!(b1, U256::ZERO);
    assert_eq!(c0, U256::ZERO);
    assert_eq!(c1, U256::ZERO);
}

/// one 的 a 槽 = (1,0)，b/c 槽为零。
#[test]
fn fp6mont_one_has_identity_layout() {
    // Act
    let o = one();

    // Assert
    let ((a0, a1), (b0, b1), (c0, c1)) = o.to_u256_triple();
    assert_eq!(a0, U256::ONE);
    assert_eq!(a1, U256::ZERO);
    assert_eq!(b0, U256::ZERO);
    assert_eq!(b1, U256::ZERO);
    assert_eq!(c0, U256::ZERO);
    assert_eq!(c1, U256::ZERO);
}

/// new 保存的值与输入一致（通过 to_u256_triple 还原）。
#[test]
fn fp6mont_new_preserves_input_values() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);

    // Act
    let ((a0, a1), (b0, b1), (c0, c1)) = x.to_u256_triple();

    // Assert
    assert_eq!(a0, U256::new(1, 0, 0, 0));
    assert_eq!(a1, U256::new(2, 0, 0, 0));
    assert_eq!(b0, U256::new(3, 0, 0, 0));
    assert_eq!(b1, U256::new(4, 0, 0, 0));
    assert_eq!(c0, U256::new(5, 0, 0, 0));
    assert_eq!(c1, U256::new(6, 0, 0, 0));
}

// ====================================================================
// 加减法：add / sub / neg
// ====================================================================

/// add 是逐分量加法。
#[test]
fn fp6mont_add_componentwise() {
    // Arrange
    let a = fp6(1, 2, 3, 4, 5, 6);
    let b = fp6(10, 20, 30, 40, 50, 60);

    // Act
    let c = a.add(&b);

    // Assert
    let ((a0, a1), (b0, b1), (c0, c1)) = c.to_u256_triple();
    assert_eq!(a0, U256::new(11, 0, 0, 0));
    assert_eq!(a1, U256::new(22, 0, 0, 0));
    assert_eq!(b0, U256::new(33, 0, 0, 0));
    assert_eq!(b1, U256::new(44, 0, 0, 0));
    assert_eq!(c0, U256::new(55, 0, 0, 0));
    assert_eq!(c1, U256::new(66, 0, 0, 0));
}

/// sub 是 add 的逆运算：a + b - b == a。
#[test]
fn fp6mont_sub_is_inverse_of_add() {
    // Arrange
    let a = fp6(100, 200, 300, 400, 500, 600);
    let b = fp6(1, 2, 3, 4, 5, 6);

    // Act
    let result = a.add(&b).sub(&b);

    // Assert
    assert_eq!(result, a, "a + b - b 应还原为 a");
}

/// neg(x) + x == zero（加法逆元）。
#[test]
fn fp6mont_neg_is_additive_inverse() {
    // Arrange
    let x = fp6(7, 8, 9, 10, 11, 12);

    // Act
    let neg_x = x.neg();
    let sum = x.add(&neg_x);

    // Assert
    assert_eq!(sum, zero(), "x + neg(x) 应为零元");
}

// ====================================================================
// 乘法：mul（Karatsuba） / sqr
// ====================================================================

/// sqr(x) == mul(x, x)。
#[test]
fn fp6mont_sqr_equals_mul_self() {
    // Arrange
    let x = fp6(3, 5, 7, 11, 13, 17);

    // Act
    let sqr_result = x.sqr();
    let mul_result = x.mul(&x);

    // Assert
    assert_eq!(sqr_result, mul_result, "sqr(x) 应等于 mul(x, x)");
}

/// mul 满足交换律：a*b == b*a。
#[test]
fn fp6mont_mul_commutative() {
    // Arrange
    let a = fp6(1, 2, 3, 4, 5, 6);
    let b = fp6(7, 8, 9, 10, 11, 12);

    // Act
    let ab = a.mul(&b);
    let ba = b.mul(&a);

    // Assert
    assert_eq!(ab, ba, "Fp6Mont 乘法应满足交换律");
}

/// mul(one, x) == x（单位元）。
#[test]
fn fp6mont_mul_by_one_is_identity() {
    // Arrange
    let x = fp6(42, 99, 123, 456, 789, 321);

    // Act
    let result = one().mul(&x);

    // Assert
    assert_eq!(result, x, "1 * x 应等于 x");
}

/// mul(zero, x) == zero（零元吸收）。
#[test]
fn fp6mont_mul_by_zero_is_zero() {
    // Arrange
    let x = fp6(42, 99, 123, 456, 789, 321);

    // Act
    let result = zero().mul(&x);

    // Assert
    assert_eq!(result, zero(), "0 * x 应为零元");
}

/// 乘法对加法的分配律：a*(b+c) == a*b + a*c。
#[test]
fn fp6mont_mul_distributive_over_add() {
    // Arrange
    let a = fp6(1, 2, 3, 4, 5, 6);
    let b = fp6(7, 8, 9, 10, 11, 12);
    let c = fp6(13, 14, 15, 16, 17, 18);

    // Act
    let left = a.mul(&b.add(&c));
    let right = a.mul(&b).add(&a.mul(&c));

    // Assert
    assert_eq!(left, right, "a*(b+c) 应等于 a*b + a*c");
}

// ====================================================================
// 逆元：inv（v³=u 规约正确性）
// ====================================================================

/// inv(x) * x == one（乘法逆元，核心不变量）。
#[test]
fn fp6mont_inv_is_multiplicative_inverse() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);

    // Act
    let x_inv = x.inv();
    let product = x_inv.mul(&x);

    // Assert
    assert_eq!(product, one(), "inv(x) * x 应为单位元");
}

/// inv(one) == one。
#[test]
fn fp6mont_inv_of_one_is_one() {
    // Act
    let inv_one = one().inv();

    // Assert
    assert_eq!(inv_one, one(), "1 的逆元应为 1");
}

/// inv(inv(x)) == x（双重逆元还原）。
#[test]
fn fp6mont_double_inv_restores_original() {
    // Arrange
    let x = fp6(10, 20, 30, 40, 50, 60);

    // Act
    let double_inv = x.inv().inv();

    // Assert
    assert_eq!(double_inv, x, "inv(inv(x)) 应等于 x");
}

// ====================================================================
// mul_by_v：乘以 v（v³=u 规约）
// ====================================================================

/// mul_by_v(x) 等价于 x * (0 + 1·v + 0·v²)。
#[test]
fn fp6mont_mul_by_v_equals_mul_with_v() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let v = fp6(0, 0, 1, 0, 0, 0); // v = 0 + 1·v + 0·v²

    // Act
    let by_v = x.mul_by_v();
    let by_mul = x.mul(&v);

    // Assert
    assert_eq!(by_v, by_mul, "mul_by_v 应等价于 mul(v)");
}

// ====================================================================
// mul_by_fp2：逐分量 Fp2 标量乘
// ====================================================================

/// mul_by_fp2 对每个分量独立乘以标量。
#[test]
fn fp6mont_mul_by_fp2_correctness() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let scalar = fp2(2, 0); // 标量 2

    // Act
    let result = x.mul_by_fp2(&scalar);

    // Assert — 每个分量 ×2：a=(1,2)→(2,4)，b=(3,4)→(6,8)，c=(5,6)→(10,12)
    let ((a0, a1), (b0, b1), (c0, c1)) = result.to_u256_triple();
    assert_eq!(a0, U256::new(2, 0, 0, 0));
    assert_eq!(a1, U256::new(4, 0, 0, 0));
    assert_eq!(b0, U256::new(6, 0, 0, 0));
    assert_eq!(b1, U256::new(8, 0, 0, 0));
    assert_eq!(c0, U256::new(10, 0, 0, 0));
    assert_eq!(c1, U256::new(12, 0, 0, 0));
}

/// mul_by_fp2(one) == x（标量单位元）。
#[test]
fn fp6mont_mul_by_fp2_one_is_identity() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let fp2_one = Fp2Mont::new(U256::ONE, U256::ZERO, p());

    // Act
    let result = x.mul_by_fp2(&fp2_one);

    // Assert
    assert_eq!(result, x, "mul_by_fp2(1) 应等于 x");
}

// ====================================================================
// mul_by_sparse_v_v2：稀疏乘法（Miller line 热路径）
// ====================================================================

/// mul_by_sparse_v_v2 与完整 mul 结果一致（当稀疏元素只有 b/c 槽时）。
#[test]
fn fp6mont_sparse_mul_matches_full_mul() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    // 稀疏元素 y = y1·v + y2·v²（a 槽为零）
    let y1 = fp2(7, 8);
    let y2 = fp2(9, 10);
    let y_full = Fp6Mont::new(
        (U256::ZERO, U256::ZERO),
        (U256::new(7, 0, 0, 0), U256::new(8, 0, 0, 0)),
        (U256::new(9, 0, 0, 0), U256::new(10, 0, 0, 0)),
        p(),
    );

    // Act
    let sparse_result = x.mul_by_sparse_v_v2(&y1, &y2);
    let full_result = x.mul(&y_full);

    // Assert — 稀疏乘应与完整乘结果一致
    assert_eq!(sparse_result, full_result, "稀疏乘应与完整乘一致");
}

// ====================================================================
// pow_u256：指数幂运算
// ====================================================================

/// pow_u256(0) == one。
#[test]
fn fp6mont_pow_zero_is_one() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let exp_zero = U256::ZERO;

    // Act
    let result = x.pow_u256(&exp_zero);

    // Assert
    assert_eq!(result, one(), "x^0 应为单位元");
}

/// pow_u256(1) == x。
#[test]
fn fp6mont_pow_one_is_self() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let exp_one = U256::ONE;

    // Act
    let result = x.pow_u256(&exp_one);

    // Assert
    assert_eq!(result, x, "x^1 应等于 x");
}

/// pow_u256(2) == sqr(x)。
#[test]
fn fp6mont_pow_two_equals_sqr() {
    // Arrange
    let x = fp6(1, 2, 3, 4, 5, 6);
    let exp_two = U256::new(2, 0, 0, 0);

    // Act
    let pow_result = x.pow_u256(&exp_two);
    let sqr_result = x.sqr();

    // Assert
    assert_eq!(pow_result, sqr_result, "x^2 应等于 sqr(x)");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：对任意 Fp6Mont x（非零），inv(x) * x ≡ 1。
    #[test]
    fn fp6mont_inv_times_self_is_one(
        a0 in 1u64..u64::MAX,
        a1 in 0u64..u64::MAX,
        b0 in 0u64..u64::MAX,
        b1 in 0u64..u64::MAX,
        c0 in 0u64..u64::MAX,
        c1 in 0u64..u64::MAX,
    ) {
        // Arrange — a0 ≥ 1 保证非零
        let x = fp6(a0, a1, b0, b1, c0, c1);

        // Act
        let x_inv = x.inv();
        let product = x_inv.mul(&x);

        // Assert
        prop_assert_eq!(product, one(), "inv(x)*x 应恒等于 1");
    }

    /// 不变量：sqr(x) == mul(x, x)。
    #[test]
    fn fp6mont_sqr_equals_mul_self_invariant(
        a0 in 0u64..u64::MAX,
        a1 in 0u64..u64::MAX,
        b0 in 0u64..u64::MAX,
        b1 in 0u64..u64::MAX,
        c0 in 0u64..u64::MAX,
        c1 in 0u64..u64::MAX,
    ) {
        let x = fp6(a0, a1, b0, b1, c0, c1);

        prop_assert_eq!(x.sqr(), x.mul(&x), "sqr(x) 应恒等于 mul(x,x)");
    }
}
