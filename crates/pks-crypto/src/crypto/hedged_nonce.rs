//! Hedged nonce 生成（确定性 + 随机扰动）。
//!
//! 参考 IETF [draft-irtf-cfrg-det-sigs-with-noise](https://datatracker.ietf.org/doc/draft-irtf-cfrg-det-sigs-with-noise/)
//! 和 Ed25519 hedged mode。
//!
//! ## 安全属性
//!
//! - **抗 bad RNG**：即使 CSPRNG 完全失效（返回全 0），k 仍有确定性前缀的熵
//! - **抗故障注入**：每次签名 k 不同（aux_random 提供额外熵）
//! - **向后兼容**：aux_random = 0 时退化为 RFC 6979 确定性 nonce
//!
//! ## 算法
//!
//! ```text
//! prefix = SM3(private_key || message)       // 确定性基础
//! aux_random = CSPRNG(32 bytes)               // 随机扰动
//! k = SM3(prefix || aux_random)               // 混合 nonce
//! ```

use super::big_int::U256;
use super::rng;
use super::sm3::Sm3Hash;
use crate::error::PksResult;

/// 生成 hedged nonce（确定性 + 随机扰动）。
///
/// # 参数
///
/// - `private_key`：签名私钥 d（确定性种子的来源）
/// - `message`：待签名消息
///
/// # 返回
///
/// `Ok(k)`：256-bit hedged nonce，k ∈ [1, 2^256)。
/// `Err`：CSPRNG 故障或字节解析失败。
///
/// # 安全说明
///
/// k 几乎必然 < n（概率 > 1 - 2^-128），调用方的重试循环会处理极端情况。
pub fn generate_hedged_nonce(private_key: &U256, message: &[u8]) -> PksResult<U256> {
    // 确定性前缀：吸收私钥 + 消息（RFC 6979 风格）
    let mut prefix_hasher = Sm3Hash::new();
    prefix_hasher.update(&private_key.to_bytes_be());
    prefix_hasher.update(message);
    let prefix = prefix_hasher.finalize();

    // 随机扰动：32 字节 CSPRNG 输出
    let mut aux_random = [0u8; 32];
    rng::fill_random(&mut aux_random)?;

    // 混合 nonce：SM3(prefix || aux_random)
    let mut mixer = Sm3Hash::new();
    mixer.update(&prefix);
    mixer.update(&aux_random);
    let k_bytes = mixer.finalize();

    let k = U256::from_bytes_be(&k_bytes)?;
    // k=0 概率 2^-256，用 1 替代保证非零
    Ok(if k.is_zero() { U256::ONE } else { k })
}
