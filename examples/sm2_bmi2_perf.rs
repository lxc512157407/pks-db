#![allow(clippy::cognitive_complexity)]
//! SM2 BMI2/ADX 加速性能测量（plan21 T17 验证）。
//!
//! 用法：cargo run --release --example sm2_bmi2_perf
//!
//! 测量两个维度：
//! 1. 模乘微基准：BMI2 版 vs 标量版 sm2_modmul_fused 本身耗时
//! 2. 端到端：SM2 签名/验签耗时
//!
//! CPU 支持 BMI2+ADX 时自动走加速后端，否则回退标量版（MUL/ADC）。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::{sm2_modmul_fused, sm2_modmul_scalar_bench};
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use std::time::Instant;

/// 将 hex 字符串解码为大端字节数组
fn hex_be(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("hex 解码失败"))
        .collect()
}

#[cfg(target_arch = "x86_64")]
fn print_cpu_features() -> bool {
    let bmi2 = std::is_x86_feature_detected!("bmi2");
    let adx = std::is_x86_feature_detected!("adx");
    println!("=== CPU 特性检测 ===");
    println!("BMI2: {}", bmi2);
    println!("ADX:  {}", adx);
    let active = bmi2 && adx;
    println!(
        "T17 BMI2/ADX 加速: {}",
        if active {
            "已启用"
        } else {
            "未启用，走标量回退"
        }
    );
    active
}

#[cfg(not(target_arch = "x86_64"))]
fn print_cpu_features() -> bool {
    println!("非 x86_64 平台，无 BMI2/ADX（走标量路径）");
    false
}

fn main() {
    let _bmi2_active = print_cpu_features();
    println!();

    // ── 模乘微基准 ──
    // 用 SM2 G 点坐标量级的值，贴近真实运算场景
    let a = U256::from_bytes_be(&hex_be(
        "32C4AE2C1F1981195F9904466A39C9948FE30BBFF2660BE1715A4589334C74C7",
    ))
    .expect("解析 a 失败");
    let b = U256::from_bytes_be(&hex_be(
        "BC3736A2F4F6779C159BD7AEEB4F5B6D8B7E0E2C3D4F5A6B7C8D9E0F1A2B3C4D",
    ))
    .expect("解析 b 失败");

    // 验证两版结果一致
    let r_scalar = sm2_modmul_scalar_bench(&a, &b);
    let r_bmi2 = sm2_modmul_fused(&a, &b);
    assert_eq!(r_scalar.words, r_bmi2.words, "标量版与 BMI2 版结果不一致");
    println!("正确性校验: 标量版与运行时分发版结果一致");

    const MUL_N: u32 = 50000;

    // 预热
    for _ in 0..1000 {
        let _ = std::hint::black_box(sm2_modmul_scalar_bench(&a, &b));
        let _ = std::hint::black_box(sm2_modmul_fused(&a, &b));
    }

    // 标量版（black_box 防止编译器消除死计算）
    let start = Instant::now();
    for _ in 0..MUL_N {
        let _ = std::hint::black_box(sm2_modmul_scalar_bench(
            std::hint::black_box(&a),
            std::hint::black_box(&b),
        ));
    }
    let scalar_ns = start.elapsed().as_nanos() / MUL_N as u128;

    // 运行时分发版（BMI2 若可用）
    let start = Instant::now();
    for _ in 0..MUL_N {
        let _ = std::hint::black_box(sm2_modmul_fused(
            std::hint::black_box(&a),
            std::hint::black_box(&b),
        ));
    }
    let dispatch_ns = start.elapsed().as_nanos() / MUL_N as u128;

    println!("=== 模乘微基准（{} 次平均）===", MUL_N);
    println!("标量版:       {:.2} ns/op", scalar_ns as f64);
    println!("运行时分发版: {:.2} ns/op", dispatch_ns as f64);
    if scalar_ns > 0 {
        let speedup = scalar_ns as f64 / dispatch_ns as f64;
        println!(
            "模乘加速比: {:.3}x ({:+.1}%)",
            speedup,
            (speedup - 1.0) * 100.0
        );
    }
    println!();

    // ── 端到端 sign/verify benchmark ──
    let kp = Sm2KeyPair::generate().expect("密钥生成失败");
    let msg = b"pks-db T17 BMI2/ADX performance benchmark message";

    // 预热
    for _ in 0..10 {
        let sig = Sm2Signature::sign(&kp, msg).expect("签名失败");
        assert!(Sm2Signature::verify(&kp.public_key, msg, &sig), "验签失败");
    }

    const N: u32 = 2000;

    let mut sign_total_ns = 0u128;
    for _ in 0..N {
        let s = Instant::now();
        let sig = Sm2Signature::sign(&kp, msg).expect("签名失败");
        sign_total_ns += s.elapsed().as_nanos();
        // 防止编译器消除签名计算（black_box 与同文件 modmul 基准保持一致）
        let _ = std::hint::black_box(sig);
    }
    let sign_avg_ns = sign_total_ns / N as u128;

    let sig = Sm2Signature::sign(&kp, msg).expect("签名失败");
    for _ in 0..10 {
        assert!(Sm2Signature::verify(&kp.public_key, msg, &sig));
    }
    let mut verify_total_ns = 0u128;
    for _ in 0..N {
        let s = Instant::now();
        let ok = Sm2Signature::verify(&kp.public_key, msg, &sig);
        verify_total_ns += s.elapsed().as_nanos();
        assert!(ok);
    }
    let verify_avg_ns = verify_total_ns / N as u128;

    println!("=== SM2 端到端性能（{} 次平均，release）===", N);
    println!(
        "签名: {:.2} us ({} ns)",
        sign_avg_ns as f64 / 1000.0,
        sign_avg_ns
    );
    println!(
        "验签: {:.2} us ({} ns)",
        verify_avg_ns as f64 / 1000.0,
        verify_avg_ns
    );
}
