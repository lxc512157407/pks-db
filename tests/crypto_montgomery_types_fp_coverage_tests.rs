//! crypto/field/montgomery/types/fp.rs 覆盖率驱动测试
//!
//! 补充 sm9_field_algebra_tests.rs 未覆盖的 FpMont 方法：
//! - from_montgomery_raw（直接用 Montgomery 域值构造）
//! - inv（逆元，依赖 to_u256 + inv_mod）
//! - 零元/单位元/构造器/转换的独立验证
//! - neg 边界（零元取负）
//! - add/sub/mul/sqr 的 Montgomery 域一致性
//! - select 是 pub(crate)，通过其他公开类型间接覆盖（见备注）
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::montgomery::FpMont;

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

// ====================================================================
// from_montgomery_raw — 直接用 Montgomery 域值构造
// ====================================================================

/// from_montgomery_raw 不经过 to_montgomery 转换，直接存储原始 Montgomery 域值。
#[test]
fn fp_mont_from_montgomery_raw_preserves_value() {
    let p = sm9_p();
    let raw = U256::new(42, 0, 0, 0);

    let fm = FpMont::from_montgomery_raw(raw, p);

    // from_montgomery_raw 直接存储 v，不转换
    assert_eq!(
        fm.to_u256(),
        pks_db::crypto::field::montgomery::from_montgomery(&raw, &p)
    );
}

/// from_montgomery_raw + new 一致性：new(x) 等价于 from_montgomery_raw(to_montgomery(x))
#[test]
fn fp_mont_new_equals_from_montgomery_raw_with_conversion() {
    let p = sm9_p();
    let x = U256::new(123, 0, 0, 0);

    let via_new = FpMont::new(x, p);
    let mont_x = pks_db::crypto::field::montgomery::to_montgomery(&x, &p);
    let via_raw = FpMont::from_montgomery_raw(mont_x, p);

    assert_eq!(
        via_new, via_raw,
        "new(x) 应等价于 from_montgomery_raw(to_montgomery(x))"
    );
}

// ====================================================================
// inv — Montgomery 域逆元
// ====================================================================

/// FpMont 逆元正确性：x * inv(x) = 1
#[test]
fn fp_mont_inv_times_original_is_one() {
    let p = sm9_p();
    let x = FpMont::new(U256::new(7, 0, 0, 0), p);

    let inv_x = x.inv();
    let product = x.mul(&inv_x);

    assert_eq!(product.to_u256(), U256::ONE, "x * inv(x) 应等于 1");
}

/// FpMont 单位元的逆元是自身
#[test]
fn fp_mont_inv_of_one_is_one() {
    let p = sm9_p();
    let one = FpMont::one(p);

    let inv_one = one.inv();

    assert_eq!(inv_one.to_u256(), U256::ONE, "inv(1) 应等于 1");
}

/// FpMont 双重逆元恢复原值
#[test]
fn fp_mont_double_inv_restores_original() {
    let p = sm9_p();
    let x = FpMont::new(U256::new(99, 0, 0, 0), p);

    let double_inv = x.inv().inv();

    assert_eq!(double_inv.to_u256(), x.to_u256(), "inv(inv(x)) 应等于 x");
}

// ====================================================================
// 零元边界
// ====================================================================

/// 零元的 neg 仍是零元
#[test]
fn fp_mont_neg_zero_is_zero() {
    let p = sm9_p();
    let zero = FpMont::zero(p);

    let neg_zero = zero.neg();

    assert_eq!(neg_zero.to_u256(), U256::ZERO, "neg(0) 应等于 0");
}

/// 零元加任意元素等于该元素
#[test]
fn fp_mont_add_zero_is_identity() {
    let p = sm9_p();
    let zero = FpMont::zero(p);
    let x = FpMont::new(U256::new(55, 0, 0, 0), p);

    let result = zero.add(&x);

    assert_eq!(result.to_u256(), x.to_u256(), "0 + x 应等于 x");
}

/// 零元乘任意元素等于零元
#[test]
fn fp_mont_mul_zero_is_zero() {
    let p = sm9_p();
    let zero = FpMont::zero(p);
    let x = FpMont::new(U256::new(77, 0, 0, 0), p);

    let result = zero.mul(&x);

    assert_eq!(result.to_u256(), U256::ZERO, "0 * x 应等于 0");
}

/// 零元的平方仍是零元
#[test]
fn fp_mont_sqr_zero_is_zero() {
    let p = sm9_p();
    let zero = FpMont::zero(p);

    let result = zero.sqr();

    assert_eq!(result.to_u256(), U256::ZERO, "0² 应等于 0");
}

// ====================================================================
// Montgomery 域算术一致性
// ====================================================================

/// sqr 等价于 mul(x, x)
#[test]
fn fp_mont_sqr_equals_mul_self() {
    let p = sm9_p();
    let x = FpMont::new(U256::new(13, 0, 0, 0), p);

    let via_sqr = x.sqr();
    let via_mul = x.mul(&x);

    assert_eq!(via_sqr, via_mul, "sqr(x) 应等于 mul(x, x)");
}

/// 减法是加法逆元：x - x = 0
#[test]
fn fp_mont_sub_self_is_zero() {
    let p = sm9_p();
    let x = FpMont::new(U256::new(42, 0, 0, 0), p);

    let result = x.sub(&x);

    assert_eq!(result.to_u256(), U256::ZERO, "x - x 应等于 0");
}

/// 乘法分配律：x*(y+z) = x*y + x*z
#[test]
fn fp_mont_mul_distributes_over_add() {
    let p = sm9_p();
    let x = FpMont::new(U256::new(3, 0, 0, 0), p);
    let y = FpMont::new(U256::new(5, 0, 0, 0), p);
    let z = FpMont::new(U256::new(7, 0, 0, 0), p);

    let left = x.mul(&y.add(&z));
    let right = x.mul(&y).add(&x.mul(&z));

    assert_eq!(left, right, "分配律应成立");
}

// ====================================================================
// select（pub(crate)）备注
// ====================================================================
// select(a, b, mask) 是 pub(crate) 方法，集成测试无法直接调用。
// 该方法用于常量时间条件选择，在 Fp2Mont/Fp6Mont/Fp12Mont 的条件赋值中可能被使用。
// 如果这些类型的公开方法内部调用了 select，则通过测试那些类型可间接覆盖。
// 当前 select 未被任何公开方法调用（独立工具函数），属于预留 API。
