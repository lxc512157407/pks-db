//! crypto/field/montgomery/types/fp2.rs 覆盖率驱动测试
//!
//! 补充 sm9_field_algebra_tests.rs 已有的 Fp2Mont 操作的测试，
//! 覆盖 inv、mul_fp、pow_u256 及独立代数性质验证。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::montgomery::Fp2Mont;

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

// ====================================================================
// inv — 逆元
// ====================================================================

/// x * x.inv() = 1
#[test]
fn fp2_mont_inv_correctness() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(
        U256::new(0xCAFE, 0xBABE, 0x1234, 0x5678),
        U256::new(0xDEAD, 0xBEEF, 0x9ABC, 0xDEF0),
        p,
    );

    // Act
    let inv = x.inv();
    let product = x.mul(&inv);

    // Assert
    let one = Fp2Mont::one(p).to_u256_pair();
    assert_eq!(product.to_u256_pair(), one, "x * inv(x) 应等于 1");
}

/// 1 的逆元是 1
#[test]
fn fp2_mont_inv_of_one_is_one() {
    // Arrange
    let p = sm9_p();
    let one = Fp2Mont::one(p);

    // Act
    let inv = one.inv();

    // Assert
    assert_eq!(inv.to_u256_pair(), one.to_u256_pair(), "1 的逆元应为 1");
}

/// 纯虚数类型 (0, b) 的逆元验证
#[test]
fn fp2_mont_inv_pure_imaginary() {
    // Arrange — (0, 2) 的逆 = (0, (2*b)^(-1) * (-b)) 即 (0, (2b)^-1 * -b)
    let p = sm9_p();
    // 使用小值确保可逆
    let b_val = U256::new(2, 0, 0, 0);
    let x = Fp2Mont::new(U256::ZERO, b_val, p);

    // Act
    let inv = x.inv();
    let product = x.mul(&inv);

    // Assert
    assert_eq!(
        product.to_u256_pair(),
        Fp2Mont::one(p).to_u256_pair(),
        "(0,b) * inv(0,b) 应等于 1"
    );
}

/// inv(inv(x)) = x
#[test]
fn fp2_mont_inv_is_involution() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(3, 0, 0, 0), U256::new(5, 0, 0, 0), p);

    // Act
    let inv_inv = x.inv().inv();

    // Assert
    assert_eq!(
        inv_inv.to_u256_pair(),
        x.to_u256_pair(),
        "inv(inv(x)) 应等于 x"
    );
}

// ====================================================================
// mul_fp — 标量乘法
// ====================================================================

/// mul_fp 对标量乘法：c * (a,b) = (c*a, c*b)
#[test]
fn fp2_mont_mul_fp_distributive() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(7, 0, 0, 0), U256::new(11, 0, 0, 0), p);
    let c = pks_db::crypto::field::montgomery::FpMont::new(U256::new(3, 0, 0, 0), p);

    // Act — 比较 mul_fp 与手动逐分量乘
    let product = x.mul_fp(&c);

    // Assert — 手动构造期望：每个分量乘以 c，得到 (c*a, c*b)
    let expected_a = pks_db::crypto::field::montgomery::FpMont::new(U256::new(7, 0, 0, 0), p)
        .mul(&c)
        .to_u256();
    let expected_b = pks_db::crypto::field::montgomery::FpMont::new(U256::new(11, 0, 0, 0), p)
        .mul(&c)
        .to_u256();
    assert_eq!(
        product.to_u256_pair(),
        (expected_a, expected_b),
        "mul_fp 应对每个分量独立乘标量"
    );
}

/// mul_fp by 1 = identity
#[test]
fn fp2_mont_mul_fp_by_one_is_identity() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(0xCAFE, 0, 0, 0), U256::new(0xBABE, 0, 0, 0), p);
    let one_mont = pks_db::crypto::field::montgomery::FpMont::new(U256::ONE, p);

    // Act
    let result = x.mul_fp(&one_mont);

    // Assert
    assert_eq!(
        result.to_u256_pair(),
        x.to_u256_pair(),
        "mul_fp by 1 应等于自身"
    );
}

// ====================================================================
// pow_u256 — 指数幂运算
// ====================================================================

/// pow_u256(1) = x
#[test]
fn fp2_mont_pow_u256_exponent_one() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(3, 0, 0, 0), U256::new(5, 0, 0, 0), p);

    // Act
    let result = x.pow_u256(&U256::ONE);

    // Assert
    assert_eq!(result.to_u256_pair(), x.to_u256_pair(), "x^1 应等于 x");
}

/// pow_u256(0) = 1
#[test]
fn fp2_mont_pow_u256_exponent_zero() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(3, 0, 0, 0), U256::new(5, 0, 0, 0), p);

    // Act
    let result = x.pow_u256(&U256::ZERO);

    // Assert
    assert_eq!(
        result.to_u256_pair(),
        Fp2Mont::one(p).to_u256_pair(),
        "x^0 应等于 1"
    );
}

/// pow_u256(2) = x * x
#[test]
fn fp2_mont_pow_u256_exponent_two_equals_sqr() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(7, 0, 0, 0), U256::new(11, 0, 0, 0), p);

    // Act
    let pow2 = x.pow_u256(&U256::new(2, 0, 0, 0));
    let sqr = x.sqr();

    // Assert
    assert_eq!(
        pow2.to_u256_pair(),
        sqr.to_u256_pair(),
        "x^2 应等于 x.sqr()"
    );
}

/// pow_u256(3) = x * x * x
#[test]
fn fp2_mont_pow_u256_exponent_three() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(2, 0, 0, 0), U256::new(3, 0, 0, 0), p);

    // Act
    let pow3 = x.pow_u256(&U256::new(3, 0, 0, 0));
    let manual = x.mul(&x).mul(&x);

    // Assert
    assert_eq!(
        pow3.to_u256_pair(),
        manual.to_u256_pair(),
        "x^3 应等于 x*x*x"
    );
}

// ====================================================================
// 代数性质（独立验证，不依赖 Fp2 参考实现）
// ====================================================================

/// add 单位元：x + 0 = x
#[test]
fn fp2_mont_add_identity() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(42, 0, 0, 0), U256::new(99, 0, 0, 0), p);
    let zero = Fp2Mont::zero(p);

    // Act
    let sum = x.add(&zero);

    // Assert
    assert_eq!(sum.to_u256_pair(), x.to_u256_pair(), "x + 0 应等于 x");
}

/// sub 自消：x - x = 0
#[test]
fn fp2_mont_sub_self_is_zero() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(42, 0, 0, 0), U256::new(99, 0, 0, 0), p);

    // Act
    let diff = x.sub(&x);

    // Assert
    assert_eq!(
        diff.to_u256_pair(),
        Fp2Mont::zero(p).to_u256_pair(),
        "x - x 应等于 0"
    );
}

/// neg + x = 0
#[test]
fn fp2_mont_neg_add_self_is_zero() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(42, 0, 0, 0), U256::new(99, 0, 0, 0), p);

    // Act
    let sum = x.add(&x.neg());

    // Assert
    assert_eq!(
        sum.to_u256_pair(),
        Fp2Mont::zero(p).to_u256_pair(),
        "x + (-x) 应等于 0"
    );
}

/// conj(conj(x)) = x
#[test]
fn fp2_mont_conj_is_involution() {
    // Arrange
    let p = sm9_p();
    let x = Fp2Mont::new(U256::new(7, 0, 0, 0), U256::new(13, 0, 0, 0), p);

    // Act
    let double_conj = x.conj().conj();

    // Assert
    assert_eq!(
        double_conj.to_u256_pair(),
        x.to_u256_pair(),
        "conj(conj(x)) 应等于 x"
    );
}
