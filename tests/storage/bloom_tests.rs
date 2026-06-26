use pks_db::storage::bloom::murmur3_64;
use pks_db::storage::{BloomFilter, FieldBloomFilters};

#[test]
fn test_bloom_basic_insert_and_check() {
    let mut bf = BloomFilter::new(1000, 0.01);
    bf.insert(b"hello");
    bf.insert(b"world");
    bf.insert(b"rust");

    assert!(bf.might_contain(b"hello"));
    assert!(bf.might_contain(b"world"));
    assert!(bf.might_contain(b"rust"));
    assert!(!bf.might_contain(b"missing_key_should_not_exist"));
}

#[test]
fn test_bloom_no_false_negatives() {
    let mut bf = BloomFilter::new(10000, 0.01);
    // 插入 1000 个元素
    for i in 0..1000 {
        bf.insert_str(&format!("key_{}", i));
    }
    // 所有已插入元素必须返回 true（零假阴性）
    for i in 0..1000 {
        assert!(
            bf.might_contain_str(&format!("key_{}", i)),
            "False negative for key_{}!",
            i
        );
    }
}

#[test]
fn test_bloom_false_positive_rate() {
    let mut bf = BloomFilter::new(10000, 0.01);
    for i in 0..10000 {
        bf.insert_str(&format!("item_{}", i));
    }
    // 检查 10000 个不存在的键，统计误判率
    let mut false_positives = 0;
    for i in 0..10000 {
        if bf.might_contain_str(&format!("absent_{}", i)) {
            false_positives += 1;
        }
    }
    let fp_rate = false_positives as f64 / 10000.0;
    // 误判率应 < 5%（允许一定余量）
    assert!(
        fp_rate < 0.05,
        "False positive rate too high: {:.4}",
        fp_rate
    );
}

#[test]
fn test_bloom_empty_filter() {
    let bf = BloomFilter::new(100, 0.01);
    assert_eq!(bf.count(), 0);
    assert!(!bf.might_contain(b"anything"));
    assert_eq!(bf.estimated_fp_rate(), 0.0);
}

#[test]
fn test_bloom_str_methods() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert_str("alice");
    bf.insert_str("bob");

    assert!(bf.might_contain_str("alice"));
    assert!(bf.might_contain_str("bob"));
    assert!(!bf.might_contain_str("charlie"));
}

#[test]
fn test_bloom_serde_roundtrip() {
    let mut bf = BloomFilter::new(100, 0.01);
    bf.insert_str("test");
    bf.insert_str("data");

    let json = serde_json::to_string(&bf).unwrap();
    let restored: BloomFilter = serde_json::from_str(&json).unwrap();

    assert!(restored.might_contain_str("test"));
    assert!(restored.might_contain_str("data"));
    assert!(!restored.might_contain_str("missing"));
    assert_eq!(restored.count(), 2);
}

#[test]
fn test_bloom_memory_usage() {
    let bf = BloomFilter::new(1000, 0.01);
    let usage = bf.memory_usage();
    // 1000 items * ~10 bits = ~1250 bytes + struct overhead
    assert!(usage > 100);
    assert!(usage < 10000);
}

// ── FieldBloomFilters 测试 ──

#[test]
fn test_field_bloom_filters_basic() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("status", "active", 100);
    fbf.insert("status", "inactive", 100);
    fbf.insert("category", "electronics", 100);

    assert!(fbf.might_contain("status", "active"));
    assert!(fbf.might_contain("status", "inactive"));
    assert!(fbf.might_contain("category", "electronics"));
    assert!(!fbf.might_contain("status", "banned"));
    assert!(!fbf.might_contain("category", "food"));
}

#[test]
fn test_field_bloom_filters_missing_field() {
    let fbf = FieldBloomFilters::new();
    // 无此字段 → 保守返回 true
    assert!(fbf.might_contain("nonexistent", "value"));
}

#[test]
fn test_field_bloom_filters_serde() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("name", "alice", 50);
    fbf.insert("name", "bob", 50);

    let json = serde_json::to_string(&fbf).unwrap();
    let restored: FieldBloomFilters = serde_json::from_str(&json).unwrap();

    assert!(restored.might_contain("name", "alice"));
    assert!(restored.might_contain("name", "bob"));
    assert!(!restored.might_contain("name", "charlie"));
}

#[test]
fn test_field_bloom_filters_fields_list() {
    let mut fbf = FieldBloomFilters::new();
    fbf.insert("a", "1", 10);
    fbf.insert("b", "2", 10);
    fbf.insert("c", "3", 10);

    let fields = fbf.fields();
    assert_eq!(fields.len(), 3);
    assert!(fields.contains(&"a"));
    assert!(fields.contains(&"b"));
    assert!(fields.contains(&"c"));
}

// ── Murmur3 哈希测试 ──

#[test]
fn test_murmur3_deterministic() {
    let h1 = murmur3_64(b"hello world", 0);
    let h2 = murmur3_64(b"hello world", 0);
    assert_eq!(h1, h2);
}

#[test]
fn test_murmur3_different_seeds() {
    let h1 = murmur3_64(b"test", 0);
    let h2 = murmur3_64(b"test", 42);
    assert_ne!(h1, h2);
}

#[test]
fn test_murmur3_empty_key() {
    let h = murmur3_64(b"", 0);
    // 空键也应产生有效哈希
    assert_ne!(h, 0);
}
