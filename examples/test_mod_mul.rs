//! 直接测试 mod_mul 算法
//! 用法: cargo run --example test_mod_mul --features gpu

use pks_db::crypto::big_int::U256;
use pks_db::storage::gpu::batch_sm2_scalar_mul;

fn to_le_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

fn main() {
    println!("=== SM2 GPU mod_mul 验证测试 ===\n");
    
    // SM2 素数 p
    let p = U256::from_hex("FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF").unwrap();
    println!("p = {}", p.to_hex());
    
    // 测试 1: a = 2, b = 3
    let a = U256::from(2u64);
    let b = U256::from(3u64);
    let cpu_result = a.mul_mod(&b, &p);
    println!("\n测试 1: a=2, b=3");
    println!("CPU 结果: {}", cpu_result.to_hex());
    
    // 测试 2: a = p-1, b = p-1
    let p_minus_1 = p.sub_mod(&U256::ONE, &p);
    let cpu_result2 = p_minus_1.mul_mod(&p_minus_1, &p);
    println!("\n测试 2: a=b=p-1");
    println!("CPU 结果: {}", cpu_result2.to_hex());
    
    // 测试 3: 标量乘法 k=1
    println!("\n=== 标量乘法测试 ===");
    use pks_db::crypto::ec::Sm2Curve;
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let gx = to_le_arr(&g.x.v);
    let gy = to_le_arr(&g.y.v);
    
    // k=1
    let mut k_bytes = [0u8; 32];
    k_bytes[31] = 1;
    let k1 = U256::from_bytes_be(&k_bytes).unwrap();
    let mut scalars1 = vec![0u32; 8];
    let _ = k1.to_u32_slice(&mut scalars1);
    
    let result1 = batch_sm2_scalar_mul(&scalars1, &gx, &gy);
    let cpu1 = curve.scalar_mul(&k1, &g);
    
    println!("k=1:");
    println!("  CPU X: {}", cpu1.x.v.to_hex());
    println!("  GPU X: {}", U256::from_u32_slice(&result1.result_x).to_hex());
    println!("  CPU Y: {}", cpu1.y.v.to_hex());
    println!("  GPU Y: {}", U256::from_u32_slice(&result1.result_y).to_hex());
    
    let x_match = cpu1.x.v == U256::from_u32_slice(&result1.result_x);
    let y_match = cpu1.y.v == U256::from_u32_slice(&result1.result_y);
    println!("  X 匹配: {}", if x_match { "✅" } else { "❌" });
    println!("  Y 匹配: {}", if y_match { "✅" } else { "❌" });
    
    // k=15
    k_bytes[31] = 15;
    let k15 = U256::from_bytes_be(&k_bytes).unwrap();
    let mut scalars15 = vec![0u32; 8];
    let _ = k15.to_u32_slice(&mut scalars15);
    
    let result15 = batch_sm2_scalar_mul(&scalars15, &gx, &gy);
    let cpu15 = curve.scalar_mul(&k15, &g);
    
    println!("\nk=15:");
    println!("  CPU X: {}", cpu15.x.v.to_hex());
    println!("  GPU X: {}", U256::from_u32_slice(&result15.result_x).to_hex());
    println!("  CPU Y: {}", cpu15.y.v.to_hex());
    println!("  GPU Y: {}", U256::from_u32_slice(&result15.result_y).to_hex());
    
    let x_match15 = cpu15.x.v == U256::from_u32_slice(&result15.result_x);
    let y_match15 = cpu15.y.v == U256::from_u32_slice(&result15.result_y);
    println!("  X 匹配: {}", if x_match15 { "✅" } else { "❌" });
    println!("  Y 匹配: {}", if y_match15 { "✅" } else { "❌" });
    
    if x_match && y_match && x_match15 && y_match15 {
        println!("\n🎉 所有测试通过！GPU 修复成功！");
    } else {
        println!("\n❌ 测试失败，需要进一步调试");
    }
}
