//! SM2 点运算 + SM3 哈希时序泄露检测（Plan 14 S14.5）。
//!
//! 测试三个常量时间原语：
//! - `Sm2Curve::add`（EC 点加法，S14.2 RCB 已应用于 scalar_mul）
//! - `Sm2Curve::scalar_mul`（标量乘法，已由 S14.2 RCB 替换）
//! - `Sm3Hash::hash`（SM3 哈希，天然无数据依赖分支）

#[path = "dudect_common.rs"]
mod dudect_common;

use dudect_common::{run_dudect, sample_count};
use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::sm3::Sm3Hash;

/// 生成确定性随机标量（LCG，CI 可复现）。
fn random_scalar(seed: u64) -> U256 {
    let mut bytes = [0u8; 32];
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15u64);
    for byte in bytes.iter_mut() {
        state = state.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64);
        *byte = (state >> 33) as u8;
    }
    U256::from_bytes_be(&bytes).unwrap_or(U256::ONE)
}

/// 生成确定性随机消息（LCG）。
fn random_message(seed: u64, len: usize) -> Vec<u8> {
    let mut msg = vec![0u8; len];
    let mut state = seed.wrapping_mul(0x6A09E667F3BCC909u64);
    for byte in msg.iter_mut() {
        state = state.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64);
        *byte = (state >> 33) as u8;
    }
    msg
}

fn main() {
    let samples = sample_count();
    println!("=== SM2/SM3 dudect 时序泄露检测（样本量 {}）===", samples);
    println!();

    let curve = Sm2Curve::params();
    let g = curve.generator();

    // 构造第二个点用于 add 测试（G 的倍数，确保不等于 G）
    let two = U256::from_bytes_be(&{
        let mut b = [0u8; 32];
        b[31] = 2;
        b
    }).unwrap();
    let g2 = curve.scalar_mul(&two, &g);

    // --- sm2_ec_add_dudect ---
    let fixed_pair = (g, g2);
    let random_pairs = (0u64..).map(|i| {
        let k = random_scalar(i + 1000);
        let p = curve.scalar_mul(&k, &g);
        let k2 = random_scalar(i + 2000);
        let p2 = curve.scalar_mul(&k2, &g);
        (p, p2)
    });

    let tau_add = run_dudect(
        "sm2_ec_add_dudect",
        &fixed_pair,
        random_pairs,
        |(p1, p2)| {
            let _ = curve.add(p1, p2);
        },
        samples,
    );

    println!();

    // --- sm2_scalar_mul_dudect ---
    let fixed_scalar = random_scalar(42);
    let fixed_point = g;
    let random_scalars = (0u64..).map(|i| random_scalar(i + 5000));

    let tau_mul = run_dudect(
        "sm2_scalar_mul_dudect",
        &fixed_scalar,
        random_scalars,
        |k| {
            let _ = curve.scalar_mul(k, &fixed_point);
        },
        samples,
    );

    println!();

    // --- sm3_hash_dudect ---
    let fixed_msg: Vec<u8> = vec![0xAA; 64];
    let random_msgs = (0u64..).map(|i| random_message(i, 64));

    let tau_sm3 = run_dudect(
        "sm3_hash_dudect",
        &fixed_msg,
        random_msgs,
        |msg| {
            let _ = Sm3Hash::hash(msg);
        },
        samples,
    );

    println!();
    let max_tau = tau_add.max(tau_mul).max(tau_sm3);
    println!("SM2/SM3 dudect 完成，最大 |tau| = {:.4}", max_tau);
}
