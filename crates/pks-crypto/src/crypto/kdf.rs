//! 国标密钥派生函数（KDF）
//!
//! 基于 SM3 哈希的计数器模式 KDF，符合 GM/T 0009 标准。
//! 用于 SM2 加密和 SM9 密钥封装/解封过程中从共享秘密派生对称密钥。
//!
//! 实现成熟度: [Full]

use super::sm3::Sm3Hash;
use crate::error::{PksError, PksResult};

/// 从输入密钥材料派生指定长度的密钥字节
///
/// # 参数
/// * `key_material` — 输入密钥材料（通常是椭圆曲线点坐标的拼接）
/// * `out_len` — 期望的输出密钥长度（字节）
///
/// # 返回
/// 派生出的密钥字节向量，长度为 `out_len`。
///
/// # 安全
/// GM/T 0009 要求：若任一派生 32 字节块 K_i 全零，则派生密钥无效。
/// 实现检测全零块并返回 `Err`，避免 hash-to-all-zero 退化时产生弱/零密钥。
pub fn kdf(key_material: &[u8], out_len: usize) -> PksResult<Vec<u8>> {
    let mut result = Vec::with_capacity(out_len);
    let rounds = out_len.div_ceil(32); // 每轮 SM3 输出 32 字节

    for counter in 1..=rounds as u32 {
        let mut input = Vec::with_capacity(key_material.len() + 4);
        input.extend_from_slice(key_material);
        input.extend_from_slice(&counter.to_be_bytes());
        let hash = Sm3Hash::hash(&input);

        // 🟠-7 修复（09-crypto 审计）：拒绝全零派生块。
        // 若某轮 SM3 输出全零（hash-to-all-zero 退化，概率极低但非零），
        // 继续使用会导致密钥流中存在全零段 → 明文直通 → 弱密钥。
        // GM/T 0009 标准明确要求 KDF 必须拒绝全零块。
        //
        // 🟠-5 修复（批次 04 crypto 审计）：错误消息移除 `counter` 轮次。
        // 原消息含 `counter` 值，攻击者通过大量 KDF 错误统计 counter 分布，
        // 可推断调用方请求的 out_len 范围（counter = ceil(out_len/32)）。
        // 虽信息泄露量小（1-2 bit），但合规场景（密评/等保）可能被审计标记，
        // 符合"错误消息应最小化信息泄露"的防御原则。
        if hash.iter().all(|&b| b == 0) {
            return Err(PksError::CryptoError(pks_common::i18n::msg(
                "KDF derivation failed: invalid output block (key material may be invalid or degenerate)",
                &[],
            )));
        }

        result.extend_from_slice(&hash);
    }

    result.truncate(out_len);
    Ok(result)
}
