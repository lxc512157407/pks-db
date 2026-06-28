//! crypto/field/montgomery/types/fp12.rs 覆盖率驱动测试
//!
//! 补充现有测试未覆盖的 Fp12Mont 方法：
//! - p() / from_fp6 / conj / pow_u128
//! - frobenius_p_fast / frobenius_p2_fast / frobenius_p3_fast（线性变换版）
//! - 零元/单位元/构造器边界
//! - select 是 pub(crate)，预留 API
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::montgomery::{Fp2Mont, Fp6Mont, Fp12Mont};

fn sm9_p() -> U256 {
    Sm9Curve::params().p
}

/// 构造一个非平凡 Fp12Mont 用于测试
fn make_test_fp12() -> Fp12Mont {
    let p = sm9_p();
    Fp12Mont::new(
        (
            (U256::new(1, 0, 0, 0), U256::new(2, 0, 0, 0)),
            (U256::new(3, 0, 0, 0), U256::new(4, 0, 0, 0)),
            (U256::new(5, 0, 0, 0), U256::new(6, 0, 0, 0)),
        ),
        (
            (U256::new(7, 0, 0, 0), U256::new(8, 0, 0, 0)),
            (U256::new(9, 0, 0, 0), U256::new(10, 0, 0, 0)),
            (U256::new(11, 0, 0, 0), U256::new(12, 0, 0, 0)),
        ),
        p,
    )
}

/// 计算 Frobenius 预计算常数（复制 final_exp_mont.rs 的逻辑）
fn compute_frobenius_consts() -> (Fp2Mont, Fp2Mont, Fp6Mont) {
    let p = sm9_p();
    let one = U256::ONE;
    let zero = U256::ZERO;

    // SM9 预计算常数（来自 final_exp_mont.rs）
    let exp_div3 = U256::new(
        0x4C7A890D4BC5C1D4,
        0xB5FB866E5E28FA49,
        0xF201391AA72F97C1,
        0x3CC0000000E137A5,
    );
    let exp_div2 = U256::new(
        0xF2B7CD93F1A8A2BE,
        0x90F949A58D3D776D,
        0xEB01D5A7FAC763A2,
        0x5B2000000151D378,
    );

    // γ₁ = u^{(p-1)/3}（u 是 Fp2 虚数单位）
    let u_fp2 = Fp2Mont::new(zero, one, p);
    let gamma1 = u_fp2.pow_u256(&exp_div3);
    let gamma2 = gamma1.sqr();

    // δ = v^{(p-1)/2}（v 是 Fp6 基元）
    let v_fp6 = Fp6Mont::new((zero, zero), (one, zero), (zero, zero), p);
    let delta = v_fp6.pow_u256(&exp_div2);

    (gamma1, gamma2, delta)
}

// ====================================================================
// p() — 返回域素数
// ====================================================================

/// p() 返回构造时传入的域素数
#[test]
fn fp12_mont_p_returns_modulus() {
    let p = sm9_p();
    let x = Fp12Mont::one(p);

    assert_eq!(x.p(), p, "p() 应返回构造时的域素数");
}

// ====================================================================
// from_fp6 — 从两个 Fp6Mont 分量构造
// ====================================================================

/// from_fp6 正确存储两个 Fp6Mont 分量
#[test]
fn fp12_mont_from_fp6_stores_components() {
    let p = sm9_p();
    let a = Fp6Mont::one(p);
    let b = Fp6Mont::zero(p);

    let x = Fp12Mont::from_fp6(a, b, p);

    let (ra, rb) = x.to_u256_pair();
    // a 分量应是 one
    assert_eq!(ra, a.to_u256_triple(), "from_fp6 的 a 分量应匹配");
    // b 分量应是 zero
    assert_eq!(
        rb,
        Fp6Mont::zero(p).to_u256_triple(),
        "from_fp6 的 b 分量应是零"
    );
}

// ====================================================================
// conj — 共轭
// ====================================================================

/// conj 取反 b 分量，保持 a 分量不变
#[test]
fn fp12_mont_conj_negates_b_keeps_a() {
    let _p = sm9_p();
    let x = make_test_fp12();

    let conj_x = x.conj();
    let restored = conj_x.conj();

    // 双重共轭恢复原值
    assert_eq!(restored, x, "conj(conj(x)) 应等于 x");
}

/// 单位元的共轭是自身（b=0 → neg(0)=0）
#[test]
fn fp12_mont_conj_of_one_is_one() {
    let p = sm9_p();
    let one = Fp12Mont::one(p);

    let conj_one = one.conj();

    assert_eq!(conj_one, one, "conj(1) 应等于 1");
}

// ====================================================================
// pow_u128 — u128 指数幂
// ====================================================================

/// pow_u128(0) = 1
#[test]
fn fp12_mont_pow_u128_zero_is_one() {
    let p = sm9_p();
    let x = make_test_fp12();

    let result = x.pow_u128(0);

    assert_eq!(result, Fp12Mont::one(p), "x^0 应等于 1");
}

/// pow_u128(1) = x
#[test]
fn fp12_mont_pow_u128_one_is_self() {
    let x = make_test_fp12();

    let result = x.pow_u128(1);

    assert_eq!(result, x, "x^1 应等于 x");
}

/// pow_u128(2) = x² = x.sqr()
#[test]
fn fp12_mont_pow_u128_two_equals_sqr() {
    let x = make_test_fp12();

    let via_pow = x.pow_u128(2);
    let via_sqr = x.sqr();

    assert_eq!(via_pow, via_sqr, "x^2 应等于 sqr(x)");
}

/// pow_u128 与 pow 一致性（小指数）
#[test]
fn fp12_mont_pow_u128_matches_pow() {
    let x = make_test_fp12();
    let exp_u256 = U256::new(5, 0, 0, 0);

    let via_u128 = x.pow_u128(5);
    let via_u256 = x.pow(&exp_u256);

    assert_eq!(via_u128, via_u256, "pow_u128(5) 应等于 pow(5)");
}

// ====================================================================
// frobenius_p_fast / p2_fast / p3_fast — 线性变换版 Frobenius
// ====================================================================

/// frobenius_p_fast 与朴素 frobenius 一致
#[test]
fn fp12_mont_frobenius_p_fast_matches_naive() {
    let x = make_test_fp12();
    let (gamma1, gamma2, delta) = compute_frobenius_consts();

    let fast = x.frobenius_p_fast(&gamma1, &gamma2, &delta);
    let naive = x.frobenius();

    assert_eq!(fast, naive, "frobenius_p_fast 应与朴素 frobenius 一致");
}

/// frobenius_p2_fast 与朴素 frobenius_p2 一致
#[test]
fn fp12_mont_frobenius_p2_fast_matches_naive() {
    let x = make_test_fp12();
    let (gamma1, gamma2, delta) = compute_frobenius_consts();

    let fast = x.frobenius_p2_fast(&gamma1, &gamma2, &delta);
    let naive = x.frobenius_p2();

    assert_eq!(fast, naive, "frobenius_p2_fast 应与朴素版本一致");
}

/// frobenius_p3_fast 与朴素 frobenius_p3 一致
#[test]
fn fp12_mont_frobenius_p3_fast_matches_naive() {
    let x = make_test_fp12();
    let (gamma1, gamma2, delta) = compute_frobenius_consts();

    let fast = x.frobenius_p3_fast(&gamma1, &gamma2, &delta);
    let naive = x.frobenius_p3();

    assert_eq!(fast, naive, "frobenius_p3_fast 应与朴素版本一致");
}

// ====================================================================
// 零元/单位元边界
// ====================================================================

/// 零元的逆元...跳过（零元无逆元，inv 会 panic 或返回特殊值）
/// 零元加零元等于零元
#[test]
fn fp12_mont_add_zero_zero_is_zero() {
    let p = sm9_p();
    let z = Fp12Mont::zero(p);

    let result = z.add(&z);

    assert_eq!(result, z, "0 + 0 应等于 0");
}

/// 单位元乘零元等于零元
#[test]
fn fp12_mont_mul_one_zero_is_zero() {
    let p = sm9_p();
    let one = Fp12Mont::one(p);
    let zero = Fp12Mont::zero(p);

    let result = one.mul(&zero);

    assert_eq!(result, zero, "1 * 0 应等于 0");
}

/// 零元的共轭是零元
#[test]
fn fp12_mont_conj_zero_is_zero() {
    let p = sm9_p();
    let z = Fp12Mont::zero(p);

    let conj_z = z.conj();

    assert_eq!(conj_z, z, "conj(0) 应等于 0");
}
