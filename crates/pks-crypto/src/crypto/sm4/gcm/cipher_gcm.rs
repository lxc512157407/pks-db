//! Sm4Cipher GCM 方法（自 gcm.rs 1:1 下移）：加解密核心。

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
use super::ghash::{gcm_bit_len, ghash, ghash_mul, validate_gcm_lengths};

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
            // SAFETY: 进入 AVX2 路径前已通过 `super::avx2::has_avx2()` 运行时检测，CPU
            // 支持 AVX2（`encrypt_8blocks_avx2` 的 # Safety 要求）。`self.rk` 为 `[u32; 32]`、
            // `counters` 为 `[[u8; 16]; 8]`（由 `gen_8_counters` 生成），均满足该 unsafe fn 的不变量。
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
