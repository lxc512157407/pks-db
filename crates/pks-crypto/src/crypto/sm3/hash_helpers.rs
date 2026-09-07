//! SM3 HMAC 与辅助函数
//!
//! 从 hash.rs 拆分，独立维护 HMAC-SM3 实现。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::hash::Sm3Hash;

/// HMAC-SM3 (RFC 2104)
///
/// 使用 SM3 作为底层杂凑函数的 HMAC。
/// 块大小 = 64 字节，输出 = 32 字节。
pub fn hmac_sm3(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;

    // 步骤 1：如果 key 长度 > 块大小，先哈希；否则右补零
    let mut k0 = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = Sm3Hash::hash(key);
        k0[..32].copy_from_slice(&hashed);
    } else {
        k0[..key.len()].copy_from_slice(key);
    }

    // 步骤 2：计算 ipad 和 opad
    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= k0[i];
        opad[i] ^= k0[i];
    }

    // 步骤 3：H(K0 ⊕ ipad || data)
    let mut inner = Sm3Hash::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    // 步骤 4：H(K0 ⊕ opad || inner_hash)
    let mut outer = Sm3Hash::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    outer.finalize()
}
