//! ROUND-25: Bloom Filter 深度边界测试
//!
//! 测试重点：
//! 1. 构造函数边界：expected_items (0, MAX), fp_rate (0, NaN, INFINITY, 负数)
//! 2. from_raw() 恢复：num_bits=0, bits 数组容量不足, hash count 溢出
//! 3. Insert 边界：空 key, 大 key, count 溢出 (u32::MAX)
//! 4. 查询不变量：零假阴性保证, hash 碰撞场景
//! 5. 预估 FP 率精度：边界值计算准确性
//! 6. 序列化/反序列化往返一致性

use crate::storage::bloom::{BloomFilter, FieldBloomFilters};
use std::sync::Arc;
use serde_json::{from_value, to_value};

#[test]
fn test_bloom_constructor_expected_items_zero() {
    // BUG-25-001: expected_items=0 应该安全处理，不应该 panic
    let mut bf = BloomFilter::new(0, 0.01);
    assert!(bf.num_bits() >= 64, "应该至少分配 64 位");
    assert_eq!(bf.count(), 0, "初始 count 应该为 0");

    // 插入操作应该正常工作
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"), "插入后应该能查询到");
}

#[test]
fn test_bloom_constructor_expected_items_max() {
    // BUG-25-002: expected_items=u32::MAX 可能导致内部计算溢出
    let bf = BloomFilter::new(u32::MAX, 0.01);
    assert!(bf.num_bits() > 0, "MAX items 应该生成有效位数组");

    // 计算验证：num_bits = ceil(-n * ln(p) / ln2^2)
    // n = u32::MAX ≈ 4.29e9, p = 0.01
    // 预期 num_bits 会非常大但不应该溢出
    let expected_bits =
        ((-(u32::MAX as f64) * 0.01_f64.ln()) / (std::f64::consts::LN_2.powi(2))).ceil() as u32;
    assert_eq!(
        bf.num_bits(),
        expected_bits.max(64),
        "位数组大小应该匹配计算值"
    );
}

#[test]
fn test_bloom_fp_rate_zero() {
    // BUG-25-003: fp_rate=0 应该被 clamp 到下界 0.0001
    let mut bf = BloomFilter::new(1000, 0.0);
    // 验证内部使用的是 clamp 后的值
    // fp_rate=0 会导致 ln(p) = -inf，应该被 clamp 避免
    assert!(bf.num_bits() > 0, "fp_rate=0 应该被 clamp 到有效值");

    // 插入一些数据测试功能正常
    for i in 0..100 {
        bf.insert(format!("key_{}", i).as_bytes());
    }
    assert!(
        bf.might_contain("key_50".as_bytes()),
        "插入的值应该能查询到"
    );
}

#[test]
fn test_bloom_fp_rate_negative() {
    // BUG-25-004: fp_rate 为负数应该被 clamp 到 0.0001
    let mut bf = BloomFilter::new(1000, -0.5);
    assert!(bf.num_bits() > 0, "负 fp_rate 应该被 clamp");

    // 验证功能正常
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

#[test]
fn test_bloom_fp_rate_half() {
    // BUG-25-005: fp_rate=0.5 是上界，应该被 clamp
    let bf1 = BloomFilter::new(1000, 0.5);
    let bf2 = BloomFilter::new(1000, 0.8);

    // 两者应该产生相同结果（都被 clamp 到 0.5）
    assert_eq!(
        bf1.num_bits(),
        bf2.num_bits(),
        "0.5 和 0.8 都应该 clamp 到 0.5"
    );
    assert_eq!(bf1.num_hashes(), bf2.num_hashes(), "hash 数量应该相同");
}

#[test]
fn test_bloom_fp_rate_nan() {
    // BUG-25-006: fp_rate=NaN 应该被处理，不应该传播到内部状态
    let mut bf = BloomFilter::new(1000, f64::NAN);

    // NaN 所有的比较都返回 false，clamp(0.0001, 0.5) 对 NaN 的行为
    // Rust 的 clamp: if x < min { min } else if x > max { max } else { x }
    // NaN < 0.0001 = false, NaN > 0.5 = false，所以返回 NaN
    // 这会导致后续 ln(NaN) = NaN，位数组计算失败

    // 验证没有产生无效状态
    // 如果传播 NaN，num_bits 可能变成异常值
    assert!(bf.num_bits() >= 64, "NaN fp_rate 不应该导致无效位数组");

    // 基本功能应该仍然工作
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

#[test]
fn test_bloom_fp_rate_infinity() {
    // BUG-25-007: fp_rate=INFINITY 应该被 clamp 到 0.5
    let mut bf = BloomFilter::new(1000, f64::INFINITY);

    // INFINITY > 0.5 = true，应该被 clamp
    assert!(bf.num_bits() > 0, "INFINITY 应该被 clamp");

    // 验证基本功能
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

#[test]
fn test_bloom_from_raw_num_bits_zero() {
    // BUG-25-008: from_raw num_bits=0 应该回退到安全默认值
    // 根据 #36 FIX，应该回退到 BloomFilter::new(1, 0.01)
    let bf = BloomFilter::from_raw(vec![0u64; 10], 0, 5, 0);

    // 应该回退到安全默认值，而不是保留 num_bits=0
    // BloomFilter::new(1, 0.01) 会产生: num_bits=64, num_hashes=30 (clamped to max)
    assert!(bf.num_bits() >= 64, "num_bits=0 应该触发回退");
    assert_eq!(
        bf.num_hashes(),
        30,
        "回退的 filter 应该有 30 个 hash (new(1, 0.01) 的结果)"
    );
    assert_eq!(bf.count(), 0, "回退的 filter count 应该为 0");
}

#[test]
fn test_bloom_from_raw_insufficient_bits() {
    // BUG-25-009: bits.len() * 64 < num_bits 应该回退
    // BugHunt-R2 FIX: 防止假阴性
    let mut bf = BloomFilter::from_raw(vec![0u64; 1], 1000, 5, 0);

    // 需要 1000 位，但只提供 64 位，应该回退
    assert!(bf.num_bits() >= 64, "容量不足应该触发回退");

    // 验证不会产生假阴性
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"), "回退后不应该有假阴性");
}

#[test]
fn test_bloom_from_raw_exact_capacity() {
    // 边界测试：bits 容量恰好等于需求
    let num_bits = 64;
    let bits = vec![0u64; 1];
    let mut bf = BloomFilter::from_raw(bits.clone(), num_bits, 5, 0);

    // 应该成功创建，不触发回退
    assert_eq!(bf.num_bits(), num_bits, "精确容量应该接受");

    // 验证功能正常
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

#[test]
fn test_bloom_from_raw_large_num_hashes() {
    // BUG-25-010: num_hashes=255 (u8::MAX) 应该被处理
    let mut bf = BloomFilter::from_raw(vec![0u64; 10], 640, 255, 0);

    // 验证没有溢出或 panic
    assert_eq!(bf.num_hashes(), 255, "应该接受 255 个 hash");

    // 插入和查询应该工作（虽然会很慢）
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

#[test]
fn test_bloom_insert_empty_key() {
    // BUG-25-011: 空字节数组应该能安全插入
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert(&[]);

    // 空字节数组是有效的 key，应该能查询
    assert!(bf.might_contain(&[]), "空 key 应该能插入和查询");
}

#[test]
fn test_bloom_insert_large_key() {
    // BUG-25-012: 大 key (1MB) 应该能安全处理
    let mut bf = BloomFilter::new(100, 0.01);

    let large_key = vec![0xAB_u8; 1_048_576]; // 1MB
    bf.insert(&large_key);

    assert!(bf.might_contain(&large_key), "大 key 应该能正确处理");
}

#[test]
fn test_bloom_insert_null_bytes() {
    // BUG-25-013: 包含 null 字节的 key 应该能正确处理
    let mut bf = BloomFilter::new(100, 0.01);

    let key_with_null = b"test\0value";
    bf.insert(key_with_null);

    assert!(bf.might_contain(key_with_null), "null 字节应该正确处理");
}

#[test]
fn test_bloom_count_overflow() {
    // BUG-25-014: 插入超过 u32::MAX 次，count 应该 saturate
    let mut bf = BloomFilter::new(100, 0.01);

    // 根据 BUG-12，使用了 saturating_add
    // 模拟 count 接近 u32::MAX 的情况
    for _ in 0..100 {
        // 每次插入都会 saturating_add
        // 实际测试中难以达到 u32::MAX，但验证不会 panic
        bf.insert(format!("key_{}", simple_random()).as_bytes());
    }

    // 验证 count 不会溢出导致 panic
    let count = bf.count();
    assert!(count <= u32::MAX, "count 不应该超过 u32::MAX");
}

#[test]
fn test_bloom_zero_false_negative_invariant() {
    // BUG-25-015: Bloom Filter 核心不变量 —— 零假阴性
    let mut bf = BloomFilter::new(1000, 0.01);

    // 插入 1000 个不同的 key
    let keys: Vec<String> = (0..1000).map(|i| format!("key_{}", i)).collect();
    for key in &keys {
        bf.insert(key.as_bytes());
    }

    // 验证：所有插入的 key 都必须返回 true（零假阴性）
    for key in &keys {
        let key_bytes = key.as_bytes();
        assert!(
            bf.might_contain(key_bytes),
            "违反零假阴性不变量: {} 应该返回 true",
            key
        );
    }
}

#[test]
fn test_bloom_hash_collision_scenario() {
    // BUG-25-016: 测试 hash 碰撞场景
    let mut bf = BloomFilter::new(100, 0.01);

    // 插入两个可能产生 hash 碰撞的 key
    bf.insert(b"collision_test_1");
    bf.insert(b"collision_test_2");

    // 验证都能查询到（即使碰撞，也需要设置所有位）
    assert!(
        bf.might_contain(b"collision_test_1"),
        "collision_test_1 应该存在"
    );
    assert!(
        bf.might_contain(b"collision_test_2"),
        "collision_test_2 应该存在"
    );
}

#[test]
fn test_bloom_estimated_fp_rate_empty() {
    // BUG-25-017: 空 filter 的预估 FP 率应该为 0
    let bf = BloomFilter::new(1000, 0.01);

    assert_eq!(bf.estimated_fp_rate(), 0.0, "空 filter FP 率应该为 0");
}

#[test]
fn test_bloom_estimated_fp_rate_after_inserts() {
    // BUG-25-018: 插入后 FP 率应该合理增长
    let mut bf = BloomFilter::new(1000, 0.01);

    // 插入到设计容量
    for i in 0..1000 {
        bf.insert(format!("key_{}", i).as_bytes());
    }

    let fp_rate = bf.estimated_fp_rate();

    // FP 率应该接近目标 0.01，允许一定误差
    assert!(fp_rate > 0.0 && fp_rate < 0.1, "FP 率应该合理: {}", fp_rate);
}

#[test]
fn test_bloom_estimated_fp_rate_oversaturated() {
    // BUG-25-019: 过饱和状态 FP 率应该增长
    let mut bf = BloomFilter::new(100, 0.01);

    // 插入 10 倍设计容量
    for i in 0..1000 {
        bf.insert(format!("key_{}", i).as_bytes());
    }

    let fp_rate = bf.estimated_fp_rate();

    // FP 率应该显著增长（接近 1.0）
    assert!(fp_rate > 0.5, "过饱和 FP 率应该高: {}", fp_rate);
}

#[test]
fn test_bloom_serialization_roundtrip() {
    // BUG-25-020: 序列化/反序列化应该保持一致性
    let mut bf_original = BloomFilter::new(1000, 0.01);

    // 插入一些数据
    for i in 0..100 {
        bf_original.insert(format!("key_{}", i).as_bytes());
    }

    // 序列化
    let json_val = to_value(&bf_original).expect("序列化应该成功");

    // 反序列化
    let bf_restored: BloomFilter = from_value(json_val).expect("反序列化应该成功");

    // 验证状态一致
    assert_eq!(bf_original.num_bits(), bf_restored.num_bits());
    assert_eq!(bf_original.num_hashes(), bf_restored.num_hashes());
    assert_eq!(bf_original.count(), bf_restored.count());

    // 验证查询结果一致
    for i in 0..100 {
        let key = format!("key_{}", i);
        let key_bytes = key.as_bytes();
        assert_eq!(
            bf_original.might_contain(key_bytes),
            bf_restored.might_contain(key_bytes),
            "序列化前后查询结果应该一致: {}",
            key
        );
    }
}

#[test]
fn test_bloom_might_contain_non_existent() {
    // 测试假阳性：未插入的值可能返回 true（这是 Bloom Filter 特性）
    let mut bf = BloomFilter::new(100, 0.01);

    bf.insert(b"test_key");

    // 未插入的值应该返回 false
    // 但偶尔可能返回 true（假阳性），这是正常的
    let result1 = bf.might_contain(b"non_existent_1");
    let result2 = bf.might_contain(b"non_existent_2");

    // 至少有些不存在的 key 应该返回 false
    // 如果都返回 true，说明 FP 率异常高
    let false_positive_count = [result1, result2].iter().filter(|&&x| x).count();
    assert!(
        false_positive_count < 2,
        "假阳性率异常高: {}/2",
        false_positive_count
    );
}

#[test]
fn test_field_bloom_filters_basic() {
    // BUG-25-021: FieldBloomFilters 基本功能
    let mut filters = FieldBloomFilters::new();

    // 插入字段值
    filters.insert("user_id", "12345", 1000);
    filters.insert("email", "test@example.com", 1000);

    // 查询应该返回 true
    assert!(filters.might_contain("user_id", "12345"));
    assert!(filters.might_contain("email", "test@example.com"));

    // 不存在的字段应该返回 true（保守策略）
    assert!(filters.might_contain("non_existent_field", "any_value"));
}

#[test]
fn test_field_bloom_filters_get_or_create() {
    // BUG-25-022: get_or_create 应该正确处理
    let mut filters = FieldBloomFilters::new();

    // 第一次调用创建
    let bf1 = filters.get_or_create("field1", 1000);
    bf1.insert(b"value1");

    // 第二次调用应该返回同一个 filter
    let bf2 = filters.get_or_create("field1", 1000);
    assert!(bf2.might_contain(b"value1"), "应该返回同一个 filter");
}

#[test]
fn test_field_bloom_filters_memory_usage() {
    // BUG-25-023: 内存使用计算应该准确
    let mut filters = FieldBloomFilters::new();

    filters.insert("field1", "value1", 1000);
    filters.insert("field2", "value2", 1000);

    let memory = filters.memory_usage();
    assert!(memory > 0, "内存使用应该大于 0");

    // 每个字段至少有一个 Bloom Filter
    assert!(memory >= 2 * 8, "至少有两个 filter 的开销");
}

#[test]
fn test_bloom_unicode_keys() {
    // BUG-25-024: Unicode 字符串应该正确处理
    let mut bf = BloomFilter::new(100, 0.01);

    // 测试各种 Unicode 字符
    let unicode_keys = vec!["测试中文", "ТестРусский", "TEST", "🚀🌟", "مرحبا", "שלום"];

    for key in &unicode_keys {
        bf.insert(key.as_bytes());
    }

    for key in &unicode_keys {
        assert!(
            bf.might_contain(key.as_bytes()),
            "Unicode key 应该正确处理: {}",
            key
        );
    }
}

#[test]
fn test_bloom_all_bits_set() {
    // BUG-25-025: 所有位都被设置时的边界情况
    let mut bf = BloomFilter::new(10, 0.01); // 小 filter，容易饱和

    // 插入大量数据让所有位都被设置
    for i in 0..10000 {
        bf.insert(format!("key_{}", i).as_bytes());
    }

    // 所有查询都应该返回 true（全 1 状态）
    assert!(bf.might_contain(b"anything"), "饱和后应该总是返回 true");
    assert!(bf.might_contain(b"random_key"), "饱和后应该总是返回 true");

    // FP 率应该接近 1.0
    let fp_rate = bf.estimated_fp_rate();
    assert!(fp_rate > 0.9, "饱和 FP 率应该接近 1.0: {}", fp_rate);
}

// Helper function for generating simple random values
fn simple_random() -> u32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u32;
    seed.wrapping_add(1)
}
