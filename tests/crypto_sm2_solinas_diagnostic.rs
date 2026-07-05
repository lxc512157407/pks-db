//! SM2 Solinas约简诊断测试
//!
//! 目标：精确定位sm2_modmul_fused中Solinas约简的错误

use pks_db::crypto::field::Fp;
use pks_db::crypto::big_int::U256;

#[test]
fn diagnose_sm2_multiplication_error() {
    // SM2 素数 p = 2^256 - 2^224 - 2^96 + 2^64 - 1
    let sm2_p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );

    println!("SM2 p: {:016x}", sm2_p.words[3]);
    println!("        {:016x}", sm2_p.words[2]);
    println!("        {:016x}", sm2_p.words[1]);
    println!("        {:016x}", sm2_p.words[0]);

    // 测试1: p-1 的乘法
    let p_minus_1_val = sm2_p.sub_mod(&U256::ONE, &sm2_p);
    let p_minus_1 = Fp::new(p_minus_1_val, sm2_p);

    println!("\np-1: {:016x}", p_minus_1.v.words[3]);
    println!("     {:016x}", p_minus_1.v.words[2]);
    println!("     {:016x}", p_minus_1.v.words[1]);
    println!("     {:016x}", p_minus_1.v.words[0]);

    // (p-1) * 2 mod p 应该等于 p-2
    let two = Fp::new(U256::new(2, 0, 0, 0), sm2_p);
    let result = p_minus_1.mul(&two);

    println!("\n(p-1) * 2 实际结果: {:016x}", result.v.words[3]);
    println!("                {:016x}", result.v.words[2]);
    println!("                {:016x}", result.v.words[1]);
    println!("                {:016x}", result.v.words[0]);

    // 期望值: p-2
    let expected_val = sm2_p.sub_mod(&U256::new(2, 0, 0, 0), &sm2_p);
    let expected = Fp::new(expected_val, sm2_p);

    println!("\np-2 期望值: {:016x}", expected.v.words[3]);
    println!("          {:016x}", expected.v.words[2]);
    println!("          {:016x}", expected.v.words[1]);
    println!("          {:016x}", expected.v.words[0]);

    // 检查是否相等
    if result.v.words[0] == expected.v.words[0]
        && result.v.words[1] == expected.v.words[1]
        && result.v.words[2] == expected.v.words[2]
        && result.v.words[3] == expected.v.words[3]
    {
        println!("\n✅ 测试通过：(p-1) * 2 = p-2");
    } else {
        println!("\n❌ 测试失败：(p-1) * 2 ≠ p-2");
        println!("BUG确认：SM2 Solinas约简产生错误结果");
    }
}

#[test]
fn test_simple_multiplication() {
    let sm2_p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );

    // 简单测试: 100 * 200 = 20000
    let a = Fp::new(U256::new(100, 0, 0, 0), sm2_p);
    let b = Fp::new(U256::new(200, 0, 0, 0), sm2_p);
    let result = a.mul(&b);

    println!("100 * 200 = {}", result.v.words[0]);

    if result.v.words[0] == 20000 && result.v.words[1] == 0 {
        println!("✅ 简单乘法正确");
    } else {
        println!("❌ 简单乘法也错误！");
    }
}

#[test]
fn test_boundary_values() {
    let sm2_p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );

    // 测试1: 1 * 1 = 1
    let one = Fp::new(U256::new(1, 0, 0, 0), sm2_p);
    let result = one.mul(&one);
    println!("1 * 1 = {}", result.v.words[0]);
    assert_eq!(result.v.words[0], 1, "1*1=1应该成立");

    // 测试2: 2 * 2 = 4
    let two = Fp::new(U256::new(2, 0, 0, 0), sm2_p);
    let result = two.mul(&two);
    println!("2 * 2 = {}", result.v.words[0]);
    assert_eq!(result.v.words[0], 4, "2*2=4应该成立");

    // 测试3: 3 * 3 = 9
    let three = Fp::new(U256::new(3, 0, 0, 0), sm2_p);
    let result = three.mul(&three);
    println!("3 * 3 = {}", result.v.words[0]);
    assert_eq!(result.v.words[0], 9, "3*3=9应该成立");

    println!("✅ 边界值测试通过");
}
