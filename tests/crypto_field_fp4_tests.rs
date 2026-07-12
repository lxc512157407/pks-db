//! crypto/field/fp4.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/field/fp4.rs。
//! 覆盖 Fp4 全部 8 个方法：zero/one/is_zero/add/sub/mul/neg/inv
//! 重点验证 mul 中的 mul_by_i 路径（v² = u）和 inv 的 norm 计算。
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2, Fp4};

// ====================================================================
// 辅助
// ====================================================================

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

/// 构造 Fp4 = (a0 + a1·u) + (b0 + b1·u)·v
fn make_fp4(a0: u64, a1: u64, b0: u64, b1: u64) -> Fp4 {
    let p = sm9_p();
    Fp4 {
        a: Fp2::new(
            Fp::new(U256::new(a0, 0, 0, 0), p),
            Fp::new(U256::new(a1, 0, 0, 0), p),
        ),
        b: Fp2::new(
            Fp::new(U256::new(b0, 0, 0, 0), p),
            Fp::new(U256::new(b1, 0, 0, 0), p),
        ),
    }
}

// ====================================================================
// 构造器：zero / one / is_zero
// ====================================================================

/// Fp4::zero 的两个分量均为 Fp2::zero，is_zero 返回 true。
#[test]
fn fp4_zero_is_zero_true() {
    let p = sm9_p();

    let z = Fp4::zero(p);

    assert!(z.is_zero(), "零元的 is_zero 应为 true");
    assert!(z.a.is_zero(), "零元实部应为 Fp2::zero");
    assert!(z.b.is_zero(), "零元虚部应为 Fp2::zero");
}

/// Fp4::one 的实部为 Fp2::one，虚部为 Fp2::zero。
#[test]
fn fp4_one_has_one_real_zero_imaginary() {
    let p = sm9_p();

    let one = Fp4::one(p);

    assert!(!one.is_zero(), "单位元 is_zero 应为 false");
    assert!(!one.a.is_zero(), "实部应为 Fp2::one（非零）");
    assert!(one.b.is_zero(), "虚部应为 Fp2::zero");
}

/// 非零元素的 is_zero 返回 false。
#[test]
fn fp4_nonzero_is_zero_false() {
    let x = make_fp4(5, 0, 0, 0);

    assert!(!x.is_zero());
}

// ====================================================================
// 加法 add
// ====================================================================

/// Fp4 加法逐分量相加。
#[test]
fn fp4_add_sums_both_components() {
    let x = make_fp4(1, 2, 3, 4);
    let y = make_fp4(10, 20, 30, 40);

    let z = x.add(&y);

    assert_eq!(z.a.a.v, U256::new(11, 0, 0, 0), "实部 a 分量");
    assert_eq!(z.a.b.v, U256::new(22, 0, 0, 0), "实部 b 分量");
    assert_eq!(z.b.a.v, U256::new(33, 0, 0, 0), "虚部 a 分量");
    assert_eq!(z.b.b.v, U256::new(44, 0, 0, 0), "虚部 b 分量");
}

/// 零元是加法单位元：x + 0 = x。
#[test]
fn fp4_add_zero_is_identity() {
    let p = sm9_p();
    let x = make_fp4(7, 8, 9, 10);
    let zero = Fp4::zero(p);

    let result = x.add(&zero);

    assert_eq!(result, x, "x + 0 应等于 x");
}

// ====================================================================
// 减法 sub
// ====================================================================

/// Fp4 减法逐分量相减。
#[test]
fn fp4_sub_subtracts_both_components() {
    let x = make_fp4(100, 200, 300, 400);
    let y = make_fp4(1, 2, 3, 4);

    let z = x.sub(&y);

    assert_eq!(z.a.a.v, U256::new(99, 0, 0, 0));
    assert_eq!(z.a.b.v, U256::new(198, 0, 0, 0));
    assert_eq!(z.b.a.v, U256::new(297, 0, 0, 0));
    assert_eq!(z.b.b.v, U256::new(396, 0, 0, 0));
}

/// 自减为零：x - x = 0。
#[test]
fn fp4_sub_self_is_zero() {
    let x = make_fp4(42, 17, 99, 3);

    let result = x.sub(&x);

    assert!(result.is_zero(), "x - x 应为零元");
}

// ====================================================================
// 取负 neg
// ====================================================================

/// neg 将两个分量取负。
#[test]
fn fp4_neg_negates_both_components() {
    let _p = sm9_p();
    let x = make_fp4(5, 3, 7, 2);

    let neg_x = x.neg();

    // neg(x) + x = 0
    let sum = neg_x.add(&x);
    assert!(sum.is_zero(), "neg(x) + x 应为零元");
}

/// 零元的 neg 仍是零元。
#[test]
fn fp4_neg_zero_is_zero() {
    let p = sm9_p();
    let z = Fp4::zero(p);

    let neg_z = z.neg();

    assert!(neg_z.is_zero(), "neg(0) 应为零元");
}

// ====================================================================
// 乘法 mul（含 mul_by_i 路径：bd·v² = bd·u）
// ====================================================================

/// Fp4 乘法：1 * 1 = 1（实部 ac=1, bd=0, 虚部 ad+bc=0）。
#[test]
fn fp4_mul_one_times_one_is_one() {
    let p = sm9_p();
    let one = Fp4::one(p);

    let result = one.mul(&one);

    assert_eq!(result, one, "1 * 1 应等于 1");
}

/// Fp4 乘法：x * 0 = 0。
#[test]
fn fp4_mul_by_zero_is_zero() {
    let p = sm9_p();
    let x = make_fp4(5, 3, 7, 2);
    let zero = Fp4::zero(p);

    let result = x.mul(&zero);

    assert!(result.is_zero(), "x * 0 应为零元");
}

/// Fp4 乘法对加法满足分配律：a*(b+c) = a*b + a*c。
#[test]
fn fp4_mul_distributes_over_add() {
    let a = make_fp4(3, 1, 4, 1);
    let b = make_fp4(5, 9, 2, 6);
    let c = make_fp4(7, 3, 8, 2);

    let left = a.mul(&b.add(&c));
    let right = a.mul(&b).add(&a.mul(&c));

    assert_eq!(left, right, "分配律 a*(b+c) = a*b + a*c 应成立");
}

/// Fp4 乘法满足结合律：(a*b)*c = a*(b*c)。
#[test]
fn fp4_mul_is_associative() {
    let a = make_fp4(2, 3, 5, 7);
    let b = make_fp4(11, 13, 17, 19);
    let c = make_fp4(23, 29, 31, 37);

    let left = a.mul(&b).mul(&c);
    let right = a.mul(&b.mul(&c));

    assert_eq!(left, right, "结合律 (a*b)*c = a*(b*c) 应成立");
}

/// Fp4 乘法涉及虚部相乘（bd·v² = bd·u），验证非平凡乘法正确性。
///
/// 当 b≠0 且 d≠0 时，bd·mul_by_i() 被触发（覆盖 mul L66 路径）。
#[test]
fn fp4_mul_with_imaginary_parts_triggers_mul_by_i() {
    // x = (1 + 2u) + (3 + 4u)v, y = (5 + 6u) + (7 + 8u)v
    // bd = (3+4u)(7+8u) ≠ 0 → mul_by_i 被调用
    let x = make_fp4(1, 2, 3, 4);
    let y = make_fp4(5, 6, 7, 8);

    let z = x.mul(&y);

    // 不为零说明 mul_by_i 路径正常执行
    assert!(!z.is_zero(), "非零元素乘积不应为零");
    // 验证交换律（同时验证 mul_by_i 一致性）
    let z2 = y.mul(&x);
    assert_eq!(z, z2, "乘法交换律应成立");
}

// ====================================================================
// 逆元 inv（含 mul_by_i 路径：b²·v² = b²·u）
// ====================================================================

/// Fp4 逆元：1 的逆元是 1。
#[test]
fn fp4_inv_of_one_is_one() {
    let p = sm9_p();
    let one = Fp4::one(p);

    let inv = one.inv();

    assert_eq!(inv, one, "inv(1) 应等于 1");
}

/// Fp4 逆元正确性：x * inv(x) = 1。
#[test]
fn fp4_inv_times_original_is_one() {
    let p = sm9_p();
    let x = make_fp4(3, 5, 7, 11);

    let inv_x = x.inv();
    let product = x.mul(&inv_x);

    assert_eq!(product, Fp4::one(p), "x * inv(x) 应等于单位元");
}

/// Fp4 逆元正确性（纯虚数）：b≠0, a=0 时 inv 仍正确。
#[test]
fn fp4_inv_of_pure_imaginary_is_correct() {
    let p = sm9_p();
    // a=0, b≠0 → norm = 0 - b²·u = -b²·u，覆盖 inv 的 mul_by_i 路径
    let x = make_fp4(0, 0, 7, 11);

    let inv_x = x.inv();
    let product = x.mul(&inv_x);

    assert_eq!(product, Fp4::one(p), "纯虚数 x * inv(x) 应等于单位元");
}

/// 双重逆元：inv(inv(x)) = x。
#[test]
fn fp4_double_inv_restores_original() {
    let x = make_fp4(13, 17, 19, 23);

    let double_inv = x.inv().inv();

    assert_eq!(double_inv, x, "inv(inv(x)) 应等于 x");
}
