//! SM2 模乘对比诊断 — 比较 sm2_modmul_fused vs 参考实现 mul_mod
//! 用于定位 Solinas 约简是否正确

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::Fp;

#[test]
fn diag_compare_sm2_modmul_vs_reference() {
    // SM2 素数 p
    let p = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
    ]).unwrap();

    // 测试 1: 小值乘法
    let a = U256::from_bytes_be(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05]).unwrap();
    let b = U256::from_bytes_be(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x07]).unwrap();

    let fp_a = Fp::new(a, p);
    let fp_b = Fp::new(b, p);
    let fused_result = fp_a.mul(&fp_b);
    let ref_result = a.mul_mod(&b, &p);

    println!("=== 测试 1: 小值 5 × 7 ===");
    println!("fused: {}", fused_result.v.to_hex());
    println!("ref:   {}", ref_result.to_hex());
    println!("match: {}", fused_result.v == ref_result);

    // 测试 2: 大值乘法（接近 p）
    let a2 = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFE,
    ]).unwrap();
    let b2 = a2; // square

    let fp_a2 = Fp::new(a2, p);
    let fused_result2 = fp_a2.sqr();
    let ref_result2 = a2.mul_mod(&a2, &p);

    println!("\n=== 测试 2: 大值平方 ===");
    println!("fused: {}", fused_result2.v.to_hex());
    println!("ref:   {}", ref_result2.to_hex());
    println!("match: {}", fused_result2.v == ref_result2);

    // 测试 3: Gx * Gx (generator x-coordinate squared)
    let gx = U256::from_bytes_be(&[
        0x32, 0xC4, 0xAE, 0x2C, 0x1F, 0x19, 0x81, 0x19,
        0x5F, 0x99, 0x04, 0x46, 0x6A, 0x39, 0xC9, 0x94,
        0x8F, 0xE3, 0x0B, 0xBF, 0xF2, 0x66, 0x0B, 0xE1,
        0x71, 0x5A, 0x45, 0x89, 0x33, 0x4C, 0x74, 0xC7,
    ]).unwrap();

    let fp_gx = Fp::new(gx, p);
    let fused_gx_sqr = fp_gx.sqr();
    let ref_gx_sqr = gx.mul_mod(&gx, &p);

    println!("\n=== 测试 3: Gx² (generator x squared) ===");
    println!("fused: {}", fused_gx_sqr.v.to_hex());
    println!("ref:   {}", ref_gx_sqr.to_hex());
    println!("match: {}", fused_gx_sqr.v == ref_gx_sqr);

    // 测试 4: Gx³ (via sqr then mul)
    let fused_gx_cube = fused_gx_sqr.mul(&fp_gx);
    let ref_gx_cube = ref_gx_sqr.mul_mod(&gx, &p);

    println!("\n=== 测试 4: Gx³ ===");
    println!("fused: {}", fused_gx_cube.v.to_hex());
    println!("ref:   {}", ref_gx_cube.to_hex());
    println!("match: {}", fused_gx_cube.v == ref_gx_cube);

    // 检查 G 是否在曲线上: y² = x³ + ax + b
    let gy = U256::from_bytes_be(&[
        0xBC, 0x37, 0x36, 0xA2, 0xF4, 0xF6, 0x77, 0x9C,
        0x59, 0xBD, 0xCE, 0xE3, 0x6B, 0x69, 0x21, 0x53,
        0xD0, 0xA9, 0x87, 0x7C, 0xC6, 0x2A, 0x47, 0x40,
        0x02, 0xDF, 0x32, 0xE5, 0x21, 0x39, 0xF0, 0xA0,
    ]).unwrap();
    let curve_b = U256::from_bytes_be(&[
        0x28, 0xE9, 0xFA, 0x9E, 0x9D, 0x9F, 0x5E, 0x34,
        0x4D, 0x5A, 0x9E, 0x4B, 0xCF, 0x65, 0x09, 0xA7,
        0xF3, 0x97, 0x89, 0xF5, 0x15, 0xAB, 0x8F, 0x92,
        0xDD, 0xBC, 0xBD, 0x41, 0x4D, 0x94, 0x0E, 0x93,
    ]).unwrap();
    let a_param = U256::from_bytes_be(&[
        0xFF, 0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00,
        0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFC,
    ]).unwrap();

    let fp_gy = Fp::new(gy, p);
    let lhs = fp_gy.sqr(); // y²

    let fp_a_param = Fp::new(a_param, p);
    let fp_b = Fp::new(curve_b, p);
    let rhs = fp_gx.sqr().mul(&fp_gx).add(&fp_a_param.mul(&fp_gx)).add(&fp_b); // x³ + ax + b

    println!("\n=== 测试 5: G 在曲线上? y² = x³ + ax + b ===");
    println!("y² (fused):    {}", lhs.v.to_hex());
    println!("x³+ax+b (fused): {}", rhs.v.to_hex());

    // 参考实现
    let lhs_ref = gy.mul_mod(&gy, &p);
    let gx3_ref = gx.mul_mod(&gx, &p).mul_mod(&gx, &p);
    let ax_ref = a_param.mul_mod(&gx, &p);
    let rhs_ref = gx3_ref.add_mod(&ax_ref, &p).add_mod(&curve_b, &p);
    println!("y² (ref):      {}", lhs_ref.to_hex());
    println!("x³+ax+b (ref): {}", rhs_ref.to_hex());
    println!("G on curve (fused): {}", lhs.v == rhs.v);
    println!("G on curve (ref):   {}", lhs_ref == rhs_ref);

    assert!(fused_result.v == ref_result, "模乘不匹配: fused != ref");
    assert!(fused_result2.v == ref_result2, "平方不匹配: fused != ref");
}
