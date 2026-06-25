//! ec_rcb 集成测试（S14.2）— RCB 完备加法公式（eprint 2015/1060）。
//!
//! 从 src/crypto/ec_rcb.rs 内联测试块迁移而来（铁律 16：src/ 内嵌测试比例 ≤ 30%）。
//! 测试策略（铁律 17）：
//! - 正常路径：RCB 倍点 == 自加 / G + O = G / G + (-G) = O
//! - 标量乘法：2G 在曲线上且不同于 G
//! - Golden test：RCB 标量乘法与本文件内的仿射参考实现对照

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve, ec_add_affine};
use pks_db::crypto::ec_rcb::{ProjectivePoint, scalar_mul_rcb};
use pks_db::crypto::field::Fp;

fn cswap_affine(a: &mut EcPoint, b: &mut EcPoint, mask: u64) {
    for w in 0..4 {
        let swap_x = (a.x.v.words[w] ^ b.x.v.words[w]) & mask;
        a.x.v.words[w] ^= swap_x;
        b.x.v.words[w] ^= swap_x;
        let swap_y = (a.y.v.words[w] ^ b.y.v.words[w]) & mask;
        a.y.v.words[w] ^= swap_y;
        b.y.v.words[w] ^= swap_y;
    }
    let swap_inf = (a.infinity as u64 ^ b.infinity as u64) & mask;
    a.infinity = (a.infinity as u64 ^ swap_inf) != 0;
    b.infinity = (b.infinity as u64 ^ swap_inf) != 0;
}

fn scalar_mul_affine_reference(curve: &Sm2Curve, k: &U256, p: &EcPoint) -> EcPoint {
    let mut r0 = EcPoint::infinity(curve.p);
    let mut r1 = *p;

    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = (k.words[word_idx] >> bit_idx) & 1;
        let swap_mask = bit.wrapping_neg();

        cswap_affine(&mut r0, &mut r1, swap_mask);
        let sum = ec_add_affine(&r0, &r1, |point| curve.double(point));
        let dbl = curve.double(&r0);
        r1 = sum;
        r0 = dbl;
        cswap_affine(&mut r0, &mut r1, swap_mask);
    }

    r0
}

fn next_scalar(state: &mut u64) -> U256 {
    let mut words = [0u64; 4];
    for w in &mut words {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *w = *state;
    }
    U256::new(words[0], words[1], words[2], words[3])
}

/// RCB 倍点与自加一致：2G via double == 2G via add(G, G)
#[test]
fn rcb_double_equals_self_addition() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());

    let g2_double = g.double_rcb(&b_fp).to_affine().expect("2G 不应为无穷远点");
    let g2_add = g
        .add_rcb(&g, &b_fp)
        .to_affine()
        .expect("G+G 不应为无穷远点");
    assert_eq!(g2_double, g2_add, "RCB double 和 self-addition 结果不一致");
}

/// RCB 加法与无穷远点：G + O 在仿射坐标下等于 G
#[test]
fn rcb_add_with_identity_returns_input() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());
    let id = ProjectivePoint::identity(curve.p);

    let result = g.add_rcb(&id, &b_fp);
    let result_affine = result.to_affine().expect("G + O 不应为无穷远点");
    let g_affine = g.to_affine().expect("G 不应为无穷远点");
    assert_eq!(result_affine, g_affine, "G + O 在仿射坐标下应等于 G");
}

/// RCB 加法与取负：G + (-G) = O
#[test]
fn rcb_add_with_negation_is_identity() {
    let curve = Sm2Curve::params();
    let b_fp = Fp::new(curve.b, curve.p);
    let g = ProjectivePoint::from_affine(&curve.generator());
    let neg_g = g.neg();

    let sum = g.add_rcb(&neg_g, &b_fp);
    assert!(sum.is_identity(), "G + (-G) 应为无穷远点");
}

/// RCB 标量乘法 2G 的仿射坐标与已知性质一致
#[test]
fn rcb_scalar_mul_2g_known_affine() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let two = U256::new(2, 0, 0, 0);

    let g2 = scalar_mul_rcb(&two, &g, curve.p, curve.b);

    assert!(!g2.is_infinity(), "2G 不应为无穷远点");
    assert!(curve.is_on_curve(&g2), "2G 应在 SM2 曲线上");
    assert_ne!(g2, g, "2G 应不同于 G");
}

/// RCB 完备公式标量乘法应与独立仿射参考实现保持一致
#[test]
fn rcb_scalar_mul_matches_affine_reference_on_random_scalars() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let mut state = 0x7203DF6B21C6052B;
    let mut tested = 0;

    for _ in 0..1024 {
        let k = next_scalar(&mut state);
        if k.is_zero() {
            continue;
        }

        let result_rcb = curve.scalar_mul(&k, &g);
        let result_reference = scalar_mul_affine_reference(&curve, &k, &g);

        assert_eq!(
            result_rcb, result_reference,
            "RCB 与仿射参考标量乘法不一致：k = {:?}",
            k
        );
        tested += 1;
    }

    assert!(tested >= 1000, "实际测试点数 {} 不足 1000", tested);
}
