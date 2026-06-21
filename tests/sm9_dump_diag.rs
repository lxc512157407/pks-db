//! 临时诊断：dump G2 生成元的 y² 和 x³+b' 实际值，对比差异

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2};
use pks_db::crypto::sm9::{ec2_is_on_curve, g2_generator, twist_b_prime};

#[test]
fn dump_g2_curve_check() {
    let curve = Sm9Curve::params();
    let g2 = g2_generator(&curve);

    println!("=== G2 生成元 ===");
    println!("P2.x.a = {:?}", g2.x.a.v);
    println!("P2.x.b = {:?}", g2.x.b.v);
    println!("P2.y.a = {:?}", g2.y.a.v);
    println!("P2.y.b = {:?}", g2.y.b.v);

    let b_prime = twist_b_prime(curve.p);
    println!("\n=== b' ===");
    println!("b'.a = {:?}", b_prime.a.v);
    println!("b'.b = {:?}", b_prime.b.v);

    let y2 = g2.y.sqr();
    let x3 = g2.x.sqr().mul(&g2.x);
    let x3_b = x3.add(&b_prime);

    println!("\n=== y² (实际值) ===");
    println!("y².a = {:?}", y2.a.v);
    println!("y².b = {:?}", y2.b.v);

    println!("\n=== x³ + b' (期望值) ===");
    println!("x³+b'.a = {:?}", x3_b.a.v);
    println!("x³+b'.b = {:?}", x3_b.b.v);

    println!("\n=== 差值 (y² - (x³+b')) ===");
    let diff_a = y2.a.sub(&x3_b.a);
    let diff_b = y2.b.sub(&x3_b.b);
    println!("diff.a = {:?}", diff_a.v);
    println!("diff.b = {:?}", diff_b.v);

    let on_curve = ec2_is_on_curve(&g2, &curve);
    println!("\nec2_is_on_curve = {}", on_curve);

    // 故意让测试失败以查看输出
    assert!(false, "diagnostic dump complete");
}
