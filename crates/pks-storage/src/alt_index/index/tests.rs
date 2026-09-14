/// ALT-Index 单元测试
use super::*;

#[test]
fn test_alt_index_insert_and_lookup() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    for i in 0..50i64 {
        idx.insert(i, (i * 3) as usize);
    }
    idx.build();
    assert_eq!(idx.lookup(10), Some(30));
    assert_eq!(idx.lookup(49), Some(147));
    assert_eq!(idx.lookup(50), None);
}

#[test]
fn test_alt_index_auto_build() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(1, 100);
    idx.insert(2, 200);
    idx.insert(3, 300);
    // 3 < 阈值 max(3/8, 16)=16 → 不触发重建，仍 dirty
    assert!(idx.data.dirty, "3 条 < 阈值 16，应保持 dirty" );
    assert_eq!(idx.lookup(2), Some(200), "dirty 下走 BTreeMap 兜底" );
    // 攒到 16+ 条触发自动重建
    for i in 4..20i64 {
        idx.insert(i, i as usize * 100);
    }
    idx.lookup(1); // 触发 lookup 内的 auto build
    assert!(!idx.data.dirty, "20 条 >= 阈值，lookup 后应自动重建" );
}

#[test]
fn test_alt_index_range_query() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    for i in 0..20i64 {
        idx.insert(i, i as usize);
    }
    idx.build();
    let results = idx.range_query(5, 10);
    assert_eq!(results.len(), 6);
    assert_eq!(results[0], (5, 5));
    assert_eq!(results[5], (10, 10));
}

#[test]
fn test_alt_index_remove() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(1, 10);
    idx.insert(2, 20);
    idx.build();
    assert!(idx.remove(1));
    assert_eq!(idx.lookup(1), None);
    assert_eq!(idx.lookup(2), Some(20));
}

#[test]
fn test_alt_index_stats() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    for i in 0..100i64 {
        idx.insert(i, i as usize);
    }
    idx.build();
    idx.lookup(10);
    idx.lookup(20);
    idx.lookup(50);
    let stats = idx.stats();
    assert_eq!(stats.num_keys, 100);
    assert!(stats.num_segments >= 1);
}

#[test]
fn test_alt_index_large_dataset() {
    let mut idx = AltIndex::new(AltIndexConfig {
        max_error: 16,
        use_art_fallback: true,
    });
    for i in 0..1000i64 {
        idx.insert(i, (i * 7) as usize);
    }
    idx.build();
    for i in (0..1000).step_by(50) {
        assert_eq!(idx.lookup(i), Some((i * 7) as usize));
    }
    assert_eq!(idx.lookup(1000), None);
}

#[test]
fn test_alt_index_sparse_keys() {
    let mut idx = AltIndex::new(AltIndexConfig {
        max_error: 64,
        use_art_fallback: true,
    });
    let keys = [1, 100, 1000, 10000, 100000];
    for &k in &keys {
        idx.insert(k, k as usize * 2);
    }
    idx.build();
    for &k in &keys {
        assert_eq!(idx.lookup(k), Some(k as usize * 2));
    }
    assert_eq!(idx.lookup(50), None);
}

#[test]
fn test_alt_index_negative_keys() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(-100, 1);
    idx.insert(-50, 2);
    idx.insert(0, 3);
    idx.insert(50, 4);
    idx.build();
    assert_eq!(idx.lookup(-100), Some(1));
    assert_eq!(idx.lookup(-50), Some(2));
    assert_eq!(idx.lookup(0), Some(3));
    assert_eq!(idx.lookup(50), Some(4));
}

#[test]
fn test_alt_index_update_value() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    idx.insert(5, 100);
    idx.build();
    assert_eq!(idx.lookup(5), Some(100));
    idx.insert(5, 200);
    assert_eq!(idx.lookup(5), Some(200));
}

#[test]
fn test_alt_index_empty_lookup() {
    let mut idx = AltIndex::new(AltIndexConfig::default());
    assert_eq!(idx.lookup(1), None);
    assert!(idx.is_empty());
}
