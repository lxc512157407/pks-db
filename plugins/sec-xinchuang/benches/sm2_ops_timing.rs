//! SM2 加密/解密/验签/密钥生成 时序泄露检测（Plan 14 S14.5 补充）
//!
//! 补充覆盖 4 个已实现但未做 dudect 的 SM2 操作：
//! - `Sm2KeyPair::from_private_key`（含验证逻辑）
//! - `Sm2Signature::verify`（验签）
//! - `sm2_encrypt`（加密）
//! - `sm2_decrypt`（解密）

#[path = "dudect_common.rs"]
mod dudect_common;

use dudect_common::{run_dudect, sample_count};
use pks_db::crypto::sm2::{sm2_decrypt, sm2_encrypt, Sm2KeyPair, Sm2Signature};

// ---------------------------------------------------------------------------
// 确定性随机数据生成（LCG，CI 可复现）
// ---------------------------------------------------------------------------

fn random_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut data = vec![0u8; len];
    let mut state = seed.wrapping_mul(0x9E3779B97F4A7C15u64);
    for byte in data.iter_mut() {
        state = state
            .wrapping_mul(6364136223846793005u64)
            .wrapping_add(1442695040888963407u64);
        *byte = (state >> 33) as u8;
    }
    data
}

fn main() {
    let samples = sample_count();
    println!(
        "=== SM2 ops (encrypt/decrypt/verify/keygen) dudect 时序泄露检测（样本量 {}）===",
        samples
    );
    println!();

    // 预生成固定密钥对
    let keypair = Sm2KeyPair::generate().expect("SM2 密钥对生成失败");

    // -----------------------------------------------------------------------
    // sm2_encrypt_dudect
    // -----------------------------------------------------------------------
    let fixed_plain: Vec<u8> = vec![0xCC; 32];
    let random_plains = (0u64..).map(|i| random_bytes(i, 32));

    let tau_enc = run_dudect(
        "sm2_encrypt_dudect",
        &fixed_plain,
        random_plains,
        |plain| {
            let _ = sm2_encrypt(&keypair.public_key, plain);
        },
        samples,
    );
    println!();

    // -----------------------------------------------------------------------
    // sm2_decrypt_dudect
    // -----------------------------------------------------------------------
    // 用固定密钥加密一批密文作为输入
    let fixed_ct = sm2_encrypt(&keypair.public_key, &fixed_plain)
        .expect("生成固定密文失败");
    let random_cts = (0u64..).map(|i| {
        sm2_encrypt(&keypair.public_key, &random_bytes(i + 10_000, 32))
            .expect("生成随机密文失败")
    });

    let tau_dec = run_dudect(
        "sm2_decrypt_dudect",
        &fixed_ct,
        random_cts,
        |ct| {
            let _ = sm2_decrypt(&keypair, ct);
        },
        samples,
    );
    println!();

    // -----------------------------------------------------------------------
    // sm2_verify_dudect
    // -----------------------------------------------------------------------
    let fixed_msg: Vec<u8> = vec![0xDD; 32];
    let sig = Sm2Signature::sign(&keypair, &fixed_msg).expect("签名失败");
    let random_msgs = (0u64..).map(|i| random_bytes(i + 20_000, 32));

    let tau_ver = run_dudect(
        "sm2_verify_dudect",
        &fixed_msg,
        random_msgs,
        |msg| {
            // 对固定签名验签；消息变化时预期返回 true 或 false，
            // 但计算时间不应依赖消息内容
            let _ = Sm2Signature::verify(&keypair.public_key, msg, &sig);
        },
        samples,
    );
    println!();

    // -----------------------------------------------------------------------
    // sm2_keygen_dudect
    // -----------------------------------------------------------------------
    // 测试 from_private_key 的常量时间性（generate 已含 CSPRNG 噪声，不适用）
    let fixed_key: Vec<u8> = keypair.export_private_key().to_vec();
    let random_keys = (0u64..).map(|i| {
        let mut k = random_bytes(i + 30_000, 32);
        // 确保 d ∈ [1, n-1]：将高 4 位置零规避 ≥ n 的机会
        k[0] &= 0x0F;
        // 确保非零
        if k.iter().all(|&b| b == 0) {
            k[31] = 1;
        }
        k
    });

    let tau_key = run_dudect(
        "sm2_keygen_dudect",
        &fixed_key,
        random_keys,
        |key_bytes| {
            let _ = Sm2KeyPair::from_private_key(key_bytes);
        },
        samples,
    );
    println!();

    let max_tau = tau_enc
        .max(tau_dec)
        .max(tau_ver)
        .max(tau_key);
    println!(
        "SM2 ops dudect 完成，最大 |tau| = {:.4}",
        max_tau
    );
}
