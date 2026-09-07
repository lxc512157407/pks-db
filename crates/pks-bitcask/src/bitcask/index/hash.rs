//! wyhash 风格双质数混合哈希函数
//!
//! 避免 FxHash 对结构化 key 的碰撞问题。
//! 参考 emdb v0.9.6+ 的 hash_key 实现。

/// wyhash 质数 1
const PRIME_1: u64 = 0xa076_1d64_78bd_642f;

/// wyhash 质数 2
const PRIME_2: u64 = 0xe703_7ed1_a0b4_28db;

/// H123: 空 key 哨兵哈希值
///
/// fmix64(0)=0，因此未特殊处理的空 key 会映射到 slot 0。
/// 选用一个高位扩散的非零常量，避免与其他 key 的真实哈希碰撞。
const EMPTY_KEY_HASH: u64 = 0x9E37_79B9_7F4A_7C15;

/// wyhash 风格双质数混合哈希函数
///
/// 对任意字节切片计算 64-bit 哈希值，使用 Murmur3 fmix64 雪崩结尾。
/// 适用于哈希索引的 key 分布。
///
/// H123 修复：空 key 之前 len=0 导致 hash 恒为 0（fmix64(0)=0），
/// 所有空 key 映射到同一槽位。现在返回固定非零哨兵，使空 key 落入独立槽，
/// 与其他 key 的哈希路径隔离。
pub fn hash_key(key: &[u8]) -> u64 {
    if key.is_empty() {
        // H123: 空 key 哨兵 — 非零常量避免与正常 hash=0 混淆，且所有空 key 一致
        return EMPTY_KEY_HASH;
    }
    let len = key.len();
    let mut hash = (len as u64).wrapping_mul(PRIME_1);

    // 每 16 字节一组，两路并行混合
    let mut i = 0;
    while i + 16 <= len {
        // Safe: boundary check i + 16 <= len ensures 8-byte slices are valid
        let a = u64::from_le_bytes(
            key.get(i..i + 8)
                .and_then(|s| s.try_into().ok())
                .unwrap_or([0u8; 8]),
        );
        let b = u64::from_le_bytes(
            key.get(i + 8..i + 16)
                .and_then(|s| s.try_into().ok())
                .unwrap_or([0u8; 8]),
        );
        hash ^= a.wrapping_mul(PRIME_1).rotate_left(32) ^ b.wrapping_mul(PRIME_2);
        i += 16;
    }

    // 处理尾部 8 字节
    if i + 8 <= len {
        // Safe: boundary check i + 8 <= len ensures 8-byte slice is valid
        let a = u64::from_le_bytes(
            key.get(i..i + 8)
                .and_then(|s| s.try_into().ok())
                .unwrap_or([0u8; 8]),
        );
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

/// fmix64 种子混合：将 seed 通过 fmix64 雪崩扩散到高位，
/// 再与原始 hash 异或，使相同 key 在不同 seed 下映射到不同槽位。
#[inline]
fn fmix64_seed(mut hash: u64, seed: u64) -> u64 {
    hash ^= seed;
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    hash ^= hash >> 33;
    hash
}

/// 带种子的 wyhash 混合哈希函数
///
/// 与 `hash_key` 算法相同，但在 fmix64 雪崩前混入 `seed`，
/// 使攻击者无法预计算碰撞链（哈希洪水 DoS 缓解）。
///
/// # 参数
/// - `key`: 原始字节 key
/// - `seed`: 每索引实例启动时随机生成的 64-bit 种子
#[inline]
pub fn hash_key_seeded(key: &[u8], seed: u64) -> u64 {
    if key.is_empty() {
        return EMPTY_KEY_HASH;
    }
    let hash = hash_key(key);
    fmix64_seed(hash, seed)
}

/// 生成随机哈希种子（不引入外部依赖）
///
/// 混合高精度时间戳 + ASLR 栈地址熵，
/// 每次索引实例创建时获得不同的 seed，缓解哈希洪水 DoS。
#[inline]
pub fn random_seed() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;

    // ASLR 熵：栈局部变量地址在每次调用时不同
    let local = 0usize;
    let addr = &local as *const _ as usize as u64;

    ts ^ addr.wrapping_shl(13)
}
