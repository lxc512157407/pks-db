//! SM2 签名时序泄露检测（Plan 14 S14.5）。
//!
//! 验证 `Sm2Signature::sign`（S14.3 已集成 hedged nonce）的常量时间性。
//! hedged nonce 设计目标：
//! - 抗 bad RNG（确定性前缀提供熵）
//! - 抗故障注入（aux_random 每次刷新）
//! - 不引入时序泄露（dudect |tau| < 0.20）

#[path = "dudect_common.rs"]
mod dudect_common;

use dudect_common::{run_dudect, sample_count};
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};

/// 生成确定性随机消息（LCG，CI 可复现）。
fn random_message(seed: u64) -> Vec<u8> {
    let mut msg = vec![0u8; 32];
    let mut state = seed.wrapping_mul(0x6A09E667F3BCC909u64);
    for byte in msg.iter_mut() {
        state = state.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64);
        *byte = (state >> 33) as u8;
    }
    msg
}

fn main() {
    let samples = sample_count();
    println!("=== SM2 sign (hedged) dudect 时序泄露检测（样本量 {}）===", samples);
    println!();

    // 固定密钥对（每个测试用同一密钥，测消息变化时的时序）
    let keypair = Sm2KeyPair::generate().expect("SM2 密钥对生成失败");

    // 固定消息（控制组）
    let fixed_msg: Vec<u8> = vec![0xBB; 32];

    // 随机消息迭代器（实验组）
    let random_msgs = (0u64..).map(|i| random_message(i));

    // SM2 sign dudect
    // sign 内部用 hedged nonce，每次调用 k 不同（设计如此）
    // 被测：消息内容是否影响签名时间（应常量时间）
    let tau = run_dudect(
        "sm2_sign_dudect",
        &fixed_msg,
        random_msgs,
        |msg| {
            let _ = Sm2Signature::sign(&keypair, msg);
        },
        samples,
    );

    println!();
    println!("SM2 sign dudect 完成，|tau| = {:.4}", tau);
}
