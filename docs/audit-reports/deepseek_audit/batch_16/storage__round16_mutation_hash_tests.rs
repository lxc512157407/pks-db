//! ROUND-16: 变异攻击测试 - Hash 函数
//!
//! 通过边界测试验证 hash 函数的正确性
//! 如果测试能捕获变异，说明测试有效

use crate::storage::bitcask::index::hash_key;

// ============================================================================
// 变异攻击 1: 雪崩效应测试
// ============================================================================

/// 变异攻击：改变1位输入，输出应该变化约50%
/// 如果 hash 函数没有雪崩效应，这个测试会失败
#[test]
fn mutation_avalanche_effect() {
    let key1 = b"hello world";
    let mut key2 = key1.to_vec();
    key2[0] ^= 1; // 改变第1个字节的第1位

    let hash1 = hash_key(key1);
    let hash2 = hash_key(&key2);

    // 计算不同位数
    let diff_bits = (hash1 ^ hash2).count_ones();

    // 雪崩效应：改变1位输入，输出应该有约32位不同（50%）
    // 允许一定范围：16-48位
    assert!(
        diff_bits >= 16 && diff_bits <= 48,
        "雪崩效应不足：改变1位输入，只有{}位输出不同（期望16-48位）",
        diff_bits
    );
}

/// 变异攻击：空key应该返回固定值
#[test]
fn mutation_empty_key_consistency() {
    let hash1 = hash_key(b"");
    let hash2 = hash_key(b"");

    // 空key应该总是返回相同的hash
    assert_eq!(hash1, hash2, "空key的hash应该一致");

    // 空key不应该返回0（因为0是常见值，容易碰撞）
    assert_ne!(hash1, 0, "空key不应该返回0");
}

/// 变异攻击：相似key应该产生不同的hash
#[test]
fn mutation_similar_keys_different_hash() {
    let keys: Vec<Vec<u8>> = vec![
        b"key1".to_vec(),
        b"key2".to_vec(),
        b"key3".to_vec(),
        b"Key1".to_vec(),
        b"key1 ".to_vec(),
        b" key1".to_vec(),
    ];

    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();

    // 所有hash应该不同
    for i in 0..hashes.len() {
        for j in i + 1..hashes.len() {
            assert_ne!(
                hashes[i],
                hashes[j],
                "相似key '{}' 和 '{}' 产生了相同的hash",
                String::from_utf8_lossy(&keys[i]),
                String::from_utf8_lossy(&keys[j])
            );
        }
    }
}

/// 变异攻击：长度为8的key（边界值）
#[test]
fn mutation_length_8_boundary() {
    let key = b"12345678"; // 正好8字节
    let hash = hash_key(key);

    // 8字节是处理边界，应该正常工作
    assert_ne!(hash, 0, "8字节key不应该返回0");

    // 对比7字节和9字节
    let hash7 = hash_key(b"1234567");
    let hash9 = hash_key(b"123456789");

    assert_ne!(hash, hash7, "8字节和7字节的hash应该不同");
    assert_ne!(hash, hash9, "8字节和9字节的hash应该不同");
}

/// 变异攻击：长度为16的key（另一个边界值）
#[test]
fn mutation_length_16_boundary() {
    let key = b"1234567890123456"; // 正好16字节
    let hash = hash_key(key);

    // 16字节是另一个处理边界
    assert_ne!(hash, 0, "16字节key不应该返回0");

    // 对比15字节和17字节
    let hash15 = hash_key(b"123456789012345");
    let hash17 = hash_key(b"12345678901234567");

    assert_ne!(hash, hash15, "16字节和15字节的hash应该不同");
    assert_ne!(hash, hash17, "16字节和17字节的hash应该不同");
}

/// 变异攻击：全零key
#[test]
fn mutation_all_zeros() {
    let key = vec![0u8; 32];
    let hash = hash_key(&key);

    // 全零key应该返回非零hash
    assert_ne!(hash, 0, "全零key不应该返回0");
}

/// 变异攻击：全FF key
#[test]
fn mutation_all_ff() {
    let key = vec![0xFFu8; 32];
    let hash = hash_key(&key);

    // 全FF key应该返回非零hash
    assert_ne!(hash, 0, "全FF key不应该返回0");
}

/// 变异攻击：单字节key
#[test]
fn mutation_single_byte() {
    let mut hashes = Vec::new();
    for i in 0..256u16 {
        let key = vec![i as u8];
        hashes.push(hash_key(&key));
    }

    // 256个单字节key应该产生不同的hash
    // 允许少量碰撞（比如2-3个）
    let mut unique = hashes.clone();
    unique.sort();
    unique.dedup();
    let collisions = hashes.len() - unique.len();

    assert!(
        collisions <= 3,
        "单字节key产生了{}个碰撞（期望<=3个）",
        collisions
    );
}

/// 变异攻击：顺序key应该分布均匀
#[test]
fn mutation_distribution_uniformity() {
    let mut buckets = [0u32; 16]; // 16个桶

    for i in 0..10000u32 {
        let key = format!("key_{}", i);
        let hash = hash_key(key.as_bytes());
        let bucket = (hash % 16) as usize;
        buckets[bucket] += 1;
    }

    // 每个桶应该有约625个元素（10000/16）
    // 允许20%的偏差
    for (i, count) in buckets.iter().enumerate() {
        assert!(
            *count >= 500 && *count <= 750,
            "桶{}分布不均匀：{}个元素（期望500-750）",
            i,
            count
        );
    }
}
