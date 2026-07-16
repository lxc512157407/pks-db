//! 哈希索引深度正确性测试 — 验证哈希分布和碰撞处理
//!
//! 铁律 16/17：精确断言验证哈希行为

use crate::storage::bitcask::index::hash_key;

// ═══════════════════════════════════════════════════════════════════════
//  hash_key 基本正确性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn hash_key_deterministic() {
    let key = b"test_key_123";
    let h1 = hash_key(key);
    let h2 = hash_key(key);
    assert_eq!(h1, h2, "相同输入应产生相同哈希");
}

#[test]
fn hash_key_empty_returns_nonzero() {
    let h = hash_key(b"");
    assert_ne!(h, 0, "空key应返回非零哨兵值");
}

#[test]
fn hash_key_empty_deterministic() {
    let h1 = hash_key(b"");
    let h2 = hash_key(b"");
    assert_eq!(h1, h2, "空key哈希应确定性");
}

#[test]
fn hash_key_different_inputs_different_hashes() {
    let keys: Vec<Vec<u8>> = (0..100)
        .map(|i| format!("key_{}", i).into_bytes())
        .collect();
    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();

    // 检查是否有碰撞
    let mut unique = std::collections::HashSet::new();
    for &h in &hashes {
        unique.insert(h);
    }
    // 100个不同key应该有接近100个不同哈希（允许少量碰撞）
    assert!(
        unique.len() >= 95,
        "100个不同key应有至少95个不同哈希，实际有{}",
        unique.len()
    );
}

#[test]
fn hash_key_single_byte_keys_distribution() {
    // 测试单字节key的分布
    let mut hashes = Vec::new();
    for i in 0..256u16 {
        let key = vec![i as u8];
        hashes.push(hash_key(&key));
    }

    let mut unique = std::collections::HashSet::new();
    for &h in &hashes {
        unique.insert(h);
    }
    // 256个不同单字节key应该有接近256个不同哈希
    assert!(
        unique.len() >= 250,
        "256个单字节key应有至少250个不同哈希，实际有{}",
        unique.len()
    );
}

#[test]
fn hash_key_length_sensitivity() {
    // 不同长度的相同前缀应产生不同哈希
    let h1 = hash_key(b"a");
    let h2 = hash_key(b"aa");
    let h3 = hash_key(b"aaa");
    let h4 = hash_key(b"aaaa");

    assert_ne!(h1, h2, "不同长度应产生不同哈希");
    assert_ne!(h2, h3, "不同长度应产生不同哈希");
    assert_ne!(h3, h4, "不同长度应产生不同哈希");
}

#[test]
fn hash_key_8_byte_keys() {
    // 测试8字节key（i64主键场景）
    let keys: Vec<Vec<u8>> = (0..100i64).map(|i| i.to_le_bytes().to_vec()).collect();
    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();

    let mut unique = std::collections::HashSet::new();
    for &h in &hashes {
        unique.insert(h);
    }
    assert_eq!(unique.len(), 100, "100个不同i64 key应无碰撞");
}

#[test]
fn hash_key_16_byte_boundary() {
    // 测试16字节边界（内部处理块大小）
    let key_15 = vec![0u8; 15];
    let key_16 = vec![0u8; 16];
    let key_17 = vec![0u8; 17];

    let h15 = hash_key(&key_15);
    let h16 = hash_key(&key_16);
    let h17 = hash_key(&key_17);

    // 全零key的哈希应该不同（因为长度不同）
    assert_ne!(h15, h16, "15字节和16字节全零key应不同");
    assert_ne!(h16, h17, "16字节和17字节全零key应不同");
}

#[test]
fn hash_key_all_zeros_not_zero() {
    // 全零key不应返回0
    for len in [1, 2, 4, 8, 16, 32, 64] {
        let key = vec![0u8; len];
        let h = hash_key(&key);
        assert_ne!(h, 0, "长度{}的全零key不应返回0", len);
    }
}

#[test]
fn hash_key_all_ones_not_zero() {
    // 全1 key不应返回0
    for len in [1, 2, 4, 8, 16, 32, 64] {
        let key = vec![0xFFu8; len];
        let h = hash_key(&key);
        assert_ne!(h, 0, "长度{}的全1 key不应返回0", len);
    }
}

#[test]
fn hash_key_avalanche_effect() {
    // 测试雪崩效应：输入改变1位，输出应大幅变化
    let key1 = vec![0u8; 32];
    let key2 = {
        let mut k = vec![0u8; 32];
        k[0] = 1; // 改变1位
        k
    };

    let h1 = hash_key(&key1);
    let h2 = hash_key(&key2);

    // 计算不同位数
    let xor = h1 ^ h2;
    let diff_bits = xor.count_ones();

    // 理想情况下，改变1位应导致约32位不同（50%）
    // 允许一定范围
    assert!(
        diff_bits >= 16,
        "改变1位应导致至少16位不同，实际有{}位不同",
        diff_bits
    );
}

#[test]
fn hash_key_similar_strings_different_hashes() {
    // 相似的字符串应产生不同的哈希
    let keys = vec![
        b"hello".to_vec(),
        b"hellp".to_vec(),
        b"hellq".to_vec(),
        b"iello".to_vec(),
        b"hallo".to_vec(),
    ];

    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();
    let mut unique = std::collections::HashSet::new();
    for &h in &hashes {
        unique.insert(h);
    }
    assert_eq!(unique.len(), 5, "5个相似字符串应产生5个不同哈希");
}

#[test]
fn hash_key_unicode_strings() {
    let keys = vec![
        "你好".as_bytes().to_vec(),
        "世界".as_bytes().to_vec(),
        "你好世界".as_bytes().to_vec(),
    ];

    let hashes: Vec<u64> = keys.iter().map(|k| hash_key(k)).collect();
    let mut unique = std::collections::HashSet::new();
    for &h in &hashes {
        unique.insert(h);
    }
    assert_eq!(unique.len(), 3, "3个不同Unicode字符串应产生3个不同哈希");
}

#[test]
fn hash_key_large_key() {
    // 测试大key
    let key = vec![0xABu8; 10000];
    let h = hash_key(&key);
    assert_ne!(h, 0, "大key不应返回0");

    // 确定性
    let h2 = hash_key(&key);
    assert_eq!(h, h2, "大key哈希应确定性");
}
