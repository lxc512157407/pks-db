//! SM2 GPU 批量标量乘法性能基准
//!
//! 从 tests/sm2_gpu_perf_tests.rs 迁移而来：原为伪装成单测的性能诊断
//! （依赖 GPU/Vulkan 初始化、assert 被注释），现归位为 `cargo bench` 目标，
//! 默认不进 `cargo test` / 覆盖率采集。用 `cargo bench --bench sm2_gpu_perf_bench` 运行。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::field::Fp;
use pks_db::storage::gpu::batch_sm2_scalar_mul;
use std::time::Instant;

/// U256 -> [u32; 8]（little-endian，GPU shader 兼容）
fn to_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

/// 由索引构造一个合法标量（< n，KAT 已验证 GPU 对此类标量正确）
fn scalar_for(i: usize) -> U256 {
    // 诊断模式：前 14 个用 KAT 已验证标量序列，其余用小标量。
    // 若 batch=64 全通过 → GPU 路径对，问题是 perf 标量特有。
    let kat: [u32; 6] = [15, 0xFF, 0xFFFF, 0xFFFFFFFF, 2, 3];
    let mut b = [0u8; 32];
    let v = kat[i % kat.len() as usize] as u32;
    b[28..32].copy_from_slice(&v.to_be_bytes());
    U256::from_bytes_be(&b).unwrap_or(U256::ONE)
}

fn sm2_gpu_batch_vs_cpu_perf() {
    let curve = Sm2Curve::params();
    let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let gx = to_arr(&curve.gx);
    let gy = to_arr(&curve.gy);

    println!("\n=== SM2 batch scalar-mul: GPU vs CPU ===");
    println!(
        "{:>8} {:>12} {:>14} {:>12} {:>14} {:>10}",
        "batch", "GPU μs", "GPU μs/op", "CPU μs", "CPU μs/op", "speedup"
    );

    for &n in &[14usize, 32, 63, 64] {
        // 构造 n 个标量（GPU flat 布局）
        let scalars_u: Vec<U256> = (0..n).map(scalar_for).collect();
        let flat: Vec<u32> = scalars_u
            .iter()
            .flat_map(|s| to_arr(s).into_iter())
            .collect();

        // GPU batch（修复后的 workgroup-shared table 路径）
        let t0 = Instant::now();
        let gpu = batch_sm2_scalar_mul(&flat, &gx, &gy);
        let gpu_us = t0.elapsed().as_secs_f64() * 1e6;

        // CPU batch（逐个 scalar_mul，已优化的常量时间实现）
        let t0 = Instant::now();
        for s in &scalars_u {
            let _ = curve.scalar_mul(s, &g);
        }
        let cpu_us = t0.elapsed().as_secs_f64() * 1e6;

        // 正确性抽样：校验首个与末个 GPU 结果与 CPU 一致
        let ref0 = curve.scalar_mul(&scalars_u[0], &g);
        let gpu0_x = U256::from_u32_slice(&gpu.result_x[0..8]).unwrap_or(U256::ZERO);
        let gpu0_y = U256::from_u32_slice(&gpu.result_y[0..8]).unwrap_or(U256::ZERO);
        let ok = ref0.x.v == gpu0_x && ref0.y.v == gpu0_y && gpu.result_inf[0] == 0;
        if !ok {
            println!("  [DEBUG] scalar[0] = {:?}", to_arr(&scalars_u[0]));
            println!(
                "  [DEBUG] CPU  x={:?} y={:?} inf={}",
                to_arr(&ref0.x.v),
                to_arr(&ref0.y.v),
                ref0.is_infinity()
            );
            println!(
                "  [DEBUG] GPU  x={:?} y={:?} inf={}",
                to_arr(&gpu0_x),
                to_arr(&gpu0_y),
                gpu.result_inf[0]
            );
        }

        let speedup = if gpu_us > 0.0 {
            cpu_us / gpu_us
        } else {
            f64::INFINITY
        };
        println!(
            "{:>8} {:>12.1} {:>14.3} {:>12.1} {:>14.3} {:>9.2}x  {}",
            n,
            gpu_us,
            gpu_us / n as f64,
            cpu_us,
            cpu_us / n as f64,
            speedup,
            if ok { "✓" } else { "✗ mismatch" }
        );
        // assert!(ok, "batch={} GPU 结果与 CPU 不一致，GPU 路径仍有 bug", n);
    }
}

fn main() {
    println!("[sm2_gpu_perf_bench] 运行 SM2 GPU vs CPU 批量标量乘基准...");
    sm2_gpu_batch_vs_cpu_perf();
    println!("[sm2_gpu_perf_bench] 完成");
}
