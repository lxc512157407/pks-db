//! ROUND-16: 变异攻击测试 - BloomFilter 深度边界测试
//!
//! 对 bloom.rs 进行深度边界测试寻找 bug

use pks_db::storage::bloom::BloomFilter;

// ============================================================================
// 基础功能测试
// ============================================================================

/// 变异攻击：插入后应该能查到
#[test]
fn mutation_bloom_insert_then_check() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");

    assert!(bf.might_contain(b"hello"), "插入的元素应该能查到");
    assert!(bf.might_contain(b"world"), "插入的元素应该能查到");
}

/// 变异攻击：未插入的元素可能查不到（零假阴性保证）
#[test]
fn mutation_bloom_zero_false_negative() {
    let mut bf = BloomFilter::new(100, 0.01);
    let inserted: Vec<Vec<u8>> = (0..50).map(|i| format!("key_{}", i).into_bytes()).collect();

    for key in &inserted {
        bf.insert(key);
    }

    // 所有插入的元素必须都能查到（零假阴性）
    for key in &inserted {
        assert!(
            bf.might_contain(key),
            "零假阴性违反：插入的元素 '{}' 没查到",
            String::from_utf8_lossy(key)
        );
    }
}

/// 变异攻击：count 应该正确
#[test]
fn mutation_bloom_count() {
    let mut bf = BloomFilter::new(100, 0.01);
    assert_eq!(bf.count(), 0);

    bf.insert(b"a");
    assert_eq!(bf.count(), 1);

    bf.insert(b"b");
    assert_eq!(bf.count(), 2);

    // 重复插入也应该计数
    bf.insert(b"a");
    assert_eq!(bf.count(), 3, "重复插入应该计数");
}

// ============================================================================
// 边界值测试
// ============================================================================

/// 变异攻击：expected_items = 0
#[test]
fn mutation_bloom_zero_expected_items() {
    let bf = BloomFilter::new(0, 0.01);
    // 应该回退到至少1个元素
    assert!(bf.num_bits() >= 64);
    assert!(bf.num_hashes() >= 1);
}

/// 变异攻击：fp_rate = 0（应该被 clamp）
#[test]
fn mutation_bloom_zero_fp_rate() {
    let bf = BloomFilter::new(100, 0.0);
    // 应该被 clamp 到 0.0001
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：fp_rate = 1.0（应该被 clamp）
#[test]
fn mutation_bloom_fp_rate_one() {
    let bf = BloomFilter::new(100, 1.0);
    // 应该被 clamp 到 0.5
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：fp_rate = NaN
#[test]
fn mutation_bloom_fp_rate_nan() {
    let bf = BloomFilter::new(100, f64::NAN);
    // NaN 应该被处理（clamp）
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：fp_rate = 无穷大
#[test]
fn mutation_bloom_fp_rate_infinity() {
    let bf = BloomFilter::new(100, f64::INFINITY);
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：极大的 expected_items
#[test]
fn mutation_bloom_huge_expected_items() {
    let bf = BloomFilter::new(u32::MAX, 0.01);
    // 应该正常创建
    assert!(bf.num_bits() > 0);
}

// ============================================================================
// from_raw 边界测试
// ============================================================================

/// 变异攻击：from_raw num_bits = 0
#[test]
fn mutation_bloom_from_raw_zero_bits() {
    let bf = BloomFilter::from_raw(vec![0u64], 0, 3, 0);
    // 应该回退到安全默认值
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：from_raw bits 容量不足
#[test]
fn mutation_bloom_from_raw_insufficient_bits() {
    // num_bits = 128 需要 2 个 u64，但只提供 1 个
    let bf = BloomFilter::from_raw(vec![0u64], 128, 3, 0);
    // 应该回退到安全默认值
    assert!(bf.num_bits() > 0);
}

/// 变异攻击：from_raw 正常恢复
#[test]
fn mutation_bloom_from_raw_normal() {
    // 构造有效的 bits 数组：128 bits = 2 个 u64
    let mut bits = vec![0u64; 2];
    // 设置一些位
    bits[0] = 0xFFFF_FFFF_FFFF_FFFF;
    bits[1] = 0x0000_0000_0000_0001;

    let bf = BloomFilter::from_raw(bits, 128, 3, 5);

    // 应该正常创建（不会回退）
    assert_eq!(bf.num_bits(), 128);
    assert_eq!(bf.num_hashes(), 3);
    assert_eq!(bf.count(), 5);
}

// ============================================================================
// 误判率测试
// ============================================================================

/// 变异攻击：假阳性率应该在合理范围
#[test]
fn mutation_bloom_false_positive_rate() {
    let mut bf = BloomFilter::new(1000, 0.01);

    // 插入 1000 个元素
    for i in 0..1000 {
        bf.insert(format!("inserted_{}", i).as_bytes());
    }

    // 检查 10000 个未插入的元素
    let mut false_positives = 0;
    for i in 0..10000 {
        if bf.might_contain(format!("not_inserted_{}", i).as_bytes()) {
            false_positives += 1;
        }
    }

    let fp_rate = false_positives as f64 / 10000.0;
    // 假阳性率应该 < 5%（允许一定误差）
    assert!(
        fp_rate < 0.05,
        "假阳性率过高：{:.4}（期望 < 0.05）",
        fp_rate
    );
}

/// 变异攻击：estimated_fp_rate 应该合理
#[test]
fn mutation_bloom_estimated_fp_rate() {
    let mut bf = BloomFilter::new(100, 0.01);

    // 空过滤器，误判率应该为0
    assert_eq!(bf.estimated_fp_rate(), 0.0);

    // 插入后误判率应该 > 0
    bf.insert(b"test");
    assert!(bf.estimated_fp_rate() > 0.0);
}

// ============================================================================
// 哈希碰撞测试
// ============================================================================

/// 变异攻击：所有哈希函数不应该映射到同一位
/// 如果 h2 = 0，那么 h1 + i*h2 = h1，所有哈希映射到同一位
#[test]
fn mutation_bloom_hash_distribution() {
    let bf = BloomFilter::new(1000, 0.01);

    // 插入大量元素，检查是否会因为哈希碰撞导致高误判
    let mut bf2 = bf.clone();
    let mut inserted = Vec::new();
    for i in 0..100 {
        let key = format!("key_{:04}", i);
        bf2.insert(key.as_bytes());
        inserted.push(key);
    }

    // 所有插入的元素必须都能查到
    for key in &inserted {
        assert!(
            bf2.might_contain(key.as_bytes()),
            "哈希分布问题：'{}' 插入后查不到",
            key
        );
    }
}

/// 变异攻击：相同元素多次插入
#[test]
fn mutation_bloom_duplicate_insert() {
    let mut bf = BloomFilter::new(100, 0.01);

    // 多次插入相同元素
    for _ in 0..100 {
        bf.insert(b"duplicate");
    }

    // 应该能查到
    assert!(bf.might_contain(b"duplicate"));
    // count 应该正确
    assert_eq!(bf.count(), 100);
}

/// 变异攻击：空 key
#[test]
fn mutation_bloom_empty_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"");
    assert!(bf.might_contain(b""), "空 key 插入后应该能查到");
}

/// 变异攻击：长 key
#[test]
fn mutation_bloom_long_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    let long_key = vec![b'x'; 10000];
    bf.insert(&long_key);
    assert!(bf.might_contain(&long_key), "长 key 插入后应该能查到");
}

/// 变异攻击：Unicode key
#[test]
fn mutation_bloom_unicode_key() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert("你好世界".as_bytes());
    assert!(
        bf.might_contain("你好世界".as_bytes()),
        "Unicode key 应该能查到"
    );
}

// ============================================================================
// 内存测试
// ============================================================================

/// 变异攻击：memory_usage 应该合理
#[test]
fn mutation_bloom_memory_usage() {
    let bf = BloomFilter::new(1000, 0.01);
    let mem = bf.memory_usage();
    // 内存占用应该 > 0
    assert!(mem > 0);
    // 不应该过大（1000个元素，1%误判率，约 12KB）
    assert!(mem < 100_000, "内存占用过大：{} bytes", mem);
}

/// 变异攻击：序列化往返
#[test]
fn mutation_bloom_serde_roundtrip() {
    let mut original = BloomFilter::new(100, 0.01);
    original.insert(b"test1");
    original.insert(b"test2");

    // 序列化
    let json = serde_json::to_string(&original).expect("序列化应成功");

    // 反序列化
    let restored: BloomFilter = serde_json::from_str(&json).expect("反序列化应成功");

    // 恢复后应该能查到
    assert!(restored.might_contain(b"test1"));
    assert!(restored.might_contain(b"test2"));
    assert_eq!(restored.count(), original.count());
}
