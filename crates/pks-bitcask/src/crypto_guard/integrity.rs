//! 数据完整性记录与 SM9 密钥派生
//!
//! IntegrityRecord 附加在每行数据后面，包含 SM3 哈希和可选的 SM2 签名。
//!
//! 实现成熟度: [Partial]

use super::guard::{SM2_SIG_SIZE, SM3_HASH_SIZE};

/// 数据完整性记录（附加在每行数据后面）
#[derive(Debug, Clone)]
pub struct IntegrityRecord {
    /// SM3 哈希（32 字节）
    pub hash: [u8; SM3_HASH_SIZE],
    /// 可选 SM2 签名（64 字节）
    pub signature: Option<[u8; SM2_SIG_SIZE]>,
}

impl IntegrityRecord {
    /// 创建完整性记录
    pub fn new(hash: [u8; SM3_HASH_SIZE], signature: Option<[u8; SM2_SIG_SIZE]>) -> Self {
        Self { hash, signature }
    }

    /// 序列化为字节
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(SM3_HASH_SIZE + SM2_SIG_SIZE + 1);
        buf.extend_from_slice(&self.hash);
        if let Some(sig) = &self.signature {
            buf.push(1); // 有签名
            buf.extend_from_slice(sig);
        } else {
            buf.push(0); // 无签名
        }
        buf
    }

    /// 从字节反序列化
    pub fn from_bytes(data: &[u8]) -> Option<Self> {
        if data.len() < SM3_HASH_SIZE + 1 {
            return None;
        }
        let hash: [u8; SM3_HASH_SIZE] = data[..SM3_HASH_SIZE].try_into().ok()?;
        let has_sig = data[SM3_HASH_SIZE] != 0;
        let signature = if has_sig {
            if data.len() < SM3_HASH_SIZE + 1 + SM2_SIG_SIZE {
                return None;
            }
            let sig: [u8; SM2_SIG_SIZE] = data[SM3_HASH_SIZE + 1..SM3_HASH_SIZE + 1 + SM2_SIG_SIZE]
                .try_into()
                .ok()?;
            Some(sig)
        } else {
            None
        };
        Some(Self { hash, signature })
    }

    /// 总字节大小
    pub fn byte_size(&self) -> usize {
        SM3_HASH_SIZE
            + 1
            + if self.signature.is_some() {
                SM2_SIG_SIZE
            } else {
                0
            }
    }
}

/// SM9 密钥派生函数（基于 SM3，与 sm9/wrap.rs 中的 kdf 逻辑一致）
pub fn sm9_kdf(z: &[u8], klen: usize) -> Vec<u8> {
    use pks_crypto::crypto::sm3::Sm3Hash;
    let mut output = Vec::with_capacity(klen);
    let mut ct: u32 = 1;
    while output.len() < klen {
        let mut hasher = Sm3Hash::new();
        hasher.update(z);
        hasher.update(&ct.to_be_bytes());
        let hash = hasher.finalize();
        let take = (klen - output.len()).min(32);
        output.extend_from_slice(&hash[..take]);
        // BUG-1 修复：ct += 1 在 ct=u32::MAX 时溢出（debug panic / release wrapping
        // 导致重复计数器值和弱密钥）。SM9 规范限制 klen ≤ (2^32-1)*32。
        // 使用 saturating_add 防止溢出；达到 u32::MAX 时停止扩展（防止无限循环）。
        let prev_ct = ct;
        ct = ct.saturating_add(1);
        if ct == prev_ct {
            break;
        }
    }
    output
}
