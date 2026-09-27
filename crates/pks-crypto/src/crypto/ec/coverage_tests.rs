//! coverage_tests（自 ec.rs 内联块外置，内容 1:1）。

// plan41 批 19：ec.rs 首覆盖——SM2 曲线群律与序列化。

use super::*;

#[test]
fn generator_is_on_sm2_curve() {
    let c = Sm2Curve::params();
    let g = c.generator();
    assert!(!g.is_infinity());
    // y² = x³ + ax + b (mod p)
    let lhs = g.y.sqr();
    let a = Fp::new(c.a, c.p);
    let b = Fp::new(c.b, c.p);
    let rhs = g.x.sqr().mul(&g.x).add(&a.mul(&g.x)).add(&b);
    assert_eq!(lhs, rhs, "生成元满足曲线方程");
}

#[test]
fn infinity_identity_law() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let inf = EcPoint::infinity(c.p);
    // G + O = G
    let sum = c.add(&g, &inf);
    assert_eq!(sum.x, g.x);
    assert_eq!(sum.y, g.y);
    assert!(!sum.is_infinity());
    // O + G = G
    let sum2 = c.add(&inf, &g);
    assert_eq!(sum2.x, g.x);
    // 2O = O
    assert!(c.double(&inf).is_infinity());
    // 0·G = O
    let zero_k = U256::ZERO;
    assert!(c.scalar_mul_g_ct(&zero_k).is_infinity(), "0·G = 无穷远点");
}

#[test]
fn scalar_mul_order_cyclic() {
    let c = Sm2Curve::params();
    // 1·G = G
    let g1 = c.scalar_mul_g_ct(&U256::ONE);
    let g = c.generator();
    assert_eq!(g1.x, g.x);
    assert_eq!(g1.y, g.y);
    // 2·G == double(G)
    let two = U256::new(2, 0, 0, 0);
    let g2_mul = c.scalar_mul_g_ct(&two);
    let g2_dbl = c.double(&g);
    assert_eq!(g2_mul.x, g2_dbl.x);
    assert_eq!(g2_mul.y, g2_dbl.y);
    // n·G = O（群阶）——非门 fast path 用 pub 版本
    let gn = c.scalar_mul_pub_g(&c.n);
    assert!(gn.is_infinity(), "n·G = 无穷远点（阶的正确性）");
}

#[test]
fn scalar_mul_associativity() {
    let c = Sm2Curve::params();
    let k1 = U256::new(1234567, 0, 0, 0);
    let k2 = U256::new(7654321, 0, 0, 0);
    // (k1+k2)·G == k1·G + k2·G
    let lhs = c.scalar_mul_g_ct(&k1.add_mod256(&k2));
    let p1 = c.scalar_mul_g_ct(&k1);
    let p2 = c.scalar_mul_g_ct(&k2);
    let rhs = c.add(&p1, &p2);
    assert_eq!(lhs.x, rhs.x, "点加分配律 x");
    assert_eq!(lhs.y, rhs.y, "点加分配律 y");
}

#[test]
fn scalar_mul_variants_agree() {
    // 三种 scalar_mul 实现对同一 k 必须一致（非常量时间/常量时间/8bit 表）
    let c = Sm2Curve::params();
    let k = U256::new(0x123456789abcdef0, 0xfedcba9876543210, 42, 7);
    let g = c.generator();
    let a = c.scalar_mul(&k, &g);
    let b = c.scalar_mul_g_ct(&k);
    let d = c.scalar_mul_g_8bit_ct(&k);
    let e = c.scalar_mul_g_8bit_ct_linear(&k);
    assert_eq!(a.x, b.x);
    assert_eq!(b.x, d.x);
    assert_eq!(d.x, e.x, "四种标量乘实现一致");
    assert_eq!(a.y, e.y);
}

#[test]
fn uncompressed_bytes_roundtrip() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let bytes = g.to_uncompressed_bytes();
    assert_eq!(bytes[0], 0x04, "未压缩前缀 0x04");
    let back = EcPoint::from_uncompressed_bytes(&bytes, c.p).unwrap();
    assert_eq!(back.x, g.x);
    assert_eq!(back.y, g.y);

    // 无穷远点序列化为全零约定？读实现——先验证不 panic 且可判定
    let inf = EcPoint::infinity(c.p);
    let ib = inf.to_uncompressed_bytes();
    let _ = EcPoint::from_uncompressed_bytes(&ib, c.p);
}

#[test]
fn from_bytes_rejects_bad_input() {
    let c = Sm2Curve::params();
    // 错误前缀
    let mut bytes = [0x02u8; 65];
    bytes[0] = 0x07;
    assert!(EcPoint::from_uncompressed_bytes(&bytes, c.p).is_err());
    // 长度不符
    assert!(EcPoint::from_uncompressed_bytes(&[0x04; 10], c.p).is_err());
}

#[test]
fn select_mask_branchless() {
    let c = Sm2Curve::params();
    let g = c.generator();
    let g2 = c.double(&g);
    // mask=全1选 a，mask=0选 b
    let pick_a = EcPoint::select(&g, &g2, u64::MAX);
    assert_eq!(pick_a.x, g.x);
    let pick_b = EcPoint::select(&g, &g2, 0);
    assert_eq!(pick_b.x, g2.x);
}
