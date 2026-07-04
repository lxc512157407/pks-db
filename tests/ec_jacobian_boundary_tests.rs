//! BugHunt-18: crypto/ec_jacobian.rs 边界/异常测试
//!
//! 目标：交叉验证 Jacobian 射影坐标运算与仿射参考实现（ec.rs）的一致性，
//! 覆盖无穷远点、倍点、标量乘 0/1/2/n-1、混合加法、Shamir 双基乘法等边界。
//! 遵循铁律 17：AAA 三段式 + 精确断言；铁律 29 阶段 2 不变量。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::ec_jacobian::{
    scalar_mul_fixed_g, scalar_mul_fixed_g_ct, scalar_mul_jacobian, scalar_mul_shamir,
    JacobianPoint,
};
use rstest::rstest;

/// 获取 SM2 曲线参数与生成元
fn curve() -> Sm2Curve {
    Sm2Curve::params()
}

/// 构造小整数标量
fn scalar(n: u64) -> U256 {
    U256::new(n, 0, 0, 0)
}

/// 判断两个 EcPoint 是否相等（均为有限点且坐标一致，或均为无穷远点）
fn points_equal(a: &pks_db::crypto::ec::EcPoint, b: &pks_db::crypto::ec::EcPoint) -> bool {
    if a.is_infinity() && b.is_infinity() {
        return true;
    }
    if a.is_infinity() || b.is_infinity() {
        return false;
    }
    a.x == b.x && a.y == b.y
}

// ═══════════════════════════════════════════════════════════════
// JacobianPoint 基本性质
// ═══════════════════════════════════════════════════════════════

#[test]
fn jacobian_identity_is_z_zero() {
    let id = JacobianPoint::identity(curve().p);
    assert!(id.is_identity(), "无穷远点 Z 应为 0");
}

#[test]
fn jacobian_identity_to_affine_returns_none() {
    let id = JacobianPoint::identity(curve().p);
    assert!(
        id.to_affine().is_none(),
        "无穷远点归一化应返回 None"
    );
}

#[test]
fn jacobian_from_affine_roundtrip() {
    let c = curve();
    let g = c.generator();
    let jac = JacobianPoint::from_affine(&g);
    assert!(!jac.is_identity(), "生成元不应是无穷远点");
    let back = jac.to_affine().expect("有限点应可归一化");
    assert!(points_equal(&back, &g), "from_affine→to_affine 应保持不变");
}

#[test]
fn jacobian_from_infinity_affine_is_identity() {
    let c = curve();
    let inf = pks_db::crypto::ec::EcPoint::infinity(c.p);
    let jac = JacobianPoint::from_affine(&inf);
    assert!(jac.is_identity(), "仿射无穷远点映射为 Jacobian 无穷远点");
}

// ═══════════════════════════════════════════════════════════════
// 标量乘边界：0、1、2
// ═══════════════════════════════════════════════════════════════

#[test]
fn scalar_mul_zero_returns_infinity() {
    let c = curve();
    let g = c.generator();
    let result = scalar_mul_jacobian(&scalar(0), &g, c.p);
    assert!(
        result.is_infinity(),
        "0 * G 应为无穷远点"
    );
}

#[test]
fn scalar_mul_one_returns_generator() {
    let c = curve();
    let g = c.generator();
    let result = scalar_mul_jacobian(&scalar(1), &g, c.p);
    assert!(
        points_equal(&result, &g),
        "1 * G 应等于 G"
    );
}

#[test]
fn scalar_mul_two_equals_double() {
    let c = curve();
    let g = c.generator();
    let via_jac = scalar_mul_jacobian(&scalar(2), &g, c.p);
    let via_affine = c.double(&g);
    assert!(
        points_equal(&via_jac, &via_affine),
        "2*G 的 Jacobian 实现应等于仿射 double(G)"
    );
}

#[test]
fn scalar_mul_three_equals_add_chain() {
    let c = curve();
    let g = c.generator();
    let via_jac = scalar_mul_jacobian(&scalar(3), &g, c.p);
    let via_affine = c.add(&c.double(&g), &g);
    assert!(
        points_equal(&via_jac, &via_affine),
        "3*G 应等于 2*G + G"
    );
}

// ═══════════════════════════════════════════════════════════════
// 🐛 交叉验证：Jacobian vs 仿射参考实现
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(1u64)]
#[case(2u64)]
#[case(3u64)]
#[case(5u64)]
#[case(7u64)]
#[case(16u64)]
#[case(100u64)]
#[case(255u64)]
#[case(256u64)]
#[case(1000u64)]
fn scalar_mul_jacobian_matches_affine_reference(#[case] k: u64) {
    let c = curve();
    let g = c.generator();
    let via_jac = scalar_mul_jacobian(&scalar(k), &g, c.p);
    let via_affine = c.scalar_mul_pub_g(&scalar(k));
    assert!(
        points_equal(&via_jac, &via_affine),
        "Jacobian 标量乘({k}) 应与仿射参考实现一致"
    );
    // 结果应在曲线上
    assert!(
        c.is_on_curve(&via_jac),
        "{k}*G 应在 SM2 曲线上"
    );
}

// ═══════════════════════════════════════════════════════════════
// 🐛 交叉验证：固定基 4-bit 窗口 vs Jacobian binary
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(0u64)]
#[case(1u64)]
#[case(2u64)]
#[case(15u64)]
#[case(16u64)]
#[case(17u64)]
#[case(255u64)]
#[case(256u64)]
#[case(12345u64)]
#[case(0xFFFF_FFFF_FFFF_FFFF)]
fn scalar_mul_fixed_g_matches_binary(#[case] k: u64) {
    let via_table = scalar_mul_fixed_g(&scalar(k));
    let c = curve();
    let g = c.generator();
    let via_binary = scalar_mul_jacobian(&scalar(k), &g, c.p);
    assert!(
        points_equal(&via_table, &via_binary),
        "4-bit 窗口法({k:#x}) 应与 binary 法一致"
    );
}

// ═══════════════════════════════════════════════════════════════
// 🐛 交叉验证：常量时间 vs 非常量时间固定基
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(0u64)]
#[case(1u64)]
#[case(7u64)]
#[case(255u64)]
#[case(256u64)]
#[case(0xCAFE_BABE)]
#[case(0xFFFF_FFFF_FFFF_FFFF)]
fn scalar_mul_fixed_g_ct_matches_non_ct(#[case] k: u64) {
    let via_ct = scalar_mul_fixed_g_ct(&scalar(k));
    let via_non_ct = scalar_mul_fixed_g(&scalar(k));
    assert!(
        points_equal(&via_ct, &via_non_ct),
        "常量时间实现({k:#x}) 应与非常量时间实现结果一致"
    );
}

// ═══════════════════════════════════════════════════════════════
// 🐛 交叉验证：Shamir 双基乘法 s*G + t*P
// ═══════════════════════════════════════════════════════════════

#[rstest]
#[case(0u64, 0u64)]
#[case(1u64, 0u64)]
#[case(0u64, 1u64)]
#[case(3u64, 5u64)]
#[case(7u64, 11u64)]
#[case(16u64, 255u64)]
fn scalar_mul_shamir_matches_reference(#[case] s: u64, #[case] t: u64) {
    let c = curve();
    let _g = c.generator();
    // P = 13 * G（一个公开点）
    let p = c.scalar_mul_pub_g(&scalar(13));

    let via_shamir = scalar_mul_shamir(&scalar(s), &scalar(t), &p);
    let s_g = c.scalar_mul_pub_g(&scalar(s));
    let t_p = c.scalar_mul_pub(&scalar(t), &p);
    let via_ref = c.add(&s_g, &t_p);

    assert!(
        points_equal(&via_shamir, &via_ref),
        "Shamir(s={s}, t={t}) 应等于 s*G + t*P 的仿射参考"
    );
}

// ═══════════════════════════════════════════════════════════════
// 群公理：P + (-P) = O
// ═══════════════════════════════════════════════════════════════

#[test]
fn point_plus_negation_is_infinity() {
    let c = curve();
    let g = c.generator();
    let neg_g = c.neg(&g);

    // 通过标量乘验证：(1*P) 然后... 用 add_affine 验证 P + (-P)
    let jac_p = JacobianPoint::from_affine(&g);
    let result = jac_p.add_affine(&neg_g);
    assert!(
        result.is_identity(),
        "P + (-P) 应为无穷远点"
    );
}

#[test]
fn jacobian_add_identity_returns_other() {
    let c = curve();
    let g = c.generator();
    let jac_g = JacobianPoint::from_affine(&g);
    let id = JacobianPoint::identity(c.p);

    // O + G = G (Jacobian add)
    let sum = id.add(&jac_g);
    let back = sum.to_affine().expect("应为有限点");
    assert!(
        points_equal(&back, &g),
        "O + G 应等于 G"
    );

    // G + O = G
    let sum2 = jac_g.add(&id);
    let back2 = sum2.to_affine().expect("应为有限点");
    assert!(
        points_equal(&back2, &g),
        "G + O 应等于 G"
    );
}

#[test]
fn jacobian_double_identity_is_identity() {
    let id = JacobianPoint::identity(curve().p);
    let doubled = id.double();
    assert!(
        doubled.is_identity(),
        "2 * O 应为无穷远点"
    );
}

// ═══════════════════════════════════════════════════════════════
// 不变量：标量乘法分配律 (s+t)*G == s*G + t*G
// ═══════════════════════════════════════════════════════════════

#[test]
fn scalar_mul_distributive_law() {
    let c = curve();
    let g = c.generator();
    let s = scalar(7);
    let t = scalar(11);

    let st = scalar(18);
    let lhs = scalar_mul_jacobian(&st, &g, c.p);

    let s_g = scalar_mul_jacobian(&s, &g, c.p);
    let t_g = scalar_mul_jacobian(&t, &g, c.p);
    let rhs = c.add(&s_g, &t_g);

    assert!(
        points_equal(&lhs, &rhs),
        "(s+t)*G 应等于 s*G + t*G"
    );
}

// ═══════════════════════════════════════════════════════════════
// 不变量：double 等价于 scalar_mul(2)
// ═══════════════════════════════════════════════════════════════

#[test]
fn jacobian_double_equals_scalar_mul_two() {
    let c = curve();
    let g = c.generator();
    let jac = JacobianPoint::from_affine(&g);

    let via_double = jac.double().to_affine().expect("有限点");
    let via_mul = scalar_mul_jacobian(&scalar(2), &g, c.p);
    assert!(
        points_equal(&via_double, &via_mul),
        "Jacobian double(G) 应等于 scalar_mul(2, G)"
    );
}
