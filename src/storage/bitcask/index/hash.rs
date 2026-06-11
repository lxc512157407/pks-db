//! wyhash 风格双质数混合哈希函数
//!
//! 避免 FxHash 对结构化 key 的碰撞问题。
//! 参考 emdb v0.9.6+ 的 hash_key 实现。

/// wyhash 质数 1
const PRIME_1: u64 = 0xa076_1d64_78bd_642f;

/// wyhash 质数 2
const PRIME_2: u64 = 0xe703_7ed1_a0b4_28db;

/// wyhash 风格双质数混合哈希函数
///
/// 对任意字节切片计算 64-bit 哈希值，使用 Murmur3 fmix64 雪崩结尾。
/// 适用于哈希索引的 key 分布。
pub fn hash_key(key: &[u8]) -> u64 {
    let len = key.len();
    let mut hash = (len as u64).wrapping_mul(PRIME_1);

    // 每 16 字节一组，两路并行混合
    let mut i = 0;
    while i + 16 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        let b = u64::from_le_bytes(key[i + 8..i + 16].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1).rotate_left(32) ^ b.wrapping_mul(PRIME_2);
        i += 16;
    }

    // 处理尾部 8 字节
    if i + 8 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1);
        i += 8;
    }

    // 处理剩余 < 8 字节
    if i < len {
        let mut buf = [0u8; 8];
        buf[..len - i].copy_from_slice(&key[i..]);
        hash ^= u64::from_le_bytes(buf).wrapping_mul(PRIME_2);
    }

    // Murmur3 fmix64 雪崩
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    hash ^= hash >> 33;
    hash
}
