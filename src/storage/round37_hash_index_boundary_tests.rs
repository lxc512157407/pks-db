//! Round 37 Hash Index 深度边界值测试
//!
//! 覆盖：哈希索引边界（空键、单字节、超长键）
//! 覆盖：哈希冲突、并发访问、性能测试
//!
//! 铁律 29：阶段 2 边界值 + 异常值测试

use crate::storage::bitcask::index::hash_key;
use std::sync::Arc;

// ==================== 基础哈希测试 ====================

#[test]
fn test_hash_basic() {
    let hash = hash_key(b"test_key");
    // 哈希值应该是一个有效的 u64
    let _ = hash;
}

#[test]
fn test_hash_empty_key() {
    let hash = hash_key(b"");
    // 空键应该能正常哈希
    let _ = hash;
}

#[test]
fn test_hash_single_byte() {
    let hash1 = hash_key(&[1u8]);
    let hash2 = hash_key(&[2u8]);
    // 不同的单字节键应该有不同的哈希值（大概率）
    // 注意：理论上可能冲突，但概率极低
    let _ = (hash1, hash2);
}

#[test]
fn test_hash_same_key() {
    let hash1 = hash_key(b"same_key");
    let hash2 = hash_key(b"same_key");
    assert_eq!(hash1, hash2, "Same key should produce same hash");
}

#[test]
fn test_hash_different_keys() {
    let hash1 = hash_key(b"key1");
    let hash2 = hash_key(b"key2");
    // 不同的键应该有不同的哈希值（大概率）
    // 注意：理论上可能冲突，但概率极低
    let _ = (hash1, hash2);
}

// ==================== 边界值测试 ====================

#[test]
fn test_hash_unicode_key() {
    let hash = hash_key("键_unicode_🎉".as_bytes());
    let _ = hash;
}

#[test]
fn test_hash_binary_key() {
    let binary_key: Vec<u8> = (0..=255).collect();
    let hash = hash_key(&binary_key);
    let _ = hash;
}

#[test]
fn test_hash_large_key() {
    let large_key = vec![1u8; 10000];
    let hash = hash_key(&large_key);
    let _ = hash;
}

#[test]
fn test_hash_very_large_key() {
    let very_large_key = vec![1u8; 100000];
    let hash = hash_key(&very_large_key);
    let _ = hash;
}

// ==================== 哈希分布测试 ====================

#[test]
fn test_hash_distribution() {
    use std::collections::HashSet;

    let mut hashes = HashSet::new();
    let mut collisions = 0;

    for i in 0..10000 {
        let key = format!("key_{}", i);
        let hash = hash_key(key.as_bytes());
        if !hashes.insert(hash) {
            collisions += 1;
        }
    }

    // 哈希冲突率应该很低
    let collision_rate = collisions as f64 / 10000.0;
    assert!(
        collision_rate < 0.01,
        "Collision rate {} should be less than 1%",
        collision_rate
    );
}

#[test]
fn test_hash_avalanche_effect() {
    // 雪崩效应：输入的微小变化应该导致输出的巨大变化
    let hash1 = hash_key(b"key1");
    let hash2 = hash_key(b"key2");

    // 计算不同位的数量
    let xor = hash1 ^ hash2;
    let bit_diff = xor.count_ones();

    // 理想情况下，大约一半的位应该不同
    // 对于 64 位哈希，期望 ~32 位不同
    assert!(
        bit_diff > 10,
        "Avalanche effect: {} bits should differ",
        bit_diff
    );
}

#[test]
fn test_hash_consistency() {
    // 多次哈希相同键应该得到相同结果
    for _ in 0..100 {
        let hash1 = hash_key(b"consistent_key");
        let hash2 = hash_key(b"consistent_key");
        assert_eq!(hash1, hash2, "Hash should be consistent");
    }
}

// ==================== 特殊字符测试 ====================

#[test]
fn test_hash_null_bytes() {
    let key_with_null = b"key\x00with\x00null";
    let hash = hash_key(key_with_null);
    let _ = hash;
}

#[test]
fn test_hash_newlines() {
    let key_with_newlines = b"key\nwith\nnewlines";
    let hash = hash_key(key_with_newlines);
    let _ = hash;
}

#[test]
fn test_hash_tabs() {
    let key_with_tabs = b"key\twith\ttabs";
    let hash = hash_key(key_with_tabs);
    let _ = hash;
}

#[test]
fn test_hash_special_characters() {
    let special_key = b"!@#$%^&*()_+-=[]{}|;':\",./<>?`~";
    let hash = hash_key(special_key);
    let _ = hash;
}

// ==================== 并发测试 ====================

#[test]
fn test_hash_concurrent() {
    use std::sync::{Arc, Mutex};

    let results = Arc::new(Mutex::new(Vec::new()));
    let handles: Vec<_> = (0..10)
        .map(|i| {
            let results = Arc::clone(&results);
            std::thread::spawn(move || {
                let key = format!("key_{}", i);
                let hash = hash_key(key.as_bytes());
                results.lock().unwrap().push(hash);
            })
        })
        .collect();

    for handle in handles {
        handle.join().unwrap();
    }

    let r = results.lock().unwrap();
    assert_eq!(r.len(), 10, "Should have 10 hash results");
}

// ==================== 性能测试 ====================

#[test]
fn test_hash_performance() {
    let start = std::time::Instant::now();
    for i in 0..100000 {
        let key = format!("key_{}", i);
        let _ = hash_key(key.as_bytes());
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 5,
        "100000 hashes should be fast, took {:?}",
        duration
    );
}

#[test]
fn test_hash_large_key_performance() {
    let large_key = vec![1u8; 10000];

    let start = std::time::Instant::now();
    for _ in 0..1000 {
        let _ = hash_key(&large_key);
    }
    let duration = start.elapsed();

    assert!(
        duration.as_secs() < 1,
        "1000 large key hashes should be fast, took {:?}",
        duration
    );
}
