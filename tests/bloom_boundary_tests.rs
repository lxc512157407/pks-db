//! BloomFilter 边界/异常驱动测试 — ROUND-BugHunt-02
//!
//! 目标：验证 BloomFilter 零假阴性不变量、from_raw 安全回退、极端参数。
//! 重点验证 from_raw 容量不足的假阴性修复（BugHunt-R2 FIX）。

use pks_db::storage::bloom::{BloomFilter, FieldBloomFilters};

// ────────────────────── 零假阴性不变量 ──────────────────────

/// 空 filter 查询返回 false
#[test]
fn empty_filter_returns_false() {
    let bf = BloomFilter::new(100, 0.01);
    assert!(!bf.might_contain(b"anything"));
    assert!(!bf.might_contain(b""));
    assert_eq!(bf.count(), 0);
}

/// 插入后 might_contain 返回 true（零假阴性核心不变量）
#[test]
fn insert_then_might_contain_returns_true() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");

    assert!(bf.might_contain(b"hello"), "零假阴性：已插入必须可查");
    assert!(bf.might_contain(b"world"));
}

/// 大规模零假阴性验证
#[test]
fn large_scale_no_false_negatives() {
    let mut bf = BloomFilter::new(1000, 0.01);
    let n = 500;
    for i in 0..n {
        bf.insert(format!("item_{:05}", i).as_bytes());
    }
    assert_eq!(bf.count(), n);

    for i in 0..n {
        assert!(
            bf.might_contain(format!("item_{:05}", i).as_bytes()),
            "零假阴性违反：item_{} 丢失",
            i
        );
    }
}

/// 字符串接口零假阴性
#[test]
fn string_interface_no_false_negatives() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert_str("hello");
    bf.insert_str("world");
    bf.insert_str("");

    assert!(bf.might_contain_str("hello"));
    assert!(bf.might_contain_str("world"));
    assert!(bf.might_contain_str(""), "空字符串也应可查");
}

// ────────────────────── from_raw 安全回退 ──────────────────────

/// from_raw num_bits=0 回退到安全默认值（#36 FIX 验证）
#[test]
fn from_raw_zero_num_bits_falls_back() {
    let bf = BloomFilter::from_raw(vec![0u64], 0, 3, 5);
    // 回退后应能正常工作（不会除零 panic）
    assert!(!bf.might_contain(b"test"));
    let mut bf = bf;
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"));
}

/// from_raw 容量不足回退（BugHunt-R2 FIX 验证）
/// bits 数组长度不足以容纳 num_bits 对应的 word 数时，
/// insert 会静默跳过越界 word，导致 might_contain 假阴性
#[test]
fn from_raw_insufficient_capacity_falls_back() {
    // num_bits=256 需要 4 个 u64 word，但只提供 1 个
    let bf = BloomFilter::from_raw(vec![0u64; 1], 256, 3, 0);
    // 回退后应能正常工作，不会假阴性
    assert!(!bf.might_contain(b"test"));
    let mut bf = bf;
    bf.insert(b"test");
    assert!(bf.might_contain(b"test"), "容量不足回退后不应有假阴性");
}

/// from_raw 正常参数工作——通过 serde 序列化/反序列化验证状态保留
#[test]
fn from_raw_valid_params_preserves_state() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert(b"persisted");

    // 用 serde 序列化/反序列化来验证 from_raw 等价的持久化恢复
    let serialized = serde_json::to_string(&bf).expect("序列化失败");
    let restored: BloomFilter = serde_json::from_str(&serialized).expect("反序列化失败");
    assert!(
        restored.might_contain(b"persisted"),
        "反序列化后应保留已插入元素"
    );
    assert_eq!(restored.count(), bf.count());
    assert_eq!(restored.num_bits(), bf.num_bits());
}

// ────────────────────── 极端参数 ──────────────────────

/// expected_items=1 不 panic
#[test]
fn new_with_one_expected_item() {
    let mut bf = BloomFilter::new(1, 0.01);
    bf.insert(b"only_one");
    assert!(bf.might_contain(b"only_one"));
    assert_eq!(bf.count(), 1);
}

/// 极低误判率不 panic
#[test]
fn new_with_extremely_low_fp_rate() {
    let mut bf = BloomFilter::new(100, 0.0001);
    bf.insert(b"rare_fp");
    assert!(bf.might_contain(b"rare_fp"));
}

/// 极高误判率不 panic
#[test]
fn new_with_high_fp_rate() {
    let mut bf = BloomFilter::new(100, 0.5);
    bf.insert(b"high_fp");
    assert!(bf.might_contain(b"high_fp"));
}

/// fp_rate 被 clamp 到 [0.0001, 0.5]
#[test]
fn fp_rate_clamped_to_valid_range() {
    // 超出范围的值不应 panic，应被 clamp
    let bf1 = BloomFilter::new(100, 0.0); // 低于下限
    let bf2 = BloomFilter::new(100, 1.0); // 高于上限
    // 只要不 panic 且能正常工作即可
    assert!(bf1.num_bits() > 0);
    assert!(bf2.num_bits() > 0);
}

// ────────────────────── estimated_fp_rate ──────────────────────

/// 空 filter estimated_fp_rate 为 0
#[test]
fn estimated_fp_rate_zero_when_empty() {
    let bf = BloomFilter::new(100, 0.01);
    assert!((bf.estimated_fp_rate() - 0.0).abs() < 1e-9);
}

/// 插入元素后 estimated_fp_rate > 0
#[test]
fn estimated_fp_rate_positive_after_insert() {
    let mut bf = BloomFilter::new(100, 0.01);
    for i in 0..50 {
        bf.insert(format!("est_{:03}", i).as_bytes());
    }
    let rate = bf.estimated_fp_rate();
    assert!(rate > 0.0, "插入后 estimated_fp_rate 应 > 0");
    assert!(rate < 1.0, "estimated_fp_rate 应 < 1");
}

// ────────────────────── memory_usage ──────────────────────

/// memory_usage 返回正值
#[test]
fn memory_usage_positive() {
    let bf = BloomFilter::new(100, 0.01);
    let usage = bf.memory_usage();
    assert!(usage > 0, "memory_usage 应 > 0");
    assert!(usage >= bf.num_bits() as usize / 8, "至少包含位数组大小");
}

// ────────────────────── FieldBloomFilters ──────────────────────

/// FieldBloomFilters 基本操作
#[test]
fn field_bloom_filters_basic_operations() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "Alice", 100);
    fbf.insert("name", "Bob", 100);
    fbf.insert("city", "NYC", 100);

    assert!(fbf.might_contain("name", "Alice"));
    assert!(fbf.might_contain("name", "Bob"));
    assert!(fbf.might_contain("city", "NYC"));
    assert!(fbf.has_field("name"));
    assert!(fbf.has_field("city"));
}

/// FieldBloomFilters 未插入的字段保守返回 true
#[test]
fn field_bloom_filters_unknown_field_returns_true() {
    let fbf = FieldBloomFilters::new();
    // 无 filter → 保守返回 true（不遗漏数据）
    assert!(fbf.might_contain("unknown", "anything"));
}

/// FieldBloomFilters 未插入的值可能有假阳性但无假阴性
#[test]
fn field_bloom_filters_no_false_negatives() {
    let mut fbf = FieldBloomFilters::new();
    for i in 0..50 {
        fbf.insert("field", &format!("val_{:03}", i), 100);
    }
    for i in 0..50 {
        assert!(
            fbf.might_contain("field", &format!("val_{:03}", i)),
            "零假阴性：val_{} 应可查",
            i
        );
    }
}

/// FieldBloomFilters fields() 返回所有字段名
#[test]
fn field_bloom_filters_fields_list() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("a", "1", 10);
    fbf.insert("b", "2", 10);
    fbf.insert("c", "3", 10);

    let fields = fbf.fields();
    assert_eq!(fields.len(), 3);
}

/// FieldBloomFilters memory_usage 汇总
#[test]
fn field_bloom_filters_memory_usage() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("a", "1", 100);
    fbf.insert("b", "2", 100);
    let usage = fbf.memory_usage();
    assert!(usage > 0);
}

// ────────────────────── Murmur3 哈希不变量 ──────────────────────

/// 相同输入产生相同哈希
#[test]
fn murmur3_deterministic() {
    use pks_db::storage::bloom::murmur3_64;
    let h1 = murmur3_64(b"test", 0);
    let h2 = murmur3_64(b"test", 0);
    assert_eq!(h1, h2, "相同输入+种子应产生相同哈希");
}

/// 不同种子产生不同哈希（大概率）
#[test]
fn murmur3_different_seed_different_hash() {
    use pks_db::storage::bloom::murmur3_64;
    let h1 = murmur3_64(b"test", 0);
    let h2 = murmur3_64(b"test", 42);
    assert_ne!(h1, h2, "不同种子应产生不同哈希");
}

/// 空输入不 panic
#[test]
fn murmur3_empty_input_no_panic() {
    use pks_db::storage::bloom::murmur3_64;
    let _ = murmur3_64(b"", 0);
}

/// 尾部处理：1-15 字节各长度不 panic
#[test]
fn murmur3_all_tail_lengths_no_panic() {
    use pks_db::storage::bloom::murmur3_64;
    for len in 1..=15 {
        let data = vec![0xABu8; len];
        let _ = murmur3_64(&data, 0);
    }
}

/// 尾部处理：16 字节倍数 + 各种尾部组合
#[test]
fn murmur3_block_plus_tail_no_panic() {
    use pks_db::storage::bloom::murmur3_64;
    for total_len in 16..=64 {
        let data = vec![0xCDu8; total_len];
        let _ = murmur3_64(&data, 0x1234);
    }
}
