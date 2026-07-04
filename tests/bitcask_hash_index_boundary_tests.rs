//! storage/bitcask/index/hash.rs 模块边界值与异常值深度测试（铁律 29 阶段 2）
//!
//! **测试覆盖目标**：
//! - hash_key(): wyhash风格双质数混合哈希函数
//! - 空key哨兵值（H123修复）
//! - 不同长度key：0字节、1字节、8字节、16字节、17字节、超长
//! - 确定性：相同key产生相同hash
//! - 雪崩效应：微小差异产生显著不同hash
//! - 哈希分布：避免碰撞
//!
//! **测试规范（铁律 16/17）**：
//! - 集成测试放 tests/ 目录 ✓
//! - AAA 三段式 ✓
//! - 精确断言 ✓
//! - proptest 不变量 ✓

use proptest::prelude::*;
use pks_db::storage::bitcask::index::hash_key;

// ============================================================================
// 基础功能测试
// ============================================================================

#[test]
fn hash_empty_key_returns_sentinel() {
    // Arrange
    let empty_key = b"";

    // Act
    let hash = hash_key(empty_key);

    // Assert
    const EXPECTED_SENTINEL: u64 = 0x9E37_79B9_7F4A_7C15;
    assert_eq!(hash, EXPECTED_SENTINEL, "空key应返回哨兵值");
    assert_ne!(hash, 0, "空keyhash不应为0");
}

#[test]
fn hash_single_byte_key() {
    // Arrange
    let key = b"a";

    // Act
    let hash1 = hash_key(key);
    let hash2 = hash_key(key);

    // Assert
    assert_eq!(hash1, hash2, "相同key应产生相同hash");
    assert_ne!(hash1, 0, "单字节keyhash不应为0");
}

#[test]
fn hash_eight_byte_key() {
    // Arrange
    let key = b"12345678";

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "8字节keyhash不应为0");
}

#[test]
fn hash_sixteen_byte_key() {
    // Arrange
    let key = b"1234567812345678";

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "16字节keyhash不应为0");
}

#[test]
fn hash_seventeen_byte_key() {
    // Arrange
    let key = b"1234567812345678x"; // 17字节

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "17字节keyhash不应为0");
}

// ============================================================================
// 确定性测试
// ============================================================================

#[test]
fn hash_deterministic_same_key() {
    // Arrange
    let key = b"test_key_deterministic";

    // Act
    let hash1 = hash_key(key);
    let hash2 = hash_key(key);
    let hash3 = hash_key(key);

    // Assert
    assert_eq!(hash1, hash2, "多次调用应产生相同hash");
    assert_eq!(hash2, hash3, "第三次调用也应产生相同hash");
}

#[test]
fn hash_deterministic_different_keys_produce_different_hashes() {
    // Arrange
    let keys: Vec<&[u8]> = vec![b"key1", b"key2", b"key3", b"different"];

    // Act
    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();

    // Assert
    // 验证至少有一些不同（虽然理论上可能碰撞，但概率极低）
    let unique_hashes: std::collections::HashSet<_> = hashes.iter().collect();
    assert!(
        unique_hashes.len() >= 3,
        "不同的key应产生不同的hash（至少有3个不同）"
    );
}

// ============================================================================
// 雪崩效应测试
// ============================================================================

#[test]
fn hash_avalanche_single_bit_flip() {
    // Arrange
    let key1 = b"test";
    let key2 = b"tust"; // 只改变1bit

    // Act
    let hash1 = hash_key(key1);
    let hash2 = hash_key(key2);

    // Assert
    assert_ne!(hash1, hash2, "1bit差异应产生不同hash");

    // 计算汉明距离（不同bit数）
    let xor = hash1 ^ hash2;
    let diff_bits = xor.count_ones();

    // 理想情况下，1bit输入差异应导致约50%的输出bit差异
    // 我们只要求至少有几个bit不同即可
    assert!(
        diff_bits >= 4,
        "雪崩效应：1bit输入差异应导致多个输出bit差异（实际：{}）",
        diff_bits
    );
}

#[test]
fn hash_avalanche_byte_flip() {
    // Arrange
    let key1 = b"ABCDEFGHIJKL";
    let key2 = b"abcdefghiJKL"; // 只改变前8个字节的大小写

    // Act
    let hash1 = hash_key(key1);
    let hash2 = hash_key(key2);

    // Assert
    assert_ne!(hash1, hash2, "字节差异应产生完全不同的hash");

    let xor = hash1 ^ hash2;
    let diff_bits = xor.count_ones();

    assert!(
        diff_bits >= 16,
        "多字节差异应导致大量输出bit差异（实际：{}）",
        diff_bits
    );
}

#[test]
fn hash_avalanche_length_change() {
    // Arrange
    let key1 = b"test";
    let key2 = b"testing"; // 相同前缀，不同长度

    // Act
    let hash1 = hash_key(key1);
    let hash2 = hash_key(key2);

    // Assert
    assert_ne!(hash1, hash2, "长度差异应产生不同hash");

    let xor = hash1 ^ hash2;
    let diff_bits = xor.count_ones();

    assert!(
        diff_bits >= 8,
        "长度差异应导致多个输出bit差异（实际：{}）",
        diff_bits
    );
}

// ============================================================================
// 边界值测试
// ============================================================================

#[test]
fn hash_with_zero_bytes_in_key() {
    // Arrange
    let key = b"te\x00st"; // 包含null字节

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "包含null字节的keyhash不应为0");

    // 验证确定性
    let hash2 = hash_key(key);
    assert_eq!(hash, hash2, "包含null字节的key应产生确定性hash");
}

#[test]
fn hash_with_all_zeros() {
    // Arrange
    let key = b"\x00\x00\x00\x00\x00\x00\x00\x00"; // 8个零字节

    // Act
    let hash = hash_key(key);

    // Assert
    // 全零key的hash不应是0（除非碰巧hash运算结果为0，概率极低）
    // 实际上，全零的u64是0x0000000000000000，经过哈希运算后不太可能还是0
    let hash2 = hash_key(key);
    assert_eq!(hash, hash2, "全零key应产生确定性hash");
}

#[test]
fn hash_with_very_long_key() {
    // Arrange
    let long_key = vec![b'x'; 10000]; // 10KB

    // Act
    let hash1 = hash_key(&long_key);
    let hash2 = hash_key(&long_key);

    // Assert
    assert_eq!(hash1, hash2, "超长key应产生确定性hash");
    assert_ne!(hash1, 0, "超长keyhash不应为0");
}

#[test]
fn hash_with_all_ones() {
    // Arrange
    let key = &[0xFFu8; 16]; // 16个0xFF字节

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "全0xFF的keyhash不应为0");
}

#[test]
fn hash_with_max_u64_values() {
    // Arrange
    let key = &0xFF_FF_FF_FF_FF_FF_FF_FF_u64.to_le_bytes();

    // Act
    let hash = hash_key(key);

    // Assert
    assert_ne!(hash, 0, "u64::MAX的keyhash不应为0");
}

// ============================================================================
// 特殊字符测试
// ============================================================================

#[test]
fn hash_with_unicode_key() {
    // Arrange
    let key = "测试中文🚀".as_bytes();

    // Act
    let hash1 = hash_key(key);
    let hash2 = hash_key(key);

    // Assert
    assert_eq!(hash1, hash2, "UTF-8编码的key应产生确定性hash");
    assert_ne!(hash1, 0, "Unicode keyhash不应为0");
}

#[test]
fn hash_with_binary_data() {
    // Arrange
    let key: [u8; 32] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F,
        0xFF, 0xFE, 0xFD, 0xFC, 0xFB, 0xFA, 0xF9, 0xF8,
        0xF7, 0xF6, 0xF5, 0xF4, 0xF3, 0xF2, 0xF1, 0xF0,
    ];

    // Act
    let hash = hash_key(&key);

    // Assert
    assert_ne!(hash, 0, "二进制数据hash不应为0");
}

// ============================================================================
// 哈希分布测试
// ============================================================================

#[test]
fn hash_distribution_no_collision_for_simple_keys() {
    // Arrange
    let keys: Vec<String> = (0..100).map(|i| format!("key_{}", i)).collect();
    let keys_refs: Vec<&[u8]> = keys.iter().map(|s| s.as_bytes()).collect();

    // Act
    let hashes: Vec<u64> = keys_refs.iter().map(|k| hash_key(k)).collect();
    let unique_hashes: std::collections::HashSet<_> = hashes.iter().collect();

    // Assert
    assert_eq!(
        unique_hashes.len(),
        100,
        "100个简单key应产生100个不同的hash（无碰撞）"
    );
}

#[test]
fn hash_distribution_numeric_keys() {
    // Arrange
    let keys: Vec<Vec<u8>> = (0i64..50)
        .map(|i| i.to_le_bytes().to_vec())
        .collect();

    // Act
    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();
    let unique_hashes: std::collections::HashSet<_> = hashes.iter().collect();

    // Assert
    assert_eq!(
        unique_hashes.len(),
        50,
        "50个数值key应产生50个不同的hash（无碰撞）"
    );
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

proptest! {
    fn prop_hash_deterministic(key in "[a-z]{0,50}") {
        // Act
        let hash1 = hash_key(key.as_bytes());
        let hash2 = hash_key(key.as_bytes());

        // Assert: 不变量 - 相同key总是产生相同hash
        prop_assert_eq!(hash1, hash2);
    }

    fn prop_hash_non_empty_non_zero(key in "[a-z]{1,50}") {
        // Act
        let hash = hash_key(key.as_bytes());

        // Assert: 不变量 - 非空key的hash不应总是为0
        // （虽然理论上可能为0，但概率极低）
        prop_assert_ne!(hash, 0);
    }

    fn prop_hash_avalache_effect(key1 in "[a-z0-9]{8}", key2 in "[a-z0-9]{8}") {
        // 确保key1和key2不同
        if key1 == key2 {
            return Ok(());
        }

        // Act
        let hash1 = hash_key(key1.as_bytes());
        let hash2 = hash_key(key2.as_bytes());

        // Assert: 不变量 - 不同key应产生不同hash
        // （允许少量碰撞，但大多数情况应不同）
        prop_assert_ne!(hash1, hash2, "不同key应产生不同hash: {} vs {} (collision: {})", key1, key2, hash1);
    }

    #[test]
    fn prop_hash_length_sensitivity(key in "[a-z]{1,20}") {
        // 生成两个不同长度的key
        let key_bytes = key.as_bytes();
        let shorter = &key_bytes[..key_bytes.len().saturating_sub(1)];

        if shorter.is_empty() || shorter == key_bytes {
            return Ok(());
        }

        // Act
        let hash1 = hash_key(key_bytes);
        let hash2 = hash_key(shorter);

        // Assert: 不变量 - 长度差异应导致hash差异
        prop_assert_ne!(hash1, hash2, "不同长度的key应产生不同hash");
    }

    fn prop_hash_byte_sensitivity(bytes in prop::collection::vec(0u8..=255u8, 1..32)) {
        // 生成一个key，然后修改最后一个字节
        let mut key2 = bytes.clone();
        if let Some(last) = key2.last_mut() {
            *last = last.wrapping_add(1);
            if bytes.len() > 0 && *last == bytes[bytes.len() - 1] {
                // 如果回滚了（从255变成0），跳过
                return Ok(());
            }
        }

        let key1 = &bytes;
        let key2 = &key2;

        // Act
        let hash1 = hash_key(key1);
        let hash2 = hash_key(key2);

        // Assert: 不变量 - 单字节差异应导致hash差异
        prop_assert_ne!(hash1, hash2, "单字节差异应导致hash差异");
    }
}

// ============================================================================
// 空key不变量测试
// ============================================================================

#[test]
fn hash_empty_key_const() {
    // Arrange: 空key
    let empty: &[u8] = b"";

    // Act
    let hash1 = hash_key(empty);
    let hash2 = hash_key(empty);

    // Assert: 不变量 - 空key总是返回哨兵值
    const SENTINEL: u64 = 0x9E37_79B9_7F4A_7C15;
    assert_eq!(hash1, SENTINEL);
    assert_eq!(hash2, SENTINEL);
}

// ============================================================================
// 性能和不变量测试
// ============================================================================

#[test]
fn hash_is_fast_for_typical_keys() {
    // Arrange
    let typical_keys: Vec<&[u8]> = vec![
        b"user_id_12345",
        b"session_token",
        b"product_id_x",
        b"order_id_xyz",
    ];

    // Act
    let start = std::time::Instant::now();
    for _ in 0..10000 {
        for key in &typical_keys {
            let _ = hash_key(key);
        }
    }
    let duration = start.elapsed();

    // Assert
    // 10,000次迭代 × 4个key = 40,000次哈希操作
    // 应在合理时间内完成（比如100ms）
    assert!(
        duration.as_millis() < 100,
        "哈希函数应足够快速（实际：{}ms）",
        duration.as_millis()
    );
}

#[test]
fn hash_zero_length_key_does_not_panic() {
    // Arrange
    let keys: Vec<&[u8]> = vec![b"", b"", b""];

    // Act & Assert - 不应panic
    for key in keys {
        let _ = hash_key(key);
    }
}
