use pks_db::storage::quotient_filter::QuotientFilter;

#[test]
fn test_basic_insert_contains() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"hello");
    qf.insert(b"world");
    assert!(qf.contains(b"hello"));
    assert!(qf.contains(b"world"));
    assert!(!qf.contains(b"missing"));
}

#[test]
fn test_with_capacity() {
    let qf = QuotientFilter::with_capacity(1000);
    assert!(qf.capacity() >= 1000);
}

#[test]
fn test_delete() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"item1");
    assert!(qf.contains(b"item1"));
    assert!(qf.delete(b"item1"));
    assert!(!qf.contains(b"item1"));
}

#[test]
fn test_delete_nonexistent() {
    let mut qf = QuotientFilter::new(8, 8);
    assert!(!qf.delete(b"nope"));
}

#[test]
fn test_count() {
    let mut qf = QuotientFilter::new(8, 8);
    assert_eq!(qf.count(), 0);
    qf.insert(b"a");
    qf.insert(b"b");
    qf.insert(b"c");
    assert_eq!(qf.count(), 3);
}

#[test]
fn test_load_factor() {
    let mut qf = QuotientFilter::new(8, 8); // 256 slots
    for i in 0..100u32 {
        qf.insert(&i.to_le_bytes());
    }
    assert!(qf.load_factor() > 0.3);
    assert!(qf.load_factor() < 0.5);
}

#[test]
fn test_false_positive_rate() {
    let qf = QuotientFilter::new(8, 8);
    assert_eq!(qf.false_positive_rate(), 0.0);
}

#[test]
fn test_expansion() {
    let mut qf = QuotientFilter::new(4, 8); // 16 slots
    for i in 0..50u32 {
        qf.insert(&i.to_le_bytes());
    }
    // 应该已经扩容
    assert!(qf.capacity() > 16);
    // 所有元素应该还能查到
    for i in 0..50u32 {
        assert!(qf.contains(&i.to_le_bytes()), "element {} not found after expansion", i);
    }
}

#[test]
fn test_numeric_keys() {
    let mut qf = QuotientFilter::new(8, 8);
    for i in 0..100u64 {
        qf.insert(&i.to_le_bytes());
    }
    for i in 0..100u64 {
        assert!(qf.contains(&i.to_le_bytes()));
    }
    // 大概率不存在
    let mut false_positives = 0;
    for i in 100..200u64 {
        if qf.contains(&i.to_le_bytes()) {
            false_positives += 1;
        }
    }
    // 假阳性率应该很低
    assert!(false_positives < 20, "too many false positives: {}", false_positives);
}

#[test]
fn test_insert_delete_reinsert() {
    let mut qf = QuotientFilter::new(8, 8);
    qf.insert(b"key");
    assert!(qf.contains(b"key"));
    qf.delete(b"key");
    assert!(!qf.contains(b"key"));
    qf.insert(b"key");
    assert!(qf.contains(b"key"));
}

#[test]
fn test_capacity() {
    let qf = QuotientFilter::new(10, 8);
    assert_eq!(qf.capacity(), 1024);
}

#[test]
fn test_empty_contains() {
    let qf = QuotientFilter::new(8, 8);
    assert!(!qf.contains(b"nothing"));
}

#[test]
fn test_string_keys() {
    let mut qf = QuotientFilter::new(8, 8);
    let keys = vec!["alpha", "beta", "gamma", "delta", "epsilon"];
    for key in &keys {
        qf.insert(key.as_bytes());
    }
    for key in &keys {
        assert!(qf.contains(key.as_bytes()));
    }
    assert!(!qf.contains(b"zeta"));
}
