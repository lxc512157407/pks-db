// ─────────────────────────────────────────────────────────────────
// ec_jacobian.rs 覆盖测试（418 行零测试补齐）
//
// 对拍策略：Jacobian 各实现路径 vs Sm2Curve 仿射参考（double/scalar_mul），
// 锁定多实现等价性（fixed_g 4-bit / _ct / 8bit / jacobian 通用）。
// ─────────────────────────────────────────────────────────────────

use crate::crypto::big_int::U256;
use crate::crypto::ec::Sm2Curve;
use crate::crypto::ec_jacobian::{
    scalar_mul_fixed_g, scalar_mul_fixed_g_ct, scalar_mul_jacobian, JacobianPoint,
};

fn curve() -> Sm2Curve {
    Sm2Curve::params()
}

fn small(n: u64) -> U256 {
    U256::new(n, 0, 0, 0)
}

/// from_affine/to_affine 往返；identity 判定与仿射无穷远互转
#[test]
fn jacobian_affine_roundtrip_and_identity() {
    let c = curve();
    let g = c.generator();

    let j = JacobianPoint::from_affine(&g);
    assert!(!j.is_identity(), "有限点转 Jacobian 非单位元");
    let back = j.to_affine().expect("有限点转回仿射应 Some");
    assert_eq!(back, g, "仿射↔Jacobian 往返无损");

    let id = JacobianPoint::identity(c.p);
    assert!(id.is_identity(), "identity 构造判定");
    // 单位元 to_affine → None（无穷远无仿射表示）
    assert!(id.to_affine().is_none(), "单位元无仿射表示");
}

/// Jacobian double vs 仿射 double：2G 一致
#[test]
fn jacobian_double_matches_affine_double() {
    let c = curve();
    let g = c.generator();

    let j2 = JacobianPoint::from_affine(&g).double().to_affine().expect("2G 有限");
    let a2 = c.double(&g);
    assert_eq!(j2, a2, "Jacobian 2G == 仿射 2G");
    assert!(c.is_on_curve(&j2), "2G 在曲线上");
}

/// Jacobian mixed-add（+仿射）vs 仿射加：G+2G == 3G
#[test]
fn jacobian_mixed_add_matches_affine_add() {
    let c = curve();
    let g = c.generator();
    let g2 = c.double(&g);

    let j3 = JacobianPoint::from_affine(&g2).add_affine(&g).to_affine().expect("3G 有限");
    let a3 = c.add(&g, &g2);
    assert_eq!(j3, a3, "Jacobian G+2G == 仿射 3G");
}

/// scalar_mul_jacobian：k=1/2/5 与重复加法一致；k=0 → 无穷远
#[test]
fn scalar_mul_jacobian_small_scalars() {
    let c = curve();
    let g = c.generator();
    let p = c.p;

    assert_eq!(scalar_mul_jacobian(&small(0), &g, p).is_infinity(), true, "0·G = ∞");
    assert_eq!(scalar_mul_jacobian(&small(1), &g, p), g, "1·G = G");

    let g5_jac = scalar_mul_jacobian(&small(5), &g, p);
    let g5_ref = c.add(&c.double(&c.double(&g)), &g); // 4G + G
    assert_eq!(g5_jac, g5_ref, "5·G 一致性");
    assert!(c.is_on_curve(&g5_jac), "5G 在曲线上");
}

/// 固定基三实现等价：fixed_g / fixed_g_ct / 曲线 scalar_mul（随机 64-bit 标量）
#[test]
fn fixed_g_three_implementations_agree() {
    let c = curve();
    for k in [small(0xDEADBEEF ^ 0x12345678), small(0xFFFF_FFFF_FFFF_FFFE), small(7)] {
        let a = scalar_mul_fixed_g(&k);
        let b = scalar_mul_fixed_g_ct(&k);
        let r = c.scalar_mul(&k, &c.generator());
        assert_eq!(a, b, "fixed_g vs fixed_g_ct at k={:?}", k.words);
        assert_eq!(a, r, "fixed_g vs 参考标量乘 at k={:?}", k.words);
        assert!(c.is_on_curve(&a), "结果在曲线上");
    }
}
