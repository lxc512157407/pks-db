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
use super::super::constant_time::constant_time_eq;
use super::super::rng;
use super::Sm4Cipher;
use crate::error::{PksError, PksResult};

fn gcm_bit_len(len: usize) -> PksResult<u64> {
    (len as u64)
        .checked_mul(8)
        .ok_or_else(|| PksError::ValidationError("GCM input length exceeds 2^64-1 bits".into()))
}

/// NIST SP 800-38D 单消息上限：(2^39 - 256) bits = ~64 GB
/// 超过此长度 counter 回绕会导致 keystream 重用。
const GCM_MAX_MESSAGE_BITS: u64 = (1u64 << 39) - 256;

fn validate_gcm_lengths(aad: &[u8], data: &[u8]) -> PksResult<()> {
    let aad_bits = gcm_bit_len(aad.len())?;
    let data_bits = gcm_bit_len(data.len())?;
    // 🟠-6 修复：单消息长度上限（NIST SP 800-38D），防止 counter 回绕致 keystream 重用
    if data_bits > GCM_MAX_MESSAGE_BITS {
        return Err(PksError::ValidationError(format!(
            "GCM 明文长度 {} bits 超过 NIST SP 800-38D 上限 {} bits",
            data_bits, GCM_MAX_MESSAGE_BITS
        )));
    }
    if aad_bits > GCM_MAX_MESSAGE_BITS {
        return Err(PksError::ValidationError(format!(
            "GCM AAD 长度 {} bits 超过 NIST SP 800-38D 上限 {} bits",
            aad_bits, GCM_MAX_MESSAGE_BITS
        )));
    }
    Ok(())
}

impl Sm4Cipher {
    /// CTR 模式加密（GCM 内部使用）
    ///
    /// 遵循 NIST SP 800-38D §6.2：从 inc(J0) 开始加密，J0 保留给 tag 异或。
    /// 返回 (密文, 最终计数器加密块)，后者保留用于兼容性（外层 GCM 标签
    /// 计算的 E_K(J0) 由 encrypt_with_random_nonce 单独算出，避免密钥流重用）。
    ///
    /// # AVX2 批量优化
    ///
    /// 启用 `sm4-avx2` feature 且 CPU 支持 AVX2 时，≥8 块（128 字节）的数据
    /// 自动走 8 块并行路径（`encrypt_8blocks_avx2`），计数器批量预生成后
    /// 一次性加密，GCM 加密吞吐量从标量 ~183 MB/s 提升到 ~487 MB/s。
    pub fn encrypt_ctr(&self, icb: &[u8; 16], data: &[u8]) -> (Vec<u8>, [u8; 16]) {
        let mut counter = *icb;
        // GCM 规范：第一块 keystream 必须从 inc(J0) 开始，J0 留给 tag
        incr_counter(&mut counter);

        // AVX2 批量路径：≥8 完整块时 8 块并行加密计数器
        #[cfg(all(
            feature = "sm4-avx2",
            feature = "sm4-table-sbox",
            target_arch = "x86_64"
        ))]
        if let Some(out) = self.encrypt_ctr_avx2(&counter, data) {
            return out;
        }

        // 标量路径（无 AVX2 或 < 128 字节）
        self.encrypt_ctr_scalar(&counter, data)
    }

    /// 标量 CTR 加密：逐块加密计数器，XOR 明文。
    fn encrypt_ctr_scalar(&self, counter: &[u8; 16], data: &[u8]) -> (Vec<u8>, [u8; 16]) {
        let mut counter = *counter;
        let mut result = Vec::with_capacity(data.len());
        for chunk in data.chunks(16) {
            let keystream = self.encrypt_block(&counter);
            for (i, b) in chunk.iter().enumerate() {
                result.push(b ^ keystream[i]);
            }
            incr_counter(&mut counter);
        }
        let tag_counter = self.encrypt_block(&counter);
        (result, tag_counter)
    }

    /// AVX2 批量 CTR 加密：8 块计数器并行加密。
    ///
    /// 返回 `None` 当 AVX2 不可用或数据 < 128 字节（8 块）。
    #[cfg(all(
        feature = "sm4-avx2",
        feature = "sm4-table-sbox",
        target_arch = "x86_64"
    ))]
    fn encrypt_ctr_avx2(&self, counter: &[u8; 16], data: &[u8]) -> Option<(Vec<u8>, [u8; 16])> {
        if !super::avx2::has_avx2() || data.len() < 128 {
            return None;
        }
        let mut counter = *counter;
        let mut result = Vec::with_capacity(data.len());
        let mut offset = 0usize;

        // 每 8 块一组：预生成 8 个连续计数器，批量加密得到 8 路 keystream
        while offset + 128 <= data.len() {
            let counters = Self::gen_8_counters(&counter);
            // 8 块计数器并行加密（ECB，同一轮密钥）
            let keystreams = unsafe { super::avx2::encrypt_8blocks_avx2(&self.rk, &counters) };
            // keystream XOR 明文（8 块 = 128 字节）
            for (idx, ks) in keystreams.iter().enumerate() {
                let base = offset + idx * 16;
                result.extend(ks.iter().zip(&data[base..base + 16]).map(|(k, d)| k ^ d));
            }
            offset += 128;
            counter = counters[7];
            incr_counter(&mut counter);
        }

        // 剩余完整块 + 最后部分块：逐块标量加密
        if offset < data.len() {
            for chunk in data[offset..].chunks(16) {
                let keystream = self.encrypt_block(&counter);
                for (i, b) in chunk.iter().enumerate() {
                    result.push(b ^ keystream[i]);
                }
                incr_counter(&mut counter);
            }
        }
        let tag_counter = self.encrypt_block(&counter);
        Some((result, tag_counter))
    }

    /// 从起始计数器生成 8 个连续计数器（每块递增 1）。
    #[cfg(all(
        feature = "sm4-avx2",
        feature = "sm4-table-sbox",
        target_arch = "x86_64"
    ))]
    fn gen_8_counters(start: &[u8; 16]) -> [[u8; 16]; 8] {
        let mut counters = [[0u8; 16]; 8];
        let mut c = *start;
        for blk in &mut counters {
            *blk = c;
            incr_counter(&mut c);
        }
        counters
    }

    /// 生成随机 nonce 并 GCM 加密
    ///
    /// 输出格式：nonce(12) + tag(16) + ciphertext。
    ///
    /// S2.6: 增加 `aad` 参数支持关联数据认证，禁止裸 GCM 无 AAD 模式。
    /// 若无需 AAD，可传入空切片 `&[]`。
    pub fn encrypt_with_random_nonce(&self, plaintext: &[u8], aad: &[u8]) -> PksResult<Vec<u8>> {
        // 🟠-6：检查 per-key nonce 使用上限（NIST SP 800-38D birthday bound）
        super::Sm4Cipher::check_gcm_nonce_limit(self)?;
        validate_gcm_lengths(aad, plaintext)?;

        let mut nonce = [0u8; 12];
        rng::fill_random(&mut nonce)?;

        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(&nonce);
        // GCM IV = nonce || 0x00000001
        iv[15] = 1;

        // encrypt_ctr 从 inc(J0) 开始，因此此处 E_K(J0) 仅用于 tag 异或，
        // 与密文 keystream（首块为 E_K(inc(J0))）不再重合，避免密钥流重用。
        let (ciphertext, _) = self.encrypt_ctr(&iv, plaintext);

        // H = E_K(0^128) — GHASH 的密钥
        let h = self.encrypt_block(&[0u8; 16]);
        // E_K(J0) — 仅用于最终标签异或（与 keystream 不重合）
        let e_j0 = self.encrypt_block(&iv);
        let ghash_val = ghash(&h, aad, &ciphertext);

        let mut tag = [0u8; 16];
        for j in 0..16 {
            tag[j] = e_j0[j] ^ ghash_val[j];
        }

        let mut result = Vec::with_capacity(12 + 16 + ciphertext.len());
        result.extend_from_slice(&nonce);
        result.extend_from_slice(&tag);
        result.extend_from_slice(&ciphertext);
        Ok(result)
    }

    /// 使用随机 nonce 的 GCM 解密
    ///
    /// 输入格式：nonce(12) + tag(16) + ciphertext。
    /// 验证 GHASH 标签并返回明文；验证失败返回 `None`。
    ///
    /// S2.6: `aad` 必须与加密时传入的 AAD 一致。
    pub fn decrypt_with_random_nonce(&self, ciphertext: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
        if ciphertext.len() < 12 + 16 {
            return None;
        }

        let nonce = &ciphertext[..12];
        let tag = &ciphertext[12..28];
        let encrypted = &ciphertext[28..];
        if validate_gcm_lengths(aad, encrypted).is_err() {
            return None;
        }

        let mut iv = [0u8; 16];
        iv[..12].copy_from_slice(nonce);
        iv[15] = 1;

        // CTR 解密与加密同构
        let (plaintext, _) = self.encrypt_ctr(&iv, encrypted);

        // 重新计算 GHASH 标签
        let h = self.encrypt_block(&[0u8; 16]);
        let e_j0 = self.encrypt_block(&iv);
        let ghash_val = ghash(&h, aad, encrypted);

        let mut computed_tag = [0u8; 16];
        for j in 0..16 {
            computed_tag[j] = e_j0[j] ^ ghash_val[j];
        }

        // 常量时间比较验证标签，避免时序侧信道
        if constant_time_eq(tag, &computed_tag) {
            Some(plaintext)
        } else {
            None
        }
    }
}

/// GCM 计数器加 1（仅递增低 32 位，遵循 NIST SP 800-38D §6.2 inc_s）
///
/// 规范定义：inc_s(X) = MSB_{n-32}(X) || [int(LSB_32(X)) + 1 mod 2^32]。
/// 高 96 位（含 nonce）保持不变，避免长消息下进位污染 nonce 字段。
fn incr_counter(counter: &mut [u8; 16]) {
    for i in (12..16).rev() {
        counter[i] = counter[i].wrapping_add(1);
        if counter[i] != 0 {
            break;
        }
    }
}

/// GHASH 乘法：GF(2^128) 上的乘法
///
/// 使用多项式 x^128 + x^7 + x^2 + x + 1（即 0xe1 << 120）。
fn ghash_mul(x: &[u8; 16], h: &[u8; 16]) -> [u8; 16] {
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
fn ghash(h: &[u8; 16], aad: &[u8], ciphertext: &[u8]) -> [u8; 16] {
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
fn ghash_absorb(y: &mut [u8; 16], h: &[u8; 16], data: &[u8]) {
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

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 19：sm4/gcm.rs 补真空——proptest 已测属性面（往返/篡改/确定性），
    //! 本批补：长度校验边界/随机 nonce 封装往返/nonce 演化/空明文认证。

    use super::*;

    const KEY: [u8; 16] = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08,
                           0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x10];
    const NONCE: [u8; 12] = [0u8; 12];

    #[test]
    fn encrypt_rejects_bad_nonce_length() {
        // 非 12 字节 nonce → None（try_into 失败）
        let bad: [u8; 11] = [0; 11];
        assert!(sm4_gcm_encrypt(&KEY, &bad, b"", b"pt").is_none());
        // 空切片也非 12
        assert!(sm4_gcm_encrypt(&KEY, &[], b"", b"pt").is_none());
    }

    #[test]
    fn empty_plaintext_still_authenticated() {
        // 空明文 + AAD：tag 仍有效（GHASH 只覆盖 AAD）
        let (ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"aad-only", b"").unwrap();
        assert!(ct.is_empty());
        let pt = sm4_gcm_decrypt(&KEY, &NONCE, b"aad-only", &ct, &tag).unwrap();
        assert!(pt.is_empty());
        // 换 AAD → 认证失败
        assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"other-aad", &ct, &tag).is_none());
    }

    #[test]
    fn roundtrip_multiblock_lengths() {
        // 1/15/16/17/32/33/100 字节跨块边界
        for len in [1usize, 15, 16, 17, 32, 33, 100] {
            let pt: Vec<u8> = (0..len as u8).map(|i| i.wrapping_mul(7).wrapping_add(3)).collect();
            let (ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"hdr", &pt).unwrap();
            assert_eq!(ct.len(), pt.len(), "GCM 密文与明文等长（CTR 流密码）len={len}");
            let back = sm4_gcm_decrypt(&KEY, &NONCE, b"hdr", &ct, &tag).unwrap();
            assert_eq!(back, pt, "len={len} 往返");
        }
    }

    #[test]
    fn ciphertext_bit_flip_rejected() {
        let pt = b"plan41 integrity check";
        let (mut ct, tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
        ct[0] ^= 0x01;
        assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct, &tag).is_none(), "密文 1bit 翻转拒绝");
    }

    #[test]
    fn tag_bit_flip_rejected() {
        let pt = b"plan41 integrity check";
        let (ct, mut tag) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
        tag[15] ^= 0x80;
        assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct, &tag).is_none(), "tag 翻转拒绝");
    }

    #[test]
    fn nonce_change_alters_ciphertext() {
        let pt = b"same plaintext";
        let (ct1, _) = sm4_gcm_encrypt(&KEY, &NONCE, b"", pt).unwrap();
        let nonce2: [u8; 12] = [1; 12];
        let (ct2, _) = sm4_gcm_encrypt(&KEY, &nonce2, b"", pt).unwrap();
        assert_ne!(ct1, ct2, "nonce 变化 → 密文变化（语义安全）");
        // 用错误 nonce 解密 → 认证失败
        let (_, tag2) = sm4_gcm_encrypt(&KEY, &nonce2, b"", pt).unwrap();
        assert!(sm4_gcm_decrypt(&KEY, &NONCE, b"", &ct2, &tag2).is_none());
    }

    #[test]
    fn random_nonce_wrapper_roundtrip() {
        // 封装格式（nonce 打包进密文）往返
        let cipher = super::Sm4Cipher::new(&KEY);
        let pt = b"wrapped format roundtrip";
        let sealed = cipher.encrypt_with_random_nonce(pt, b"ctx").unwrap();
        let opened = cipher.decrypt_with_random_nonce(&sealed, b"ctx").unwrap();
        assert_eq!(opened, pt);
        // 两次加密 nonce 随机 → 密文不同
        let sealed2 = cipher.encrypt_with_random_nonce(pt, b"ctx").unwrap();
        assert_ne!(sealed, sealed2, "随机 nonce 不重用");
    }
}
