//! coverage_tests（自 ec_jacobian.rs 内联块外置，内容 1:1）。

#[cfg(test)]
// plan41 批 24：ec_jacobian.rs 首覆盖——Jacobian 射影坐标群律 + Shamir 技巧。

use super::*;
use crate::crypto::ec::{EcPoint, Sm2Curve};
use crate::crypto::big_int::U256;

#[test]
fn identity_conversions() {
    let c = Sm2Curve::params();
    let inf = JacobianPoint::identity(c.p);
    assert!(inf.is_identity());
    // 无穷远点 to_affine → None（由上层映射 EcPoint::infinity）
    assert!(inf.to_affine().is_none());
    // 有限点往返
    let g = c.generator();
    let j = JacobianPoint::from_affine(&g);
    assert!(!j.is_identity());
    let back = j.to_affine().unwrap();
    assert_eq!(back.x, g.x);
    assert_eq!(back.y, g.y);
}

#[test]
fn jacobian_double_add_group_laws() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let jg = JacobianPoint::from_affine(&g);

    // 2G：double
    let j2 = jg.double().to_affine().unwrap();
    let expect2 = c.double(&g);
    assert_eq!(j2.x, expect2.x, "Jacobian double 正确");
    assert_eq!(j2.y, expect2.y);

    // G+G：add
    let jsum = jg.add(&JacobianPoint::from_affine(&g)).to_affine().unwrap();
    assert_eq!(jsum.x, expect2.x, "G+G = 2G");
    // G+2G = 3G：add_affine
    let j3 = jg.double().add_affine(&g).to_affine().unwrap();
    let expect3 = c.scalar_mul(&U256::new(3, 0, 0, 0), &g);
    assert_eq!(j3.x, expect3.x, "G+2G = 3G");

    // O + G = G
    let inf = JacobianPoint::identity(c.p);
    let r = inf.add(&jg).to_affine().unwrap();
    assert_eq!(r.x, g.x, "O+G=G");
    // G + O = G
    let r = jg.add(&inf).to_affine().unwrap();
    assert_eq!(r.x, g.x, "G+O=G");
}

#[test]
fn scalar_mul_jacobian_matches_generic() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let k = U256::new(0xABCD1234, 0x5678EF90, 12, 34);
    let r = scalar_mul_jacobian(&k, &g, c.p);
    let expect = c.scalar_mul(&k, &g);
    assert_eq!(r.x, expect.x);
    assert_eq!(r.y, expect.y);
}

#[test]
fn fixed_g_variants_and_shamir() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let k = U256::new(100, 0, 0, 0);
    let expect = c.scalar_mul(&k, &g);

    let r1 = scalar_mul_fixed_g(&k);
    assert_eq!(r1.x, expect.x, "fixed_g 一致");

    let r2 = scalar_mul_fixed_g_ct(&k);
    assert_eq!(r2.x, expect.x, "fixed_g_ct 一致");

    // Shamir：s·P + t·P = (s+t)·P
    let s = U256::new(9, 0, 0, 0);
    let t = U256::new(13, 0, 0, 0);
    let shamir = scalar_mul_shamir(&s, &t, &g);
    let expect_st = c.scalar_mul(&s.add_mod256(&t), &g);
    assert_eq!(shamir.x, expect_st.x, "9P+13P = 22P");
    assert_eq!(shamir.y, expect_st.y);
}
