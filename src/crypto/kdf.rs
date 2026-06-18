//! 国标密钥派生函数（KDF）
//!
//! 基于 SM3 哈希的计数器模式 KDF，符合 GM/T 0009 标准。
//! 用于 SM2 加密和 SM9 密钥封装/解封过程中从共享秘密派生对称密钥。

use super::sm3::Sm3Hash;

/// 从输入密钥材料派生指定长度的密钥字节
///
/// # 参数
/// * `key_material` — 输入密钥材料（通常是椭圆曲线点坐标的拼接）
/// * `out_len` — 期望的输出密钥长度（字节）
///
/// # 返回
/// 派生出的密钥字节向量，长度为 `out_len`
pub fn kdf(key_material: &[u8], out_len: usize) -> Vec<u8> {
    let mut result = Vec::with_capacity(out_len);
    let mut counter: u32 = 1;
    let rounds = out_len.div_ceil(32); // 每轮 SM3 输出 32 字节

    #[allow(clippy::explicit_counter_loop)]
    for _ in 0..rounds {
        let mut input = Vec::with_capacity(key_material.len() + 4);
        input.extend_from_slice(key_material);
        input.extend_from_slice(&counter.to_be_bytes());
        let hash = Sm3Hash::hash(&input);
        result.extend_from_slice(&hash);
        counter += 1;
    }

    result.truncate(out_len);
    result
}
