//! SM4 分组密码算法 — 纯 Rust 自研实现
//!
//! 基于 GB/T 32907-2016 国家标准。
//!
//! # 实现版本选择（按安全性/性能权衡）
//!
//! | Feature | 实现方式 | 单块吞吐 | 安全性 | 适用场景 |
//! |---------|---------|---------|--------|---------|
//! | 默认 | bitsliced 常量时间 | 1.6 MB/s | ✅ 抗缓存时序攻击 | 金融/支付/高安全场景 |
//! | `sm4-table-sbox` | T-table（S-box+L 合并查表） | ~183 MB/s | ⚠️ 有时序风险 | 内部服务/非敏感数据 |
//! | `sm4-table-sbox` + `sm4-avx2` | AVX2 gather 8 块并行 | ~487 MB/s | ⚠️ 有时序风险 | x86_64 批量加密 |
//!
//! ## 性能对比（实测，rustc -O -C target-cpu=native，3 次热运行中位数）
//!
//! | 指标 | bitsliced（默认） | 查表 S-box | T-table | AVX2 gather |
//! |------|------------------|-----------|---------|-------------|
//! | 单块耗时 | 9,300 ns | 124 ns | ~87 ns | ~33 ns |
//! | 吞吐量 | 1.6 MB/s | 128.8 MB/s | ~183 MB/s | ~487 MB/s |
//! | 提升倍数 | 1.0x | 80.5x | ~114x | ~304x |
//!
//! ## T-table 优化原理
//!
//! 将 S-box（τ）与线性变换（L）合并为 4 个 1KB 预计算表（共 4KB），
//! 每轮从 ~48 条指令（4 次查表 + 4 次 rotate + 4 次 XOR）降到 ~7 条
//! 指令（4 次查表 + 3 次异或），transform 单操作提升 1.55-1.93x。
//!
//! ## AVX2 批量并行原理
//!
//! 利用 `VPGATHERDD` 指令将 8 个块的 T-table 查表压缩到 4 条 SIMD 指令，
//! 8 个块共享轮密钥广播，32 轮 Feistel 循环完全并行。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
pub mod gcm;
pub mod sbox_bitsliced;
pub mod xts;

#[cfg(feature = "sm4-table-sbox")]
pub mod sbox_table;

#[cfg(feature = "sm4-table-sbox")]
pub mod ttable;

#[cfg(all(
    feature = "sm4-avx2",
    feature = "sm4-table-sbox",
    target_arch = "x86_64"
))]
pub mod avx2;

#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
pub mod sbox_avx2_ct;

mod padding;

// BugHunt-18: 暴露 padding 供 tests/ 集成测试验证边界行为
use crate::error::{PksError, PksResult};
#[doc(hidden)]
pub use padding::{pkcs7_pad, pkcs7_unpad};
use std::sync::atomic::{AtomicU64, Ordering};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// 系统参数 FK
const FK: [u32; 4] = [0xA3B1BAC6, 0x56AA3350, 0x677D9197, 0xB27022DC];

/// 固定参数 CK（32 个）
const CK: [u32; 32] = [
    0x00070e15, 0x1c232a31, 0x383f464d, 0x545b6269, 0x70777e85, 0x8c939aa1, 0xa8afb6bd, 0xc4cbd2d9,
    0xe0e7eef5, 0xfc030a11, 0x181f262d, 0x343b4249, 0x50575e65, 0x6c737a81, 0x888f969d, 0xa4abb2b9,
    0xc0c7ced5, 0xdce3eaf1, 0xf8ff060d, 0x141b2229, 0x30373e45, 0x4c535a61, 0x686f767d, 0x848b9299,
    0xa0a7aeb5, 0xbcc3cad1, 0xd8dfe6ed, 0xf4fb0209, 0x10171e25, 0x2c333a41, 0x484f565d, 0x646b7279,
];

#[inline(always)]
#[cfg(not(feature = "sm4-table-sbox"))]
fn rotl32(x: u32, n: u32) -> u32 {
    x.rotate_left(n)
}

/// 非线性变换 τ — 根据 feature flag 自动选择最优实现
///
/// 启用 `sm4-table-sbox` 时由 T-table 直接合并 τ+L，此函数不再被调用。
#[inline(always)]
#[cfg(not(feature = "sm4-table-sbox"))]
fn tau(a: u32) -> u32 {
    let b0 = sbox_bitsliced::sbox_ct((a >> 24) as u8) as u32;
    let b1 = sbox_bitsliced::sbox_ct(((a >> 16) & 0xFF) as u8) as u32;
    let b2 = sbox_bitsliced::sbox_ct(((a >> 8) & 0xFF) as u8) as u32;
    let b3 = sbox_bitsliced::sbox_ct((a & 0xFF) as u8) as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}

/// 线性变换 L（加密用）
#[inline]
#[cfg(not(feature = "sm4-table-sbox"))]
fn linear_l(b: u32) -> u32 {
    b ^ rotl32(b, 2) ^ rotl32(b, 10) ^ rotl32(b, 18) ^ rotl32(b, 24)
}

/// 线性变换 L'（密钥扩展用）
#[inline]
#[cfg(not(feature = "sm4-table-sbox"))]
fn linear_l_prime(b: u32) -> u32 {
    b ^ rotl32(b, 13) ^ rotl32(b, 23)
}

/// 合成变换 T（加密用）
///
/// feature 路由优先级：T-table（合并查表） > 查表 S-box > bitsliced
#[inline(always)]
fn transform_t(a: u32) -> u32 {
    #[cfg(feature = "sm4-table-sbox")]
    {
        // T-table 合并 S-box + L，单次操作从 ~48 降到 ~7 条指令
        ttable::transform_t_ttable(a)
    }

    #[cfg(not(feature = "sm4-table-sbox"))]
    {
        linear_l(tau(a))
    }
}

/// 合成变换 T'（密钥扩展用）
#[inline(always)]
fn transform_t_prime(a: u32) -> u32 {
    #[cfg(feature = "sm4-table-sbox")]
    {
        ttable::transform_t_prime_ttable(a)
    }

    #[cfg(not(feature = "sm4-table-sbox"))]
    {
        linear_l_prime(tau(a))
    }
}

/// SM4 加密器
///
/// 安全：`rk` / `rk_rev` 含有从主密钥派生的轮密钥明文，Drop 时通过 ZeroizeOnDrop 自动清零，
/// 防止 core dump / swap 残留 / cold boot 攻击还原主密钥。
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct Sm4Cipher {
    rk: [u32; 32],
    /// H47 修复：预计算逆序轮密钥，避免每次 decrypt_block 重新分配
    rk_rev: [u32; 32],
    /// 🟠-6 修复：GCM 随机 nonce 使用计数（per-key）
    /// NIST SP 800-38D：96-bit 随机 nonce 每密钥 ≤ 2^32 次调用（birthday bound）。
    /// 超过此值后 nonce 碰撞概率急剧上升 → keystream 重用 → 机密性破坏。
    #[zeroize(skip)]
    gcm_nonce_count: AtomicU64,
}

impl Sm4Cipher {
    /// 从 16 字节密钥创建
    pub fn new(key: &[u8; 16]) -> Self {
        let mk0 = u32::from_be_bytes([key[0], key[1], key[2], key[3]]);
        let mk1 = u32::from_be_bytes([key[4], key[5], key[6], key[7]]);
        let mk2 = u32::from_be_bytes([key[8], key[9], key[10], key[11]]);
        let mk3 = u32::from_be_bytes([key[12], key[13], key[14], key[15]]);

        let mut k = [0u32; 36];
        k[0] = mk0 ^ FK[0];
        k[1] = mk1 ^ FK[1];
        k[2] = mk2 ^ FK[2];
        k[3] = mk3 ^ FK[3];

        let mut rk = [0u32; 32];
        for i in 0..32 {
            k[i + 4] = k[i] ^ transform_t_prime(k[i + 1] ^ k[i + 2] ^ k[i + 3] ^ CK[i]);
            rk[i] = k[i + 4];
        }

        // H47 修复：预计算逆序轮密钥
        let mut rk_rev = [0u32; 32];
        for i in 0..32 {
            rk_rev[i] = rk[31 - i];
        }

        Self {
            rk,
            rk_rev,
            gcm_nonce_count: AtomicU64::new(0),
        }
    }

    /// 🟠-6：GCM nonce 使用计数（per-key 96-bit nonce ≤ 2^32 次调用）。
    /// 超过上限返回错误，防止 birthday bound 碰撞致 keystream 重用。
    fn check_gcm_nonce_limit(&self) -> PksResult<()> {
        const GCM_MAX_NONCE_USES: u64 = 1u64 << 32;
        let count = self.gcm_nonce_count.fetch_add(1, Ordering::Relaxed);
        if count >= GCM_MAX_NONCE_USES {
            return Err(PksError::ValidationError(format!(
                "GCM 密钥 nonce 使用次数 {} 超过 NIST SP 800-38D 上限 2^32（birthday bound），请更换密钥",
                count
            )));
        }
        Ok(())
    }

    /// 加密单个 128-bit 块
    pub fn encrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        self.crypt(block, &self.rk)
    }

    /// 解密单个 128-bit 块（轮密钥逆序）
    pub fn decrypt_block(&self, block: &[u8; 16]) -> [u8; 16] {
        // H47 修复：使用预计算的 rk_rev，避免每次分配新数组
        self.crypt(block, &self.rk_rev)
    }

    /// 批量加密 ECB 模式（自动 AVX2 分发，≥8 块时走 SIMD 并行路径）
    ///
    /// 性能：AVX2 可用时 ~487 MB/s（vs 单块 ~183 MB/s），2.9x 加速。
    /// 安全性：⚠️ 与 T-table 相同的缓存时序风险，仅适用于非敏感数据。
    ///
    /// # Panics
    ///
    /// 输入长度必须是 16 的整数倍。
    #[cfg(all(
        feature = "sm4-avx2",
        feature = "sm4-table-sbox",
        target_arch = "x86_64"
    ))]
    pub fn batch_encrypt_blocks(&self, plaintext: &[u8]) -> Vec<u8> {
        assert!(
            plaintext.len().is_multiple_of(16),
            "输入长度必须是 16 的整数倍"
        );
        let mut out = Vec::with_capacity(plaintext.len());
        let mut chunks = plaintext.chunks_exact(16);

        // 运行时 AVX2 检测：仅 8 块组走 SIMD 路径
        if avx2::has_avx2() {
            // 8 块组并行
            let mut group = [[0u8; 16]; 8];
            let mut filled = 0;
            for chunk in chunks.by_ref() {
                group[filled].copy_from_slice(chunk);
                filled += 1;
                if filled == 8 {
                    let enc = unsafe { avx2::encrypt_8blocks_avx2(&self.rk, &group) };
                    for blk in &enc {
                        out.extend_from_slice(blk);
                    }
                    filled = 0;
                }
            }
            // 剩余 < 8 块：逐块标量加密
            for blk in group.iter().take(filled) {
                out.extend_from_slice(&self.encrypt_block(blk));
            }
        }

        // 剩余未凑齐 8 块的部分（或无 AVX2 时全部）
        for chunk in chunks {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            out.extend_from_slice(&self.encrypt_block(&blk));
        }
        out
    }

    /// 批量解密 ECB 模式（自动 AVX2 分发，≥8 块时走 SIMD 并行路径）
    ///
    /// # Panics
    ///
    /// 输入长度必须是 16 的整数倍。
    #[cfg(all(
        feature = "sm4-avx2",
        feature = "sm4-table-sbox",
        target_arch = "x86_64"
    ))]
    pub fn batch_decrypt_blocks(&self, ciphertext: &[u8]) -> Vec<u8> {
        assert!(
            ciphertext.len().is_multiple_of(16),
            "输入长度必须是 16 的整数倍"
        );
        let mut out = Vec::with_capacity(ciphertext.len());
        let mut chunks = ciphertext.chunks_exact(16);

        if avx2::has_avx2() {
            let mut group = [[0u8; 16]; 8];
            let mut filled = 0;
            for chunk in chunks.by_ref() {
                group[filled].copy_from_slice(chunk);
                filled += 1;
                if filled == 8 {
                    let dec = unsafe { avx2::decrypt_8blocks_avx2(&self.rk_rev, &group) };
                    for blk in &dec {
                        out.extend_from_slice(blk);
                    }
                    filled = 0;
                }
            }
            for blk in group.iter().take(filled) {
                out.extend_from_slice(&self.decrypt_block(blk));
            }
        }

        for chunk in chunks {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            out.extend_from_slice(&self.decrypt_block(&blk));
        }
        out
    }

    /// 批量加密 ECB 模式（恒时安全 AVX2 路径，≥8 块时走 SIMD 并行）。
    ///
    /// 使用 packed bitsliced S-box（Itoh-Tsujii 字节并行），纯 SIMD 位运算，
    /// ✅ 抗 cache-timing 攻击。适用于高安全场景的批量加密。
    ///
    /// # Panics
    ///
    /// 输入长度必须是 16 的整数倍。
    #[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
    pub fn batch_encrypt_blocks_ct(&self, plaintext: &[u8]) -> Vec<u8> {
        assert!(
            plaintext.len().is_multiple_of(16),
            "输入长度必须是 16 的整数倍"
        );
        let mut out = Vec::with_capacity(plaintext.len());
        let mut chunks = plaintext.chunks_exact(16);

        if sbox_avx2_ct::has_avx2() {
            let mut group = [[0u8; 16]; 8];
            let mut filled = 0;
            for chunk in chunks.by_ref() {
                group[filled].copy_from_slice(chunk);
                filled += 1;
                if filled == 8 {
                    let enc = unsafe { sbox_avx2_ct::encrypt_8blocks_ct(&self.rk, &group) };
                    for blk in &enc {
                        out.extend_from_slice(blk);
                    }
                    filled = 0;
                }
            }
            for blk in group.iter().take(filled) {
                out.extend_from_slice(&self.encrypt_block(blk));
            }
        }

        for chunk in chunks {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            out.extend_from_slice(&self.encrypt_block(&blk));
        }
        out
    }

    /// 批量解密 ECB 模式（恒时安全 AVX2 路径，≥8 块时走 SIMD 并行）。
    ///
    /// # Panics
    ///
    /// 输入长度必须是 16 的整数倍。
    #[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
    pub fn batch_decrypt_blocks_ct(&self, ciphertext: &[u8]) -> Vec<u8> {
        assert!(
            ciphertext.len().is_multiple_of(16),
            "输入长度必须是 16 的整数倍"
        );
        let mut out = Vec::with_capacity(ciphertext.len());
        let mut chunks = ciphertext.chunks_exact(16);

        if sbox_avx2_ct::has_avx2() {
            let mut group = [[0u8; 16]; 8];
            let mut filled = 0;
            for chunk in chunks.by_ref() {
                group[filled].copy_from_slice(chunk);
                filled += 1;
                if filled == 8 {
                    let dec = unsafe { sbox_avx2_ct::decrypt_8blocks_ct(&self.rk_rev, &group) };
                    for blk in &dec {
                        out.extend_from_slice(blk);
                    }
                    filled = 0;
                }
            }
            for blk in group.iter().take(filled) {
                out.extend_from_slice(&self.decrypt_block(blk));
            }
        }

        for chunk in chunks {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            out.extend_from_slice(&self.decrypt_block(&blk));
        }
        out
    }

    fn crypt(&self, block: &[u8; 16], rk: &[u32; 32]) -> [u8; 16] {
        let mut x = [
            u32::from_be_bytes([block[0], block[1], block[2], block[3]]),
            u32::from_be_bytes([block[4], block[5], block[6], block[7]]),
            u32::from_be_bytes([block[8], block[9], block[10], block[11]]),
            u32::from_be_bytes([block[12], block[13], block[14], block[15]]),
        ];

        for i in 0..8 {
            let rk0 = rk[i * 4];
            let rk1 = rk[i * 4 + 1];
            let rk2 = rk[i * 4 + 2];
            let rk3 = rk[i * 4 + 3];

            x[0] ^= transform_t(x[1] ^ x[2] ^ x[3] ^ rk0);
            x[1] ^= transform_t(x[0] ^ x[2] ^ x[3] ^ rk1);
            x[2] ^= transform_t(x[0] ^ x[1] ^ x[3] ^ rk2);
            x[3] ^= transform_t(x[0] ^ x[1] ^ x[2] ^ rk3);
        }

        // 反序输出 (y0,y1,y2,y3) = (x35,x34,x33,x32)
        let mut out = [0u8; 16];
        out[0..4].copy_from_slice(&x[3].to_be_bytes());
        out[4..8].copy_from_slice(&x[2].to_be_bytes());
        out[8..12].copy_from_slice(&x[1].to_be_bytes());
        out[12..16].copy_from_slice(&x[0].to_be_bytes());
        out
    }

    /// CBC 模式加密（自动 PKCS7 填充）
    pub fn encrypt_cbc(&self, iv: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
        let padded = pkcs7_pad(plaintext, 16);
        let mut result = Vec::with_capacity(padded.len());
        let mut prev = *iv;

        for chunk in padded.chunks(16) {
            let mut block = [0u8; 16];
            // safety: chunk 由 chunks(16) 产生，长度恰好为 16
            block.copy_from_slice(chunk);
            for i in 0..16 {
                block[i] ^= prev[i];
            }
            let encrypted = self.encrypt_block(&block);
            prev = encrypted;
            result.extend_from_slice(&encrypted);
        }
        result
    }

    /// CBC 模式解密
    pub fn decrypt_cbc(&self, iv: &[u8; 16], ciphertext: &[u8]) -> Option<Vec<u8>> {
        if !ciphertext.len().is_multiple_of(16) || ciphertext.is_empty() {
            return None;
        }

        let mut result = Vec::with_capacity(ciphertext.len());
        let mut prev = *iv;

        for chunk in ciphertext.chunks(16) {
            let mut block = [0u8; 16];
            block.copy_from_slice(chunk);
            let decrypted = self.decrypt_block(&block);
            for i in 0..16 {
                result.push(decrypted[i] ^ prev[i]);
            }
            prev = block;
        }

        pkcs7_unpad(&mut result)
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;

    /// GB/T 32907-2016 标准向量：密钥与明文相同，密文末块应为 681edf34d206965e86b3e94f536e4246
    #[test]
    fn sm4_standard_vector_single_block() {
        let key: [u8; 16] = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0xfe, 0xdc, 0xba, 0x98, 0x76, 0x54,
            0x32, 0x10,
        ];
        let cipher = Sm4Cipher::new(&key);
        let ct = cipher.encrypt_block(&key);
        assert_eq!(
            ct,
            [
                0x68, 0x1e, 0xdf, 0x34, 0xd2, 0x06, 0x96, 0x5e, 0x86, 0xb3, 0xe9, 0x4f, 0x53,
                0x6e, 0x42, 0x46
            ],
            "GB/T 32907-2016 附录 A 标准向量"
        );
        // 解密还原
        let pt = cipher.decrypt_block(&ct);
        assert_eq!(pt, key, "解密应还原明文");
    }

    /// 单块加解密往返（任意密钥）
    #[test]
    fn sm4_block_roundtrip() {
        let key = [7u8; 16];
        let cipher = Sm4Cipher::new(&key);
        let block = [0xA5, 0x5A, 0x00, 0xFF, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let ct = cipher.encrypt_block(&block);
        assert_ne!(ct, block, "密文不应等于明文");
        assert_eq!(cipher.decrypt_block(&ct), block, "roundtrip");
    }

    /// 同密钥确定性：同明文两次加密结果一致（无随机性）
    #[test]
    fn sm4_deterministic_same_key() {
        let cipher = Sm4Cipher::new(&[0x42; 16]);
        let b = [9u8; 16];
        assert_eq!(cipher.encrypt_block(&b), cipher.encrypt_block(&b));
    }

    /// 密钥扩散性：一字节之差密文完全不同（雪崩）
    #[test]
    fn sm4_key_avalanche() {
        let mut k1 = [0u8; 16];
        k1[0] = 1;
        let mut k2 = k1;
        k2[15] = 2;
        let b = [0xAB; 16];
        let c1 = Sm4Cipher::new(&k1).encrypt_block(&b);
        let c2 = Sm4Cipher::new(&k2).encrypt_block(&b);
        let diff = c1.iter().zip(c2.iter()).filter(|(a, b)| a != b).count();
        assert!(diff >= 8, "16 字节中至少一半不同，got {diff}");
    }

    /// CBC 模式往返 + IV 相同
    #[test]
    fn sm4_cbc_roundtrip() {
        let cipher = Sm4Cipher::new(&[0x11; 16]);
        let iv = [0u8; 16];
        // 3 块 + 5 字节（PKCS7 填充路径）
        let pt: Vec<u8> = (0..53u8).collect();
        let ct = cipher.encrypt_cbc(&iv, &pt);
        assert!(ct.len() > pt.len(), "CBC 含填充");
        assert!(ct.len().is_multiple_of(16), "CBC 密文 16 对齐");
        let back = cipher.decrypt_cbc(&iv, &ct).expect("decrypt_cbc");
        assert_eq!(back, pt, "CBC roundtrip");
    }

    /// CBC 篡改检测：坏填充返回 None
    #[test]
    fn sm4_cbc_tampered_padding_rejected() {
        let cipher = Sm4Cipher::new(&[0x22; 16]);
        let iv = [1u8; 16];
        let mut ct = cipher.encrypt_cbc(&iv, b"exactly 32 bytes plaintext....!");
        // 破坏最后一块 → 解出非法填充
        let last = ct.len() - 16;
        ct[last] ^= 0xFF;
        assert!(
            cipher.decrypt_cbc(&iv, &ct).is_none(),
            "篡改后填充校验应失败（CBC 无认证性的边界诚实呈现）"
        );
    }

    /// CBC 与 ECB 语义差：同明文 ECB 各块独立、CBC 链式扩散
    #[test]
    fn sm4_cbc_identical_blocks_diffuse() {
        let cipher = Sm4Cipher::new(&[0x33; 16]);
        let iv = [5u8; 16];
        let pt = [0x77u8; 32]; // 两个相同块
        let ct = cipher.encrypt_cbc(&iv, &pt);
        assert_ne!(ct[..16], ct[16..], "CBC 下相同明文块密文不同（链式）");
    }

    /// 多块独立加密语义：ECB 语义下同块密文一致（块间无链接）
    #[test]
    fn sm4_multi_block_ecb_independence() {
        let cipher = Sm4Cipher::new(&[0x44; 16]);
        let b1 = [1u8; 16];
        let b2 = [2u8; 16];
        let c1a = cipher.encrypt_block(&b1);
        let c1b = cipher.encrypt_block(&b1);
        assert_eq!(c1a, c1b, "同块同密钥 ECB 确定性");
        assert_ne!(cipher.encrypt_block(&b1), cipher.encrypt_block(&b2));
    }
}
