//! SM9 G2 诊断——计算 y² - (x³ + b') 并尝试不同分量顺序

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2};
use pks_db::crypto::sm9::{g2_generator, twist_b_prime};
use pks_db::crypto::sm9::g2::EcPoint2;

fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

/// 打印 y² - (x³ + b') 是否为零，尝试原始顺序和交换顺序
#[test]
fn test_diag_g2_coordinate_order() {
    let curve = curve();
    let p = curve.p;
    let g2 = g2_generator(&curve);
    let b_prime = twist_b_prime(p);

    // 原始顺序：x = (gx_a, gx_b), y = (gy_a, gy_b)
    let y2_orig = g2.y.sqr();
    let x3_b_orig = g2.x.sqr().mul(&g2.x).add(&b_prime);
    let diff_orig = y2_orig.sub(&x3_b_orig);
    let orig_on_curve = diff_orig.a.v.is_zero() && diff_orig.b.v.is_zero();

    // 交换 x 分量顺序：x = (gx_b, gx_a)
    let g2_swapped_x = EcPoint2::new(
        Fp2::new(g2.x.b, g2.x.a),
        g2.y,
    );
    let y2_sx = g2_swapped_x.y.sqr();
    let x3_b_sx = g2_swapped_x.x.sqr().mul(&g2_swapped_x.x).add(&b_prime);
    let diff_sx = y2_sx.sub(&x3_b_sx);
    let sx_on_curve = diff_sx.a.v.is_zero() && diff_sx.b.v.is_zero();

    // 交换 y 分量顺序：y = (gy_b, gy_a)
    let g2_swapped_y = EcPoint2::new(
        g2.x,
        Fp2::new(g2.y.b, g2.y.a),
    );
    let y2_sy = g2_swapped_y.y.sqr();
    let x3_b_sy = g2_swapped_y.x.sqr().mul(&g2_swapped_y.x).add(&b_prime);
    let diff_sy = y2_sy.sub(&x3_b_sy);
    let sy_on_curve = diff_sy.a.v.is_zero() && diff_sy.b.v.is_zero();

    // 交换 x 和 y 都交换
    let g2_swapped_both = EcPoint2::new(
        Fp2::new(g2.x.b, g2.x.a),
        Fp2::new(g2.y.b, g2.y.a),
    );
    let y2_sb = g2_swapped_both.y.sqr();
    let x3_b_sb = g2_swapped_both.x.sqr().mul(&g2_swapped_both.x).add(&b_prime);
    let diff_sb = y2_sb.sub(&x3_b_sb);
    let sb_on_curve = diff_sb.a.v.is_zero() && diff_sb.b.v.is_zero();

    eprintln!("=== G2 坐标分量顺序诊断 ===");
    eprintln!("原始顺序 on curve: {}", orig_on_curve);
    eprintln!("交换 x on curve: {}", sx_on_curve);
    eprintln!("交换 y on curve: {}", sy_on_curve);
    eprintln!("交换 x+y on curve: {}", sb_on_curve);

    // 至少有一种顺序应该在曲线上
    assert!(
        orig_on_curve || sx_on_curve || sy_on_curve || sb_on_curve,
        "所有 4 种分量顺序都不在曲线上！问题可能在更深层的运算。\
         orig={}, sx={}, sy={}, sb={}",
        orig_on_curve, sx_on_curve, sy_on_curve, sb_on_curve
    );
}

/// 尝试 b' = b·ξ (M-type twist) 而非 b/ξ (D-type twist)
#[test]
fn test_diag_m_type_twist() {
    let curve = curve();
    let p = curve.p;
    let g2 = g2_generator(&curve);
    let xi = pks_db::crypto::sm9::twist_xi(p);
    let five = Fp::new(U256::new(5, 0, 0, 0), p);

    // M-type: b' = b * xi = 5 * (2+i) = 10 + 5i
    let b_mtype = Fp2::new(five.mul(&xi.a), five.mul(&xi.b));

    let y2 = g2.y.sqr();
    let x3_b = g2.x.sqr().mul(&g2.x).add(&b_mtype);
    let diff = y2.sub(&x3_b);
    let on_curve = diff.a.v.is_zero() && diff.b.v.is_zero();

    eprintln!("=== M-type twist 诊断 ===");
    eprintln!("b' = b*xi (M-type) on curve: {}", on_curve);

    // 也试 b' = 5 (原始 b，无 twist)
    let b_plain = Fp2::new(five, Fp::zero(p));
    let x3_b_plain = g2.x.sqr().mul(&g2.x).add(&b_plain);
    let diff_plain = y2.sub(&x3_b_plain);
    let on_curve_plain = diff_plain.a.v.is_zero() && diff_plain.b.v.is_zero();
    eprintln!("b' = 5 (no twist) on curve: {}", on_curve_plain);

    assert!(
        on_curve || on_curve_plain,
        "M-type twist 和无 twist 都不在曲线上"
    );
}
