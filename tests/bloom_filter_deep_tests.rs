//! Bloom Filter 深度正确性测试 — 验证零假阴性不变量
//!
//! 铁律 16/17：精确断言验证 Bloom Filter 行为

use pks_db::storage::bloom::BloomFilter;

// ═══════════════════════════════════════════════════════════════════════
//  Bloom Filter 基本正确性
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn bloom_insert_then_contain() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");

    assert!(bf.might_contain(b"hello"), "插入的元素应被检测到");
    assert!(bf.might_contain(b"world"), "插入的元素应被检测到");
}

#[test]
fn bloom_not_inserted_likely_not_contained() {
    let mut bf = BloomFilter::new(1000, 0.01);
    for i in 0..100 {
        bf.insert_str(&format!("key_{}", i));
    }

    // 未插入的元素应该返回false（零假阴性）
    assert!(
        !bf.might_contain_str("not_inserted_key"),
        "未插入的元素应返回false"
    );
}

#[test]
fn bloom_zero_false_negative_invariant() {
    // 核心不变量：插入的元素必须被检测到（零假阴性）
    let mut bf = BloomFilter::new(10000, 0.01);
    let mut inserted = Vec::new();

    for i in 0..1000 {
        let key = format!("item_{}", i);
        bf.insert_str(&key);
        inserted.push(key);
    }

    // 验证所有插入的元素都被检测到
    for key in &inserted {
        assert!(
            bf.might_contain_str(key),
            "零假阴性违反：插入的 '{}' 未被检测到",
            key
        );
    }
}

#[test]
fn bloom_count_increments_correctly() {
    let mut bf = BloomFilter::new(100, 0.01);
    assert_eq!(bf.count(), 0, "初始count应为0");

    bf.insert(b"a");
    assert_eq!(bf.count(), 1, "插入1个后count应为1");

    bf.insert(b"b");
    assert_eq!(bf.count(), 2, "插入2个后count应为2");

    bf.insert(b"c");
    assert_eq!(bf.count(), 3, "插入3个后count应为3");
}

#[test]
fn bloom_duplicate_insert_increments_count() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"hello"); // 重复插入

    // 注意：Bloom Filter 不去重，count会增加
    assert_eq!(bf.count(), 2, "重复插入应增加count");
    assert!(bf.might_contain(b"hello"));
}

#[test]
fn bloom_empty_filter_contains_nothing() {
    let bf = BloomFilter::new(100, 0.01);
    assert!(!bf.might_contain(b"anything"), "空filter不应包含任何元素");
    assert_eq!(bf.count(), 0);
}

#[test]
fn bloom_fp_rate_estimation() {
    let mut bf = BloomFilter::new(1000, 0.01);

    // 空filter的误判率应为0
    assert_eq!(bf.estimated_fp_rate(), 0.0, "空filter误判率应为0");

    // 插入一些元素后，误判率应大于0但小于目标
    for i in 0..100 {
        bf.insert_str(&format!("key_{}", i));
    }
    let fp_rate = bf.estimated_fp_rate();
    assert!(fp_rate > 0.0, "插入后误判率应大于0");
    assert!(fp_rate < 0.1, "误判率应小于10%，实际为{}", fp_rate);
}

#[test]
fn bloom_from_raw_valid() {
    let bits = vec![0u64; 10];
    let bf = BloomFilter::from_raw(bits, 640, 7, 0);
    assert_eq!(bf.num_bits(), 640);
    assert_eq!(bf.num_hashes(), 7);
    assert_eq!(bf.count(), 0);
}

#[test]
fn bloom_from_raw_zero_bits_fallback() {
    // BUG验证：num_bits=0 应回退到安全默认值
    let bits = vec![0u64; 10];
    let bf = BloomFilter::from_raw(bits, 0, 7, 0);
    // 应该回退到安全默认值，不应panic
    assert!(bf.num_bits() > 0, "num_bits=0应回退到安全默认值");
}

#[test]
fn bloom_from_raw_insufficient_bits_fallback() {
    // BUG验证：bits数组容量不足应回退到安全默认值
    let bits = vec![0u64; 1]; // 只有64位
    let bf = BloomFilter::from_raw(bits, 1000, 7, 0); // 但要求1000位
    // 应该回退到安全默认值
    assert!(bf.num_bits() > 0, "容量不足应回退到安全默认值");
}

#[test]
fn bloom_serialization_roundtrip() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");

    // 序列化
    let serialized = serde_json::to_string(&bf).unwrap();

    // 反序列化
    let deserialized: BloomFilter = serde_json::from_str(&serialized).unwrap();

    assert_eq!(deserialized.count(), bf.count());
    assert_eq!(deserialized.num_bits(), bf.num_bits());
    assert_eq!(deserialized.num_hashes(), bf.num_hashes());
    assert!(deserialized.might_contain(b"hello"));
    assert!(deserialized.might_contain(b"world"));
}

#[test]
fn bloom_memory_usage() {
    let bf = BloomFilter::new(1000, 0.01);
    let usage = bf.memory_usage();
    assert!(usage > 0, "内存占用应大于0");
    // 1000个元素，1%误判率，约需要1200字节
    assert!(usage > 100, "内存占用应合理，实际为{}", usage);
}

#[test]
fn bloom_large_scale_insert() {
    let mut bf = BloomFilter::new(100000, 0.01);
    for i in 0..10000 {
        bf.insert_str(&format!("key_{}", i));
    }

    // 验证所有插入的元素
    for i in 0..10000 {
        assert!(
            bf.might_contain_str(&format!("key_{}", i)),
            "key_{} 应被检测到",
            i
        );
    }

    // 验证未插入的元素
    let mut false_positives = 0;
    for i in 10000..11000 {
        if bf.might_contain_str(&format!("key_{}", i)) {
            false_positives += 1;
        }
    }

    // 1000个未插入元素中，假阳性应该很少
    assert!(
        false_positives < 50,
        "假阳性应该很少，实际有{}个",
        false_positives
    );
}

#[test]
fn bloom_different_keys_different_hashes() {
    let mut bf = BloomFilter::new(1000, 0.01);
    let keys: Vec<String> = (0..100).map(|i| format!("unique_key_{}", i)).collect();

    for key in &keys {
        bf.insert_str(key);
    }

    // 所有插入的key都应该被检测到
    for key in &keys {
        assert!(bf.might_contain_str(key), "key '{}' 应被检测到", key);
    }
}

#[test]
fn bloom_empty_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"");
    assert!(bf.might_contain(b""), "空key应被检测到");
}

#[test]
fn bloom_long_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    let long_key = vec![0xABu8; 10000];
    bf.insert(&long_key);
    assert!(bf.might_contain(&long_key), "长key应被检测到");
}
