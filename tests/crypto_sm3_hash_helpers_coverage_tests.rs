//! crypto/sm3/hash_helpers.rs 覆盖率驱动测试
//!
//! 对标源文件：src/crypto/sm3/hash_helpers.rs。
//! 唯一 public 函数 `hmac_sm3` 有两个分支：
//! - key.len() > 64：先 SM3(key) 再填入 k0
//! - key.len() ≤ 64：直接填入 k0 右补零
//!
//! 本文件聚焦：
//! - 两个分支的精确边界（key=0/1/32/64/65/128 字节）
//! - RFC 2104 HMAC 性质（确定性、密钥敏感性、消息敏感性）
//! - HMAC-SM3 与手动 ipad/opad 构造的一致性
//! - proptest 不变量

use pks_db::crypto::sm3::{Sm3Hash, hmac_sm3};
use proptest::prelude::*;

// ====================================================================
// 分支 1：key.len() ≤ 64（直接 copy + 右补零）
// ====================================================================

/// 空密钥 → k0 全零，ipad/opad 为常量 XOR。
#[test]
fn hmac_empty_key_branch_short() {
    let mac = hmac_sm3(b"", b"test-data");
    assert_eq!(mac.len(), 32);
    assert_ne!(mac, [0u8; 32]);
}

/// 1 字节密钥 → k0[0] = key[0], k0[1..] = 0。
#[test]
fn hmac_one_byte_key_branch_short() {
    let mac = hmac_sm3(&[0x42], b"data");
    assert_eq!(mac.len(), 32);
}

/// 32 字节密钥 → 恰好哈希输出长度，但仍 ≤ 64 走 short 分支。
#[test]
fn hmac_32_byte_key_branch_short() {
    let key = vec![0xAAu8; 32];
    let mac = hmac_sm3(&key, b"message");
    assert_eq!(mac.len(), 32);
}

/// 64 字节密钥 → key.len() == BLOCK_SIZE，走 short 分支（边界）。
#[test]
fn hmac_64_byte_key_boundary_short() {
    let key = vec![0xBBu8; 64];
    let mac1 = hmac_sm3(&key, b"data");
    let mac2 = hmac_sm3(&key, b"data");
    assert_eq!(mac1, mac2, "相同密钥+消息应确定性");
}

// ====================================================================
// 分支 2：key.len() > 64（先 hash 再填入）
// ====================================================================

/// 65 字节密钥 → key.len() > 64，走 hash 分支。
#[test]
fn hmac_65_byte_key_branch_long() {
    let key = vec![0xCCu8; 65];
    let mac = hmac_sm3(&key, b"data");
    assert_eq!(mac.len(), 32);
    assert_ne!(mac, [0u8; 32]);
}

/// 128 字节密钥 → 明确走 hash 分支。
#[test]
fn hmac_128_byte_key_branch_long() {
    let key = vec![0xDDu8; 128];
    let mac = hmac_sm3(&key, b"message");
    assert_eq!(mac.len(), 32);
}

/// key.len() > 64 时，hmac_sm3(key) 应等价于 hmac_sm3(SM3(key))。
/// 因为 k0[..32] = SM3(key)，而 SM3(key).len() = 32 ≤ 64，
/// 所以 hmac_sm3(&SM3(key), data) 走 short 分支但 k0 相同。
#[test]
fn hmac_long_key_equals_hashed_key() {
    let long_key = vec![0xEEu8; 100];
    let hashed_key = Sm3Hash::hash(&long_key);

    let mac_direct = hmac_sm3(&long_key, b"test");
    let mac_hashed = hmac_sm3(&hashed_key, b"test");

    assert_eq!(
        mac_direct, mac_hashed,
        "key>64 时 hmac 应等价于 hmac(hash(key))"
    );
}

// ====================================================================
// RFC 2104 HMAC 性质
// ====================================================================

/// 确定性：相同 key + data → 相同 HMAC。
#[test]
fn hmac_is_deterministic() {
    let key = b"secret-key-123";
    let data = b"message-to-authenticate";

    let mac1 = hmac_sm3(key, data);
    let mac2 = hmac_sm3(key, data);

    assert_eq!(mac1, mac2);
}

/// 密钥敏感性：不同 key → 不同 HMAC。
#[test]
fn hmac_key_sensitivity() {
    let data = b"same-message";

    let mac1 = hmac_sm3(b"key-A", data);
    let mac2 = hmac_sm3(b"key-B", data);

    assert_ne!(mac1, mac2, "不同密钥应产生不同 HMAC");
}

/// 消息敏感性：不同 data → 不同 HMAC。
#[test]
fn hmac_message_sensitivity() {
    let key = b"fixed-key";

    let mac1 = hmac_sm3(key, b"message-A");
    let mac2 = hmac_sm3(key, b"message-B");

    assert_ne!(mac1, mac2, "不同消息应产生不同 HMAC");
}

/// 空数据 HMAC 非零。
#[test]
fn hmac_empty_data() {
    let mac = hmac_sm3(b"key", b"");
    assert_eq!(mac.len(), 32);
    assert_ne!(mac, [0u8; 32]);
}

/// 双空（空 key + 空 data）HMAC 非零且确定性。
#[test]
fn hmac_double_empty() {
    let mac1 = hmac_sm3(b"", b"");
    let mac2 = hmac_sm3(b"", b"");

    assert_eq!(mac1, mac2);
    assert_ne!(mac1, [0u8; 32]);
}

// ====================================================================
// HMAC 与手动构造一致性
// ====================================================================

/// 手动构造 HMAC-SM3 验证：ipad=0x36, opad=0x5c, block_size=64。
#[test]
fn hmac_matches_manual_construction() {
    let key = b"manual-verify-key";
    let data = b"manual-verify-data";

    // 手动构造
    let mut k0 = [0u8; 64];
    k0[..key.len()].copy_from_slice(key);

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for i in 0..64 {
        ipad[i] ^= k0[i];
        opad[i] ^= k0[i];
    }

    let mut inner = Sm3Hash::new();
    inner.update(&ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sm3Hash::new();
    outer.update(&opad);
    outer.update(&inner_hash);
    let manual = outer.finalize();

    // hmac_sm3 应与手动构造一致
    let lib = hmac_sm3(key, data);
    assert_eq!(lib, manual, "hmac_sm3 应与手动 ipad/opad 构造一致");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// 不变量：相同 key + data → 相同 HMAC（确定性）。
    #[test]
    fn hmac_deterministic(
        key in prop::collection::vec(any::<u8>(), 0..128),
        data in prop::collection::vec(any::<u8>(), 0..128)
    ) {
        let mac1 = hmac_sm3(&key, &data);
        let mac2 = hmac_sm3(&key, &data);
        prop_assert_eq!(mac1, mac2);
    }

    /// 不变量：不同 key → 不同 HMAC（密钥敏感性）。
    #[test]
    fn hmac_different_keys_different_output(
        key_a in prop::collection::vec(any::<u8>(), 1..64),
        key_b in prop::collection::vec(any::<u8>(), 1..64),
        data in prop::collection::vec(any::<u8>(), 1..64)
    ) {
        prop_assume!(key_a != key_b);
        let mac_a = hmac_sm3(&key_a, &data);
        let mac_b = hmac_sm3(&key_b, &data);
        prop_assert_ne!(mac_a, mac_b);
    }

    /// 不变量：不同 data → 不同 HMAC（消息敏感性）。
    #[test]
    fn hmac_different_data_different_output(
        key in prop::collection::vec(any::<u8>(), 1..64),
        data_a in prop::collection::vec(any::<u8>(), 1..64),
        data_b in prop::collection::vec(any::<u8>(), 1..64)
    ) {
        prop_assume!(data_a != data_b);
        let mac_a = hmac_sm3(&key, &data_a);
        let mac_b = hmac_sm3(&key, &data_b);
        prop_assert_ne!(mac_a, mac_b);
    }
}
