// ─────────────────────────────────────────────────────────────────
// SM9 配对正确性测试（恢复 sign.rs 注释声称的 sm9_pairing_correctness_tests——
// 原文件丢失，双线性/非退化/阶性质此前零覆盖，2026-09-17 重建）
//
// 数学契约（GM/T 0044）：
// - 双线性：e(aP, bQ) = e(P,Q)^(ab)
// - 非退化：e(G1, G2) ≠ 1
// - 阶性质：e(P, Q)^n = 1（n 为曲线阶，GT 元素阶整除 n）
// ─────────────────────────────────────────────────────────────────

use crate::crypto::big_int::U256;
use crate::crypto::ec::Sm9Curve;
use crate::crypto::field::Fp12;
use crate::crypto::sm9::{
    ec2_scalar_mul, ec_add, final_exponentiation_mont, g1_generator, g2_generator, gt_pow_mont,
    miller_loop_r_ate, sm9_pairing, EcPoint2,
};

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn small(n: u64) -> U256 {
    U256::new(n, 0, 0, 0)
}

/// 非退化：e(G1, G2) ≠ 1
#[test]
fn pairing_non_degenerate() {
    let c = curve();
    let p = g1_generator(&c);
    let q = g2_generator(&c);
    let e = sm9_pairing(&p, &q, &c);
    assert!(!e.is_zero(), "配对结果非零");
    assert_ne!(e, Fp12::one(c.p), "配对非退化：e(G1,G2) ≠ 1");
}

/// 双线性（拆分形式）：e(2P, Q) = e(P, 2Q) = e(P,Q)²
#[test]
fn pairing_bilinearity_split_forms() {
    let c = curve();
    let p = g1_generator(&c);
    let q = g2_generator(&c);

    let e = sm9_pairing(&p, &q, &c);
    let p2 = ec_add(&p, &p, &c);
    assert!(!p2.is_infinity(), "2P 非无穷远（阶 n 大素数）");
    let q2 = ec2_scalar_mul(&small(2), &q, &c);

    let e_p2_q = sm9_pairing(&p2, &q, &c);
    let e_p_q2 = sm9_pairing(&p, &q2, &c);
    let e_sq = e.sqr();

    assert_eq!(e_p2_q, e_sq, "e(2P,Q) = e(P,Q)²");
    assert_eq!(e_p_q2, e_sq, "e(P,2Q) = e(P,Q)²");
}

/// 双线性（标量形式）：e(kP, Q) = e(P,Q)^k（k=5）
#[test]
fn pairing_bilinearity_scalar_form() {
    let c = curve();
    let p = g1_generator(&c);
    let q = g2_generator(&c);
    let k = small(5);

    let e = sm9_pairing(&p, &q, &c);
    let kp = crate::crypto::sm9::scalar_mul_ec(&k, &p, &c);
    let e_kp_q = sm9_pairing(&kp, &q, &c);
    let e_pow_k = e.pow(&k);

    assert_eq!(e_kp_q, e_pow_k, "e(kP,Q) = e(P,Q)^k");
}

/// 阶性质：e(P,Q)^n = 1（GT 元素阶整除曲线阶）
#[test]
fn pairing_gt_order_divides_n() {
    let c = curve();
    let e = sm9_pairing(&g1_generator(&c), &g2_generator(&c), &c);
    let g = e.pow(&c.n);
    assert_eq!(g, Fp12::one(c.p), "e(P,Q)^n = 1");
}

/// gt_pow_mont：g^n = 1 且 g^1 = g（幂运算往返）
#[test]
fn gt_pow_mont_order_and_identity() {
    let c = curve();
    let g = sm9_pairing(&g1_generator(&c), &g2_generator(&c), &c);
    assert_eq!(gt_pow_mont(&g, &c.n), Fp12::one(c.p), "g^n = 1");
    assert_eq!(gt_pow_mont(&g, &small(1)), g, "g^1 = g");
}

/// miller_loop_r_ate + final_exponentiation_mont 组合 == sm9_pairing
#[test]
fn miller_plus_final_exp_equals_pairing() {
    let c = curve();
    let p = g1_generator(&c);
    let q = g2_generator(&c);

    let f = miller_loop_r_ate(&q, &p, &c);
    let e_combo = final_exponentiation_mont(&f);
    let e_direct = sm9_pairing(&p, &q, &c);
    assert_eq!(e_combo, e_direct, "miller + final_exp 组合等价于配对入口");
}

/// miller loop 中间值非退化（未做 final exp 的 f 不恒为 1——防吞实现）
#[test]
fn miller_loop_raw_not_trivially_one() {
    let c = curve();
    let f = miller_loop_r_ate(&g2_generator(&c), &g1_generator(&c), &c);
    assert!(!f.is_zero());
    assert_ne!(f, Fp12::one(c.p), "原始 Miller 值不应恰为单位元");
}
