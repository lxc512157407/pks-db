//! SM2 GPU 调试测试 - 逐步验证正确性

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::storage::gpu::batch_sm2_scalar_mul;

/// U256 -> [u32; 8] little-endian（与 GPU 格式一致）
fn to_le_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

/// 打印坐标对比
fn print_point_compare(name: &str, cpu: &EcPoint, gpu_x: &[u32], gpu_y: &[u32], gpu_inf: u32) {
    let mut cpu_x = [0u32; 8];
    let mut cpu_y = [0u32; 8];
    let _ = cpu.x.v.to_u32_slice(&mut cpu_x);
    let _ = cpu.y.v.to_u32_slice(&mut cpu_y);

    println!("\n=== {} ===", name);
    println!("CPU inf: {}, GPU inf: {}", cpu.is_infinity(), gpu_inf);
    println!("CPU X: {:08x?}", cpu_x);
    println!("GPU X: {:08x?}", gpu_x);
    println!("CPU Y: {:08x?}", cpu_y);
    println!("GPU Y: {:08x?}", gpu_y);

    let x_match = cpu_x == gpu_x;
    let y_match = cpu_y == gpu_y;
    let inf_match = cpu.is_infinity() == (gpu_inf != 0);

    println!("X 匹配: {}", if x_match { "✅" } else { "❌" });
    println!("Y 匹配: {}", if y_match { "✅" } else { "❌" });
    println!("inf 匹配: {}", if inf_match { "✅" } else { "❌" });

    if !x_match || !y_match || !inf_match {
        panic!("{} 结果不匹配!", name);
    }
}

#[test]
#[cfg(feature = "gpu")]
fn test_scalar_mul_k_equals_1() {
    // k = 1 应该返回基点本身
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let gx = to_le_arr(&g.x.v);
    let gy = to_le_arr(&g.y.v);

    // k = 1 的小端字节
    let mut k_bytes = [0u8; 32];
    k_bytes[31] = 1; // big-endian，最低位字节放在最后
    let k = U256::from_bytes_be(&k_bytes).unwrap();

    let mut scalars = vec![0u32; 8];
    let _ = k.to_u32_slice(&mut scalars);

    println!("Testing k = 1 (should return G itself)");
    println!("G.x = {:08x?}", gx);
    println!("G.y = {:08x?}", gy);
    println!("k as u32 LE: {:08x?}", scalars);

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    let cpu_result = curve.scalar_mul(&k, &g);
    print_point_compare(
        "k=1",
        &cpu_result,
        &result.result_x,
        &result.result_y,
        result.result_inf[0],
    );
}

#[test]
#[cfg(feature = "gpu")]
fn test_scalar_mul_k_equals_2() {
    // k = 2 应该返回 double(G)
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let gx = to_le_arr(&g.x.v);
    let gy = to_le_arr(&g.y.v);

    let mut k_bytes = [0u8; 32];
    k_bytes[31] = 2;
    let k = U256::from_bytes_be(&k_bytes).unwrap();

    let mut scalars = vec![0u32; 8];
    let _ = k.to_u32_slice(&mut scalars);

    println!("Testing k = 2 (should return 2G)");

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    let cpu_result = curve.scalar_mul(&k, &g);
    print_point_compare(
        "k=2",
        &cpu_result,
        &result.result_x,
        &result.result_y,
        result.result_inf[0],
    );
}

#[test]
#[cfg(feature = "gpu")]
fn test_scalar_mul_k_equals_15() {
    // k = 15 (0xF) - 与 perf 测试相同的标量
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let gx = to_le_arr(&g.x.v);
    let gy = to_le_arr(&g.y.v);

    let mut k_bytes = [0u8; 32];
    k_bytes[31] = 15;
    let k = U256::from_bytes_be(&k_bytes).unwrap();

    let mut scalars = vec![0u32; 8];
    let _ = k.to_u32_slice(&mut scalars);

    println!("Testing k = 15 (0xF)");

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    let cpu_result = curve.scalar_mul(&k, &g);
    print_point_compare(
        "k=15",
        &cpu_result,
        &result.result_x,
        &result.result_y,
        result.result_inf[0],
    );
}

#[test]
#[cfg(feature = "gpu")]
fn test_small_scalars_batch() {
    // 批量测试 k = 1, 2, 3, 4, 5, 6, 7, 8
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let gx = to_le_arr(&g.x.v);
    let gy = to_le_arr(&g.y.v);

    let mut scalars = Vec::with_capacity(8 * 8);
    for k_val in 1..=8 {
        let mut k_bytes = [0u8; 32];
        k_bytes[31] = k_val as u8;
        let k = U256::from_bytes_be(&k_bytes).unwrap();
        let mut arr = [0u32; 8];
        let _ = k.to_u32_slice(&mut arr);
        scalars.extend_from_slice(&arr);
    }

    println!("Testing batch k = 1..8");

    let result = batch_sm2_scalar_mul(&scalars, &gx, &gy);

    for i in 0..8 {
        let k_val = i + 1;
        let mut k_bytes = [0u8; 32];
        k_bytes[31] = k_val as u8;
        let k = U256::from_bytes_be(&k_bytes).unwrap();
        let cpu_result = curve.scalar_mul(&k, &g);
        let gpu_x = &result.result_x[i * 8..(i + 1) * 8];
        let gpu_y = &result.result_y[i * 8..(i + 1) * 8];
        let gpu_inf = result.result_inf[i];

        print_point_compare(&format!("k={}", k_val), &cpu_result, gpu_x, gpu_y, gpu_inf);
    }
}
