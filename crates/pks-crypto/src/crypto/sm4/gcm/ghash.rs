//! GHASH 与入口（自 gcm.rs 1:1 下移）：计数器/GHASH/公开 API。

//! SM4-GCM 认证加密模式
//!
//! 基于 GB/T 36624-2018 / NIST SP 800-38D，实现 GCM 模式：
//! - CTR 模式加密数据
//! - GHASH 计算认证标签（含 AAD）
//! - 96-bit 随机 nonce
//!
//! S2.6: 强制支持 AAD（关联数据认证），禁止裸 GCM 无 AAD 模式。
//! S2.18: 从原单文件 `sm4.rs`（现 `sm4/mod.rs`）拆分至本文件，主文件 ≤ 300 行。
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
#![allow(clippy::expect_used)]
use super::super::super::constant_time::constant_time_eq;
use super::super::super::rng;
use super::Sm4Cipher;
use crate::error::{PksError, PksResult};

/// GHASH 乘法：GF(2^128) 上的乘法
///
/// 使用多项式 x^128 + x^7 + x^2 + x + 1（即 0xe1 << 120）。
pub(crate) fn ghash_mul(x: &[u8; 16], h: &[u8; 16]) -> [u8; 16] {
    let mut z = [0u8; 16];
    let mut v = *h;

    for i in 0..128 {
        let byte_idx = i / 8;
        let bit_idx = 7 - (i % 8);
        let bit = (x[byte_idx] >> bit_idx) & 1;

        let bit_mask = 0u8.wrapping_sub(bit);
        for (zj, vj) in z.iter_mut().zip(v.iter()) {
            *zj ^= vj & bit_mask;
        }

        let lsb_mask = 0u8.wrapping_sub(v[15] & 1);
        for j in (1..16).rev() {
            v[j] = (v[j] >> 1) | ((v[j - 1] & 1) << 7);
        }
        v[0] >>= 1;
        v[0] ^= 0xe1 & lsb_mask;
    }

    z
}

/// 计算 GHASH（支持 AAD）
///
/// 按照 GCM 标准处理 AAD || ciphertext || len(AAD)_bits || len(ciphertext)_bits。
///
/// # Panics
///
/// AAD/ciphertext 长度超过 2^64-1 位时触发（实际不可能）。
#[allow(clippy::expect_used)] // 实际数据长度不会超 2^64-1 位
pub(crate) fn ghash(h: &[u8; 16], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
    let mut y = [0u8; 16];
    ghash_absorb(&mut y, h, aad);
    ghash_absorb(&mut y, h, ciphertext);

    // 长度块：len(AAD)_bits || len(ciphertext)_bits
    let mut block = [0u8; 16];
    let aad_bits = (aad.len() as u64)
        .checked_mul(8)
        .expect("GCM AAD length exceeds 2^64-1 bits");
    let ct_bits = (ciphertext.len() as u64)
        .checked_mul(8)
        .expect("GCM ciphertext length exceeds 2^64-1 bits");
    block[..8].copy_from_slice(&aad_bits.to_be_bytes());
    block[8..].copy_from_slice(&ct_bits.to_be_bytes());
    for (yj, bj) in y.iter_mut().zip(block.iter()) {
        *yj ^= bj;
    }
    ghash_mul(&y, h)
}

/// GHASH 吸收阶段：对每个 16 字节分块异或并乘以 H
pub(crate) fn ghash_absorb(y: &mut [u8; 16], h: &[u8; 16], data: &[u8]) {
    let mut block = [0u8; 16];
    for chunk in data.chunks(16) {
        block.fill(0);
        block[..chunk.len()].copy_from_slice(chunk);
        for (yj, bj) in y.iter_mut().zip(block.iter()) {
            *yj ^= bj;
        }
        *y = ghash_mul(y, h);
    }
}

// ---------------------------------------------------------------------------
// SM4-GCM 自由函数 API（Plan 15 S15.1：替代 gmcrypto-core mode_gcm）
// ---------------------------------------------------------------------------

/// SM4-GCM 加密（兼容 gmcrypto-core `mode_gcm::encrypt` 签名）
///
/// 输入：16 字节密钥、12 字节 nonce、AAD、明文。
/// 返回 `(ciphertext, tag)`；输入超出 2^64-1 bits 或 nonce 长度不为 12 时返回 `None`。
pub fn sm4_gcm_encrypt(
    key: &[u8; 16],
    nonce: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Option<(Vec<u8>, [u8; 16])> {
    let nonce_bytes: &[u8; 12] = nonce.try_into().ok()?;
    if validate_gcm_lengths(aad, plaintext).is_err() {
        return None;
    }

    let cipher = Sm4Cipher::new(key);

    // GCM IV = nonce || 0x00000001（12 字节 nonce + 4 字节计数器）
    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce_bytes);
    j0[15] = 1;

    // H = E_K(0^128) — GHASH 的子密钥
    let h = cipher.encrypt_block(&[0u8; 16]);
    // E_K(J0) — 仅用于标签异或
    let e_j0 = cipher.encrypt_block(&j0);

    // encrypt_ctr 内部从 inc(J0) 开始，J0 保留给 tag
    let (ciphertext, _) = cipher.encrypt_ctr(&j0, plaintext);
    let ghash_val = ghash(&h, aad, &ciphertext);

    let mut tag = [0u8; 16];
    for j in 0..16 {
        tag[j] = e_j0[j] ^ ghash_val[j];
    }

    Some((ciphertext, tag))
}

/// SM4-GCM 解密（兼容 gmcrypto-core `mode_gcm::decrypt` 签名）
///
/// 输入：16 字节密钥、12 字节 nonce、AAD、密文、16 字节标签。
/// 认证通过返回明文；失败返回 `None`（常量时间比较）。
pub fn sm4_gcm_decrypt(
    key: &[u8; 16],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
    tag: &[u8; 16],
) -> Option<Vec<u8>> {
    let nonce_bytes: &[u8; 12] = nonce.try_into().ok()?;
    if validate_gcm_lengths(aad, ciphertext).is_err() {
        return None;
    }

    let cipher = Sm4Cipher::new(key);

    let mut j0 = [0u8; 16];
    j0[..12].copy_from_slice(nonce_bytes);
    j0[15] = 1;

    // CTR 解密与加密同构
    let (plaintext, _) = cipher.encrypt_ctr(&j0, ciphertext);

    // 重新计算 GHASH 标签
    let h = cipher.encrypt_block(&[0u8; 16]);
    let e_j0 = cipher.encrypt_block(&j0);
    let ghash_val = ghash(&h, aad, ciphertext);

    let mut computed_tag = [0u8; 16];
    for j in 0..16 {
        computed_tag[j] = e_j0[j] ^ ghash_val[j];
    }

    // 常量时间比较，抵御时序侧信道
    if constant_time_eq(tag, &computed_tag) {
        Some(plaintext)
    } else {
        None
    }
}

pub(crate) fn validate_gcm_lengths(aad: &[u8], data: &[u8]) -> PksResult<()> {
    let aad_bits = gcm_bit_len(aad.len())?;
    let data_bits = gcm_bit_len(data.len())?;
    // 🟠-6 修复：单消息长度上限（NIST SP 800-38D），防止 counter 回绕致 keystream 重用
    if data_bits > GCM_MAX_MESSAGE_BITS {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "GCM plaintext length {0} bits exceeds NIST SP 800-38D limit {1} bits",
            &[&data_bits.to_string(), &GCM_MAX_MESSAGE_BITS.to_string()],
        )));
    }
    if aad_bits > GCM_MAX_MESSAGE_BITS {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "GCM AAD length {0} bits exceeds NIST SP 800-38D limit {1} bits",
            &[&aad_bits.to_string(), &GCM_MAX_MESSAGE_BITS.to_string()],
        )));
    }
    Ok(())
}

const GCM_MAX_MESSAGE_BITS: u64 = (1u64 << 39) - 256;

pub(crate) fn gcm_bit_len(len: usize) -> PksResult<u64> {
    (len as u64)
        .checked_mul(8)
        .ok_or_else(|| PksError::ValidationError("GCM input length exceeds 2^64-1 bits".into()))
}
