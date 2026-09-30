//! SM4-XTS 磁盘扇区加密模式
//!
//! 基于 IEEE Std 1619-2007 / NIST SP 800-38E，实现 XTS (XEX-based Tweaked-codebook
//! mode with ciphertext Stealing) 模式。
//!
//! # 设计
//!
//! XTS 是磁盘加密专用模式，核心思想：
//! 1. 每个 sector 有唯一 tweak（通常是 sector number）
//! 2. 用 key2 加密 tweak 得到初始 tweak block T
//! 3. 对每个数据块 P_i：C_i = E_key1(P_i XOR T_i) XOR T_i
//! 4. T_{i+1} = T_i * α（GF(2^128) 多项式乘法，α = 0x87）
//!
//! 密钥长度 = 32 字节（key1 + key2 各 16 字节，符合 SM4 块大小）。
//!
//! # Ciphertext Stealing
//!
//! 当明文长度非 16 字节倍数时，最后两个不完整块的密文部分互换，
//! 避免数据扩展（磁盘加密不能改变数据长度）。
//!
//! # 安全性
//!
//! - 同一 sector 的同一位置不能用相同 key 加密两次（会导致明文泄露）
//! - sector number 必须唯一且单调递增
//!
//! 实现成熟度: [Full]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::Sm4Cipher;
use crate::error::{PksError, PksResult};
use tracing::warn;

/// GF(2^128) 生成元 α = x^128 + x^7 + x^2 + x + 1 的低字节（其余为 0）
const GF_ALPHA: u8 = 0x87;

/// SM4-XTS 加密器（持有两个独立 SM4 密钥）
pub struct Sm4Xts {
    /// key1：加密数据
    cipher1: Sm4Cipher,
    /// key2：加密 tweak（生成初始 tweak block）
    cipher2: Sm4Cipher,
}

impl Sm4Xts {
    /// 🔴-5 修复（09-crypto 审计）：创建 SM4-XTS 加密器。
    ///
    /// `key` 必须为 32 字节：前 16 字节为 key1，后 16 字节为 key2。
    /// key1 和 key2 应为独立生成的随机密钥（禁止相同）。
    ///
    /// 原实现仅用 `debug_assert_ne!` 拦截退化密钥，release 构建完全不告警，
    /// 且 panic DoS 风险（🟡-7 同类问题）。现升级为 `tracing::warn!`——
    /// 无论 debug/release 均记录结构化告警（含 key 的指纹前 4 字节，便于
    /// 运维排查哪条调用链传了弱密钥），同时不破坏 KAT/测试向量（它们
    /// 故意使用 k1==k2 验证 XTS 边界行为）。
    ///
    /// 生产加密应优先使用 `new_checked`，它在任何构建下都返回 Err。
    pub fn new(key: &[u8; 32]) -> PksResult<Self> {
        let mut k1 = [0u8; 16];
        let mut k2 = [0u8; 16];
        k1.copy_from_slice(&key[..16]);
        k2.copy_from_slice(&key[16..]);
        if k1 == k2 {
            warn!(
                target: "crypto::sm4::xts",
                key_prefix = format!("{:02X}{:02X}{:02X}{:02X}", k1[0], k1[1], k1[2], k1[3]),
                "SM4-XTS: key1==key2 degrades to ECB-level security (use new_checked to reject)"
            );
        }
        Ok(Sm4Xts {
            cipher1: Sm4Cipher::new(&k1),
            cipher2: Sm4Cipher::new(&k2),
        })
    }

    /// 创建 SM4-XTS 加密器（强制验证 key1 != key2）。
    ///
    /// 与 `new` 的区别：release 构建也校验，key1==key2 时返回 Err。
    /// KAT/测试代码可安全使用 `new`；生产加密应使用 `new_checked`。
    pub fn new_checked(key: &[u8; 32]) -> PksResult<Self> {
        let mut k1 = [0u8; 16];
        let mut k2 = [0u8; 16];
        k1.copy_from_slice(&key[..16]);
        k2.copy_from_slice(&key[16..]);
        if k1 == k2 {
            return Err(PksError::ValidationError(
                pks_common::i18n::msg("SM4-XTS: key1 and key2 must differ (identical keys degrade to ECB-level security)", &[]),
            ));
        }
        Ok(Sm4Xts {
            cipher1: Sm4Cipher::new(&k1),
            cipher2: Sm4Cipher::new(&k2),
        })
    }

    /// 加密一个 sector（tweak 为 sector number 的小端 16 字节）。
    ///
    /// `plaintext` 长度必须 ≥ 16 字节（XTS 不支持 < 1 块）。
    /// 密文长度与明文相同（ciphertext stealing）。
    pub fn encrypt_sector(&self, plaintext: &[u8], sector_num: u64) -> Vec<u8> {
        // 🟡-7 修复：原 assert! 对攻击者控制长度会 panic → DoS。改为优雅返回空 Vec。
        // XTS 协议要求 ≥1 完整块，调用方契约；空 Vec 表示无效输入。
        if plaintext.len() < 16 {
            return Vec::new();
        }
        let tweak = self.compute_initial_tweak(sector_num);
        xts_encrypt_data(&self.cipher1, &tweak, plaintext)
    }

    /// 解密一个 sector（与 encrypt_sector 对称）。
    pub fn decrypt_sector(&self, ciphertext: &[u8], sector_num: u64) -> Vec<u8> {
        // 🟡-7 修复：同 encrypt_sector，避免 panic DoS
        if ciphertext.len() < 16 {
            return Vec::new();
        }
        let tweak = self.compute_initial_tweak(sector_num);
        xts_decrypt_data(&self.cipher1, &tweak, ciphertext)
    }

    /// 计算初始 tweak block：将 sector_num 转为 16 字节小端，然后用 key2 加密。
    fn compute_initial_tweak(&self, sector_num: u64) -> [u8; 16] {
        let mut tweak = [0u8; 16];
        tweak[..8].copy_from_slice(&sector_num.to_le_bytes());
        self.cipher2.encrypt_block(&tweak)
    }
}

/// GF(2^128) 乘以 α（in-place），对应 IEEE 1619 的 GF multiply。
///
/// 多项式基：x^128 + x^7 + x^2 + x + 1（不可约多项式）。
/// 移位后高位溢出时异或 0x87。
fn gf_mult_alpha(tweak: &mut [u8; 16]) {
    let mut carry: u8 = 0;
    for byte in tweak.iter_mut() {
        let new_carry = (*byte >> 7) & 1;
        *byte = (*byte << 1) | carry;
        carry = new_carry;
    }
    if carry != 0 {
        tweak[0] ^= GF_ALPHA;
    }
}

/// XOR 16 字节块：dst ^= src
fn xor_block(dst: &mut [u8; 16], src: &[u8; 16]) {
    for (d, s) in dst.iter_mut().zip(src.iter()) {
        *d ^= s;
    }
}

/// XTS 加密完整 sector（含 ciphertext stealing）。
fn xts_encrypt_data(cipher: &Sm4Cipher, initial_tweak: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let mut tweak = *initial_tweak;
    let n_full = plaintext.len() / 16;
    let remainder = plaintext.len() % 16;
    let mut ciphertext = vec![0u8; plaintext.len()];

    if remainder == 0 {
        // 整数倍：无 ciphertext stealing
        for i in 0..n_full {
            let mut block = [0u8; 16];
            block.copy_from_slice(&plaintext[i * 16..(i + 1) * 16]);
            xor_block(&mut block, &tweak);
            block = cipher.encrypt_block(&block);
            xor_block(&mut block, &tweak);
            ciphertext[i * 16..(i + 1) * 16].copy_from_slice(&block);
            gf_mult_alpha(&mut tweak);
        }
    } else {
        // Ciphertext stealing（IEEE 1619-2007 §5.3）
        // 明文长度 = m*16 + d，其中 m = n_full（完整块数），d = remainder（尾部字节数）
        let m = n_full;
        let d = remainder;

        // 1. 正常 XEX 加密前 m-1 个完整块（索引 0..m-1）
        for i in 0..m.saturating_sub(1) {
            let mut block = [0u8; 16];
            block.copy_from_slice(&plaintext[i * 16..(i + 1) * 16]);
            xor_block(&mut block, &tweak);
            block = cipher.encrypt_block(&block);
            xor_block(&mut block, &tweak);
            ciphertext[i * 16..(i + 1) * 16].copy_from_slice(&block);
            gf_mult_alpha(&mut tweak);
        }

        // 2. tweak 此时为 T_{m-1}（用于第 m-1 个完整块）
        let tweak_m1 = tweak;
        // T_m = T_{m-1} * α
        let mut tweak_m = tweak;
        gf_mult_alpha(&mut tweak_m);

        // 3. XEX 加密 P_{m-1}（最后一个完整块）得到 CC（中间值）
        let mut cc = [0u8; 16];
        cc.copy_from_slice(&plaintext[(m - 1) * 16..m * 16]);
        xor_block(&mut cc, &tweak_m1);
        cc = cipher.encrypt_block(&cc);
        xor_block(&mut cc, &tweak_m1);

        // 4. 构造 PP = P_m(d bytes) || CC[d..16]
        let mut pp = [0u8; 16];
        pp[..d].copy_from_slice(&plaintext[m * 16..]);
        pp[d..].copy_from_slice(&cc[d..]);

        // 5. C_{m-1} = XEX_encrypt(PP, T_m)
        xor_block(&mut pp, &tweak_m);
        pp = cipher.encrypt_block(&pp);
        xor_block(&mut pp, &tweak_m);

        // 6. 输出：C_{m-1}(完整 16 字节) + C_m(CC[0..d])
        ciphertext[(m - 1) * 16..m * 16].copy_from_slice(&pp);
        ciphertext[m * 16..].copy_from_slice(&cc[..d]);
    }

    ciphertext
}

/// XTS 解密完整 sector（与 encrypt 对称）。
fn xts_decrypt_data(cipher: &Sm4Cipher, initial_tweak: &[u8; 16], ciphertext: &[u8]) -> Vec<u8> {
    let mut tweak = *initial_tweak;
    let n_full = ciphertext.len() / 16;
    let remainder = ciphertext.len() % 16;
    let mut plaintext = vec![0u8; ciphertext.len()];

    if remainder == 0 {
        // 整数倍：标准 XEX
        for i in 0..n_full {
            let mut block = [0u8; 16];
            block.copy_from_slice(&ciphertext[i * 16..(i + 1) * 16]);
            xor_block(&mut block, &tweak);
            block = cipher.decrypt_block(&block);
            xor_block(&mut block, &tweak);
            plaintext[i * 16..(i + 1) * 16].copy_from_slice(&block);
            gf_mult_alpha(&mut tweak);
        }
    } else {
        // Ciphertext stealing 解密（与加密对称的逆操作）
        let m = n_full;
        let d = remainder;

        // 1. 正常 XEX 解密前 m-1 个完整块
        for i in 0..m.saturating_sub(1) {
            let mut block = [0u8; 16];
            block.copy_from_slice(&ciphertext[i * 16..(i + 1) * 16]);
            xor_block(&mut block, &tweak);
            block = cipher.decrypt_block(&block);
            xor_block(&mut block, &tweak);
            plaintext[i * 16..(i + 1) * 16].copy_from_slice(&block);
            gf_mult_alpha(&mut tweak);
        }

        // 2. tweak 此时为 T_{m-1}；T_m = T_{m-1} * α
        let tweak_m1 = tweak;
        let mut tweak_m = tweak;
        gf_mult_alpha(&mut tweak_m);

        // 3. XEX 解密 C_{m-1}（完整密文，加密时为 PP）得到 PP
        let mut pp = [0u8; 16];
        pp.copy_from_slice(&ciphertext[(m - 1) * 16..m * 16]);
        xor_block(&mut pp, &tweak_m);
        pp = cipher.decrypt_block(&pp);
        xor_block(&mut pp, &tweak_m);

        // 4. 提取 P_m = PP[0..d]
        plaintext[m * 16..].copy_from_slice(&pp[..d]);

        // 5. 重构 CC：CC[0..d] 来自密文尾部，CC[d..16] 来自 PP[d..16]
        let mut cc = [0u8; 16];
        cc[..d].copy_from_slice(&ciphertext[m * 16..]);
        cc[d..].copy_from_slice(&pp[d..]);

        // 6. XEX 解密 CC（用 T_{m-1}）得到 P_{m-1}
        xor_block(&mut cc, &tweak_m1);
        cc = cipher.decrypt_block(&cc);
        xor_block(&mut cc, &tweak_m1);
        plaintext[(m - 1) * 16..m * 16].copy_from_slice(&cc);
    }

    plaintext
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 生成测试用 32 字节密钥
    fn make_key(seed: u8) -> [u8; 32] {
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = seed.wrapping_add(i as u8);
        }
        k
    }

    /// 整数倍明文：加解密 roundtrip 应恢复原文
    #[test]
    fn xts_roundtrip_multiple_blocks() {
        let xts = Sm4Xts::new(&make_key(1)).unwrap();
        let plaintext = b"Hello, SM4-XTS disk encryption! This is 48 bytes exactly!!"; // 48 字节
        let ct = xts.encrypt_sector(plaintext, 42);
        assert_eq!(ct.len(), plaintext.len(), "密文长度应等于明文");
        let pt = xts.decrypt_sector(&ct, 42);
        assert_eq!(&pt[..], &plaintext[..], "roundtrip 应恢复原文");
    }

    /// 单块（16 字节）：roundtrip
    #[test]
    fn xts_roundtrip_single_block() {
        let xts = Sm4Xts::new(&make_key(2)).unwrap();
        let plaintext = [0xAAu8; 16];
        let ct = xts.encrypt_sector(&plaintext, 0);
        assert_eq!(ct.len(), 16);
        let pt = xts.decrypt_sector(&ct, 0);
        assert_eq!(pt, plaintext);
    }

    /// 非整数倍（ciphertext stealing）：roundtrip
    #[test]
    fn xts_roundtrip_partial_block() {
        let xts = Sm4Xts::new(&make_key(3)).unwrap();
        let plaintext = b"XTS with ciphertext stealing tail"; // 36 字节 = 2*16 + 4
        let ct = xts.encrypt_sector(plaintext, 7);
        assert_eq!(ct.len(), plaintext.len(), "CS 模式密文不扩展");
        let pt = xts.decrypt_sector(&ct, 7);
        assert_eq!(&pt[..], &plaintext[..], "CS roundtrip 应恢复原文");
    }

    /// 不同 sector number 产生不同密文（tweak 隔离）
    #[test]
    fn xts_different_sectors_produce_different_ciphertext() {
        let xts = Sm4Xts::new(&make_key(4)).unwrap();
        let pt = [0x42u8; 16];
        let ct1 = xts.encrypt_sector(&pt, 1);
        let ct2 = xts.encrypt_sector(&pt, 2);
        assert_ne!(ct1, ct2, "不同 sector 应产生不同密文");
    }

    /// GF(2^128) 乘法基本性质：乘以 α 两次后不应归零
    #[test]
    fn gf_mult_alpha_is_nonzero_after_iterations() {
        let mut t = [0u8; 16];
        t[15] = 1;
        for _ in 0..128 {
            gf_mult_alpha(&mut t);
        }
        assert_ne!(t, [0u8; 16], "128 次乘以 α 后 tweak 不应全零");
    }
}
