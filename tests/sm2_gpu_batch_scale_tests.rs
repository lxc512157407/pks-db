#![cfg(feature = "crypto-gm")]
//! SM2 GPU 批量标量乘法性能测试
//!
//! 测试不同 batch 大小下 GPU 的吞吐。
//! 注意：Windows TDR 限制 GPU 单次执行 ~2 秒，大 batch 会触发驱动重置。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::field::Fp;
use pks_db::storage::gpu::batch_sm2_scalar_mul;
use std::io::Write;
use std::time::Instant;

fn to_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

fn make_scalars(n: usize) -> Vec<U256> {
    (0..n)
        .map(|i| {
            let seed = (i as u64)
                .wrapping_mul(0x9E3779B97F4A7C15)
                .wrapping_add(0x12345678);
            let mut b = [0u8; 32];
            b[0..8].copy_from_slice(&(seed >> 32).to_be_bytes());
            b[8..16].copy_from_slice(&seed.to_be_bytes());
            b[16..24].copy_from_slice(&(seed.rotate_left(13)).to_be_bytes());
            b[24..32].copy_from_slice(&(seed.rotate_right(7) | 1).to_be_bytes());
            U256::from_bytes_be(&b).unwrap_or(U256::ONE)
        })
        .collect()
}

#[ignore = "perf/stress: heavy benchmark test, run manually"]
#[test]
fn sm2_gpu_large_batch_perf() {
    let curve = Sm2Curve::params();
    let g = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let gx = to_arr(&curve.gx);
    let gy = to_arr(&curve.gy);

    let out_path = format!("{}/target/gpu_perf_result.txt", env!("CARGO_MANIFEST_DIR"));
    let mut out = std::fs::File::create(&out_path).expect("创建结果文件失败");

    let header = "=== SM2 GPU vs CPU (release build) ===";
    let _ = writeln!(out, "{}", header);
    let _ = writeln!(
        out,
        "{:>6} {:>10} {:>12} {:>10} {:>12} {:>8}",
        "batch", "GPU ms", "GPU us/op", "CPU ms", "CPU us/op", "speedup"
    );
    out.flush().unwrap();
    println!("{}", header);

    // GPU warmup
    let warmup = make_scalars(64);
    let warmup_flat: Vec<u32> = warmup.iter().flat_map(|s| to_arr(s).into_iter()).collect();
    let _ = batch_sm2_scalar_mul(&warmup_flat, &gx, &gy);

    // 小 batch 范围（避免 Windows TDR 2 秒超时）
    for &n in &[64usize, 128, 256, 512] {
        let scalars_u = make_scalars(n);
        let flat: Vec<u32> = scalars_u
            .iter()
            .flat_map(|s| to_arr(s).into_iter())
            .collect();

        let t0 = Instant::now();
        let gpu = batch_sm2_scalar_mul(&flat, &gx, &gy);
        let gpu_ms = t0.elapsed().as_secs_f64() * 1e3;

        // CPU 只算前 8 个做校验 + 估算
        let cpu_sample = 8.min(n);
        let t0 = Instant::now();
        let mut cpu_x = vec![0u32; cpu_sample * 8];
        let mut cpu_y = vec![0u32; cpu_sample * 8];
        for (i, s) in scalars_u.iter().take(cpu_sample).enumerate() {
            let r = curve.scalar_mul(s, &g);
            let mut ax = [0u32; 8];
            let mut ay = [0u32; 8];
            let _ = r.x.v.to_u32_slice(&mut ax);
            let _ = r.y.v.to_u32_slice(&mut ay);
            cpu_x[i * 8..(i + 1) * 8].copy_from_slice(&ax);
            cpu_y[i * 8..(i + 1) * 8].copy_from_slice(&ay);
        }
        let cpu_sample_ms = t0.elapsed().as_secs_f64() * 1e3;
        let cpu_ms = cpu_sample_ms * (n as f64 / cpu_sample as f64);

        let ok = (0..cpu_sample).all(|i| {
            cpu_x[i * 8..i * 8 + 8] == gpu.result_x[i * 8..i * 8 + 8]
                && cpu_y[i * 8..i * 8 + 8] == gpu.result_y[i * 8..i * 8 + 8]
        });

        let speedup = cpu_ms / gpu_ms;
        let line = format!(
            "{:>6} {:>10.1} {:>12.1} {:>10.1} {:>12.1} {:>7.2}x  {}",
            n,
            gpu_ms,
            gpu_ms * 1e3 / n as f64,
            cpu_ms,
            cpu_ms * 1e3 / n as f64,
            speedup,
            if ok { "OK" } else { "MISMATCH" }
        );
        let _ = writeln!(out, "{}", line);
        out.flush().unwrap();
        println!("{}", line);
    }

    let _ = writeln!(
        out,
        "\n注: Windows TDR 限制 GPU 单次执行约 2 秒，batch>512 会触发驱动重置"
    );
    out.flush().unwrap();
}
