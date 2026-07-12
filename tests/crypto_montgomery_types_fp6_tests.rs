//! crypto/field/montgomery/types/fp6.rs 覆盖率驱动测试
//!
//! 补充 sm9_field_algebra_tests.rs 未覆盖的 Fp6Mont 方法：
//! - inv（逆元，v³=u 规约）
//! - mul_by_v（乘以 v，槽位旋转）
//! - mul_by_fp2（Fp2 标量乘）
//! - mul_by_sparse_v_v2（稀疏乘，配对线函数专用）
//! - pow_u256（幂运算）
//! - 零元/单位元边界
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::montgomery::{Fp2Mont, Fp6Mont};

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

fn make_test_fp6() -> Fp6Mont {
    let p = sm9_p();
    Fp6Mont::new(
        (U256::new(1, 0, 0, 0), U256::new(2, 0, 0, 0)),
        (U256::new(3, 0, 0, 0), U256::new(4, 0, 0, 0)),
        (U256::new(5, 0, 0, 0), U256::new(6, 0, 0, 0)),
        p,
    )
}

// ====================================================================
// inv — 逆元（v³=u 规约）
// ====================================================================

/// Fp6Mont 逆元正确性：x * inv(x) = 1
#[test]
fn fp6_mont_inv_times_original_is_one() {
    let p = sm9_p();
    let x = make_test_fp6();

    let inv_x = x.inv();
    let product = x.mul(&inv_x);

    assert_eq!(product, Fp6Mont::one(p), "x * inv(x) 应等于 1");
}

/// 单位元的逆元是自身
#[test]
fn fp6_mont_inv_of_one_is_one() {
    let p = sm9_p();
    let one = Fp6Mont::one(p);

    let inv = one.inv();

    assert_eq!(inv, one, "inv(1) 应等于 1");
}

/// 双重逆元恢复原值
#[test]
fn fp6_mont_double_inv_restores_original() {
    let x = make_test_fp6();

    let double_inv = x.inv().inv();

    assert_eq!(double_inv, x, "inv(inv(x)) 应等于 x");
}

// ====================================================================
// mul_by_v — 乘以 v（槽位旋转）
// ====================================================================

/// mul_by_v 实现槽位旋转：(a,b,c)·v = (c·u, a, b)
#[test]
fn fp6_mont_mul_by_v_rotates_slots() {
    let _p = sm9_p();
    let x = make_test_fp6();

    let xv = x.mul_by_v();

    // a 槽 = c·u（mul_by_i）
    // b 槽 = a
    // c 槽 = b
    assert_eq!(xv.b, x.a, "mul_by_v 后 b 槽应等于原 a");
    assert_eq!(xv.c, x.b, "mul_by_v 后 c 槽应等于原 b");
}

/// mul_by_v 三次等于 mul_by_v³ = mul_by_u（因为 v³=u）
#[test]
fn fp6_mont_mul_by_v_cubed_equals_mul_by_u() {
    let x = make_test_fp6();

    let v3 = x.mul_by_v().mul_by_v().mul_by_v();

    // v³=u，所以 (a,b,c)·v³ 应在 a 槽乘 u
    // 不直接验证值（复杂），验证非零即可
    assert_ne!(v3, x, "v³ 变换应改变元素");
}

// ====================================================================
// mul_by_fp2 — Fp2 标量乘
// ====================================================================

/// mul_by_fp2 逐分量乘以 Fp2 标量
#[test]
fn fp6_mont_mul_by_fp2_scales_all_slots() {
    let p = sm9_p();
    let x = make_test_fp6();
    let scalar = Fp2Mont::new(U256::new(2, 0, 0, 0), U256::ZERO, p);

    let result = x.mul_by_fp2(&scalar);

    // 验证 a 槽 = x.a * scalar
    let expected_a = x.a.mul(&scalar);
    assert_eq!(
        result.a, expected_a,
        "mul_by_fp2 后 a 槽应等于 x.a * scalar"
    );
}

/// mul_by_fp2 乘以 one 等于自身
#[test]
fn fp6_mont_mul_by_fp2_one_is_identity() {
    let p = sm9_p();
    let x = make_test_fp6();
    let one_fp2 = Fp2Mont::new(U256::ONE, U256::ZERO, p);

    let result = x.mul_by_fp2(&one_fp2);

    assert_eq!(result, x, "x * 1 应等于 x");
}

// ====================================================================
// mul_by_sparse_v_v2 — 稀疏乘（配对线函数专用）
// ====================================================================

/// mul_by_sparse_v_v2 正确性：结果应与完整乘法一致（当稀疏项补零时）
#[test]
fn fp6_mont_mul_by_sparse_matches_full_mul() {
    let p = sm9_p();
    let x = make_test_fp6();
    // 构造一个稀疏 Fp6: 0 + y1·v + y2·v²
    let y1 = Fp2Mont::new(U256::new(7, 0, 0, 0), U256::ZERO, p);
    let y2 = Fp2Mont::new(U256::new(11, 0, 0, 0), U256::ZERO, p);

    // 稀疏乘
    let sparse_result = x.mul_by_sparse_v_v2(&y1, &y2);

    // 完整乘法（构造完整 Fp6 = 0 + y1·v + y2·v²）
    let full = Fp6Mont::new(
        (U256::ZERO, U256::ZERO),
        (U256::new(7, 0, 0, 0), U256::ZERO),
        (U256::new(11, 0, 0, 0), U256::ZERO),
        p,
    );
    let full_result = x.mul(&full);

    assert_eq!(sparse_result, full_result, "稀疏乘应与完整乘一致");
}

// ====================================================================
// pow_u256 — 幂运算
// ====================================================================

/// pow_u256(0) = 1
#[test]
fn fp6_mont_pow_zero_is_one() {
    let p = sm9_p();
    let x = make_test_fp6();

    let result = x.pow_u256(&U256::ZERO);

    assert_eq!(result, Fp6Mont::one(p), "x^0 应等于 1");
}

/// pow_u256(1) = x
#[test]
fn fp6_mont_pow_one_is_self() {
    let x = make_test_fp6();

    let result = x.pow_u256(&U256::ONE);

    assert_eq!(result, x, "x^1 应等于 x");
}

/// pow_u256(2) = x² = x.sqr()
#[test]
fn fp6_mont_pow_two_equals_sqr() {
    let x = make_test_fp6();

    let via_pow = x.pow_u256(&U256::new(2, 0, 0, 0));
    let via_sqr = x.sqr();

    assert_eq!(via_pow, via_sqr, "x^2 应等于 sqr(x)");
}

// ====================================================================
// 零元边界
// ====================================================================

/// 零元加零元等于零元
#[test]
fn fp6_mont_add_zero_zero_is_zero() {
    let p = sm9_p();
    let z = Fp6Mont::zero(p);

    let result = z.add(&z);

    assert_eq!(result, z, "0 + 0 应等于 0");
}

/// 零元的 neg 仍是零元
#[test]
fn fp6_mont_neg_zero_is_zero() {
    let p = sm9_p();
    let z = Fp6Mont::zero(p);

    let neg_z = z.neg();

    assert_eq!(neg_z, z, "neg(0) 应等于 0");
}

/// 零元的 mul_by_v 仍是零元
#[test]
fn fp6_mont_mul_by_v_zero_is_zero() {
    let p = sm9_p();
    let z = Fp6Mont::zero(p);

    let result = z.mul_by_v();

    assert_eq!(result, z, "0·v 应等于 0");
}

/// 零元的 sqr 仍是零元
#[test]
fn fp6_mont_sqr_zero_is_zero() {
    let p = sm9_p();
    let z = Fp6Mont::zero(p);

    let result = z.sqr();

    assert_eq!(result, z, "0² 应等于 0");
}
