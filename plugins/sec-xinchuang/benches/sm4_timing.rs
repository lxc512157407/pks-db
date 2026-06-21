//! SM4 时序泄露检测（Plan 14 S14.5）。
//!
//! 测试 `Sm4Cipher::encrypt_block` 的常量时间性——该函数内部经过
//! `tau()`（S-box 查表，已由 S14.1 bitsliced 替换为常量时间实现）。
//!
//! ## 为什么测 encrypt_block 而非 tau
//!
//! `tau()` 是私有函数，插件 crate 无法直接调用。测 `encrypt_block`
//! 是端到端验证（铁律 11：追到行为层），覆盖 S-box + 线性变换完整路径。

#[path = "dudect_common.rs"]
mod dudect_common;

use dudect_common::{run_dudect, sample_count};
use pks_db::crypto::sm4::Sm4Cipher;

fn main() {
    let samples = sample_count();
    println!("=== SM4 dudect 时序泄露检测（样本量 {}）===", samples);
    println!();

    // 固定密钥（所有字节 = 0x00）
    let fixed_key = [0x00u8; 16];
    let cipher = Sm4Cipher::new(&fixed_key);

    // 固定明文块（控制组）
    let fixed_block = [0x00u8; 16];

    // 随机明文块迭代器（实验组）
    // 使用简单的 LCG 生成确定性随机数（CI 可复现）
    let random_blocks = (0u64..).map(|i| {
        let mut blk = [0u8; 16];
        // LCG: x_{n+1} = (a*x_n + c) mod m
        let mut state = i.wrapping_mul(0x9E3779B97F4A7C15);
        for byte in blk.iter_mut() {
            state = state.wrapping_mul(6364136223846793005u64).wrapping_add(1442695040888963407u64);
            *byte = (state >> 33) as u8;
        }
        blk
    });

    // SM4 encrypt_block dudect
    // 被测：cipher.encrypt_block(&block)
    // 闭包捕获 cipher 引用，block 作为参数传入
    let tau = run_dudect(
        "sm4_encrypt_block_dudect",
        &fixed_block,
        random_blocks,
        |blk| {
            // 黑盒：防止编译器优化掉整个调用
            let _ = cipher.encrypt_block(blk);
        },
        samples,
    );

    println!();
    println!("SM4 dudect 完成，|tau| = {:.4}", tau);
}
