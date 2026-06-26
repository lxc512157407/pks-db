//! Bloom Filter 哈希辅助函数
//!
//! 从 bloom.rs 提取，控制文件长度（铁律 2）。
//! 提供 Murmur3 64-bit 哈希的纯 Rust 实现。

/// Murmur3 64-bit 哈希（纯 Rust 实现，无外部依赖）
pub fn murmur3_64(key: &[u8], seed: u64) -> u64 {
    let c1: u64 = 0x87c3_7b91_1142_53d5;
    let c2: u64 = 0x4cf5_ad43_2745_937f;
    let mut h = seed;
    let mut i = 0;

    // 处理完整 16 字节块
    while i + 16 <= key.len() {
        let k1 = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        let k2 = u64::from_le_bytes(key[i + 8..i + 16].try_into().unwrap());
        h ^= (k1.wrapping_mul(c1).rotate_left(31)).wrapping_mul(c2);
        h = h.rotate_left(27).wrapping_mul(5).wrapping_add(0x52dce729);
        h ^= (k2.wrapping_mul(c2).rotate_left(33)).wrapping_mul(c1);
        h = h.rotate_left(31).wrapping_mul(5).wrapping_add(0x38495ab5);
        i += 16;
    }

    // 处理尾部
    let mut k1: u64 = 0;
    let mut k2: u64 = 0;
    let remaining = key.len() - i;
    if remaining >= 15 {
        k2 ^= (key[i + 14] as u64) << 48;
    }
    if remaining >= 14 {
        k2 ^= (key[i + 13] as u64) << 40;
    }
    if remaining >= 13 {
        k2 ^= (key[i + 12] as u64) << 32;
    }
    if remaining >= 12 {
        k2 ^= (key[i + 11] as u64) << 24;
    }
    if remaining >= 11 {
        k2 ^= (key[i + 10] as u64) << 16;
    }
    if remaining >= 10 {
        k2 ^= (key[i + 9] as u64) << 8;
    }
    if remaining >= 9 {
        k2 ^= key[i + 8] as u64;
        k2 = k2.wrapping_mul(c2).rotate_left(33).wrapping_mul(c1);
        h ^= k2;
    }
    if remaining >= 8 {
        k1 ^= (key[i + 7] as u64) << 56;
    }
    if remaining >= 7 {
        k1 ^= (key[i + 6] as u64) << 48;
    }
    if remaining >= 6 {
        k1 ^= (key[i + 5] as u64) << 40;
    }
    if remaining >= 5 {
        k1 ^= (key[i + 4] as u64) << 32;
    }
    if remaining >= 4 {
        k1 ^= (key[i + 3] as u64) << 24;
    }
    if remaining >= 3 {
        k1 ^= (key[i + 2] as u64) << 16;
    }
    if remaining >= 2 {
        k1 ^= (key[i + 1] as u64) << 8;
    }
    if remaining >= 1 {
        k1 ^= key[i] as u64;
        k1 = k1.wrapping_mul(c1).rotate_left(31).wrapping_mul(c2);
        h ^= k1;
    }

    // finalize — 使用固定非零常量避免空键产生 0
    h ^= (key.len() as u64).wrapping_add(0x9e3779b97f4a7c15);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
    h ^= h >> 33;
    h
}
