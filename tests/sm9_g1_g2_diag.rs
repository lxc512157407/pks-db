//! SM9 G1 vs G2 诊断——区分 Fp 还是 Fp2 有 bug

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::Fp;

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn u256(val: u64) -> U256 {
    U256::new(val, 0, 0, 0)
}

/// 检查 G1 生成元是否在基曲线 y² = x³ + 5 上
#[test]
fn test_diag_g1_on_curve() {
    let curve = curve();
    let g1 = EcPoint::new(
        Fp::new(curve.gx, curve.p),
        Fp::new(curve.gy, curve.p),
    );
    let b = Fp::new(u256(5), curve.p);

    let y2 = g1.y.sqr();
    let x3_b = g1.x.sqr().mul(&g1.x).add(&b);
    let diff = y2.sub(&x3_b);

    let on_curve = diff.v.is_zero();
    eprintln!("=== G1 生成元诊断 ===");
    eprintln!("G1 on curve (y²=x³+5): {}", on_curve);

    assert!(on_curve, "G1 生成元应在基曲线 y²=x³+5 上");
}

/// 验证 Fp 大数乘法：p * 0 == 0, p * 1 == 0 mod p, p-1 的平方等
#[test]
fn test_diag_fp_large_mul() {
    let p = curve().p;

    // p mod p == 0
    let pp = p.mul_mod(&p, &p);
    assert!(pp.is_zero(), "p * p mod p should be 0");

    // (p-1) * (p-1) mod p = 1
    let pm1 = p.sub_mod256(&U256::ONE);
    let pm1_sq = pm1.mul_mod(&pm1, &p);
    assert_eq!(pm1_sq, U256::ONE, "(p-1)² mod p should be 1");

    // 2 * (p-1) mod p = p - 2
    let two = u256(2);
    let two_pm1 = two.mul_mod(&pm1, &p);
    let expected = p.sub_mod256(&u256(2));
    assert_eq!(two_pm1, expected, "2*(p-1) mod p should be p-2");
}

/// 验证 U256::mul_wide + mod_reduce 的正确性
#[test]
fn test_diag_mul_wide_mod_reduce() {
    let p = curve().p;
    let a = U256::new(
        0x93DE051D62BF718F,
        0xF5ED0704487D01D6,
        0xE1E4086909DC3280,
        0xE8C4E4817C66DDDD,
    );

    // a * 1 mod p == a (因为 a < p)
    let a_mul_1 = a.mul_mod(&U256::ONE, &p);
    assert_eq!(a_mul_1, a, "a * 1 mod p should be a");

    // a * 2 mod p == 2a mod p
    let a_mul_2 = a.mul_mod(&U256::new(2, 0, 0, 0), &p);
    let a2_expected = a.add_mod(&a, &p);
    assert_eq!(a_mul_2, a2_expected, "a * 2 mod p should equal (a + a) mod p");

    // a * a mod p: 先用 add_mod 验证 2a，再用 sqr 验证 a²
    let a_sqr = a.sqr_mod(&p);
    let a_sqr_ref = a.mul_mod(&a, &p);
    assert_eq!(a_sqr, a_sqr_ref, "sqr(a) should equal mul(a, a)");
}
