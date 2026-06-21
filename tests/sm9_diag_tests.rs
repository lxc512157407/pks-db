//! SM9 Fp2 代数诊断测试——精确定位 G2 不在曲线上的 bug 层级

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2};
use pks_db::crypto::sm9::{ec2_is_on_curve, ec2_double, g2_generator, twist_b_prime, twist_xi};

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn u256(val: u64) -> U256 {
    U256::new(val, 0, 0, 0)
}

/// 层级 1：Fp 基本运算正确性
/// 验证 3*4=12, 3+4=7, 7-3=4, 2²=4 在 mod p 下
#[test]
fn test_diag_fp_basic() {
    let p = curve().p;
    let three = Fp::new(u256(3), p);
    let four = Fp::new(u256(4), p);
    let two = Fp::new(u256(2), p);

    assert_eq!(three.mul(&four).v, u256(12), "Fp: 3*4 should be 12");
    assert_eq!(three.add(&four).v, u256(7), "Fp: 3+4 should be 7");
    assert_eq!(four.sub(&three).v, u256(1), "Fp: 4-3 should be 1");
    assert_eq!(two.sqr().v, u256(4), "Fp: 2² should be 4");
}

/// 层级 2：Fp2 基本运算正确性
/// 验证 (2+u)² = 2 + 4u 在 SM9 的 p 下（u² = -2）
/// 推导：(2+u)² = 4 + 4u + u² = 4 + 4u - 2 = 2 + 4u
#[test]
fn test_diag_fp2_basic() {
    let p = curve().p;
    let z = Fp2::new(Fp::new(u256(2), p), Fp::new(Fp::one(p).v, p)); // 2 + u

    let z2 = z.sqr();
    assert_eq!(z2.a.v, u256(2), "Fp2: (2+u)² real part should be 2 (u²=-2)");
    assert_eq!(z2.b.v, u256(4), "Fp2: (2+u)² u-part should be 4");
}

/// 层级 3：验证 b' = 5u（扭转曲线常数正确性）
/// b' = 5u 应满足 b'.a = 0, b'.b = 5
#[test]
fn test_diag_b_prime_xi_equals_5() {
    let p = curve().p;
    let b_prime = twist_b_prime(p);

    assert_eq!(
        b_prime.a.v,
        U256::ZERO,
        "b' should have 1-coefficient 0 (b' = 5u)"
    );
    assert_eq!(
        b_prime.b.v,
        u256(5),
        "b' should have u-coefficient 5 (b' = 5u)"
    );
}

/// 层级 4：G2 生成元在扭转曲线上
/// 这是关键的失败测试
#[test]
fn test_diag_g2_on_curve() {
    let curve = curve();
    let g2 = g2_generator(&curve);
    let result = ec2_is_on_curve(&g2, &curve);
    assert!(result, "G2 generator should be on twisted curve");
}

/// 层级 5：ec2_double 结果仍在曲线上（2*G2）
#[test]
fn test_diag_2g2_on_curve() {
    let curve = curve();
    let g2 = g2_generator(&curve);
    let g2_2 = ec2_double(&g2, &curve);
    let result = ec2_is_on_curve(&g2_2, &curve);
    assert!(result, "2*G2 should be on curve");
}
