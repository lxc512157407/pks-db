use pks_db::storage::secondary_index::{
    EqualityIndex, GlobalSecondaryIndex, OrderedFloat, RangeIndex,
};
use pks_db::storage::secondary_index::RecordPtr;

fn make_ptr(region_id: u16, offset: u64) -> RecordPtr {
    ((region_id as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

// ── EqualityIndex 测试 ──────────────────────────────────────────

#[test]
fn test_equality_index_basic() {
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 100));
    idx.insert("status", "active", make_ptr(0, 200));
    idx.insert("status", "inactive", make_ptr(0, 300));
    idx.insert("category", "electronics", make_ptr(0, 100));

    let active_ptrs = idx.lookup("status", "active");
    assert_eq!(active_ptrs.len(), 2);
    assert_eq!(active_ptrs[0], make_ptr(0, 100));
    assert_eq!(active_ptrs[1], make_ptr(0, 200));

    let inactive_ptrs = idx.lookup("status", "inactive");
    assert_eq!(inactive_ptrs.len(), 1);

    let missing = idx.lookup("status", "banned");
    assert!(missing.is_empty());
}

#[test]
fn test_equality_index_cross_region() {
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 100));
    idx.insert("status", "active", make_ptr(1, 50));
    idx.insert("status", "active", make_ptr(2, 200));

    let active_ptrs = idx.lookup("status", "active");
    assert_eq!(active_ptrs.len(), 3);

    // 验证来自不同 region
    let rids: Vec<u16> = active_ptrs.iter().map(|p| (*p >> 48) as u16).collect();
    assert!(rids.contains(&0));
    assert!(rids.contains(&1));
    assert!(rids.contains(&2));
}

#[test]
fn test_equality_index_remove_region() {
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 100));
    idx.insert("status", "active", make_ptr(1, 50));
    idx.insert("status", "inactive", make_ptr(0, 200));

    idx.remove_region(0);

    let active = idx.lookup("status", "active");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0], make_ptr(1, 50));

    // region 0 的 inactive 也被删除
    let inactive = idx.lookup("status", "inactive");
    assert!(inactive.is_empty());
}

#[test]
fn test_equality_index_has_field() {
    let mut idx = EqualityIndex::new();
    idx.insert("name", "alice", make_ptr(0, 0));

    assert!(idx.has_field("name"));
    assert!(!idx.has_field("age"));
}

#[test]
fn test_equality_index_fields() {
    let mut idx = EqualityIndex::new();
    idx.insert("a", "1", make_ptr(0, 0));
    idx.insert("b", "2", make_ptr(0, 1));
    idx.insert("c", "3", make_ptr(0, 2));

    let fields = idx.fields();
    assert_eq!(fields.len(), 3);
}

#[test]
fn test_equality_index_total_entries() {
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", make_ptr(0, 0));
    idx.insert("status", "active", make_ptr(0, 1));
    idx.insert("status", "inactive", make_ptr(0, 2));
    idx.insert("category", "books", make_ptr(0, 0));

    assert_eq!(idx.total_entries(), 4);
}

// ── RangeIndex 测试 ─────────────────────────────────────────────

#[test]
fn test_range_index_basic() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, make_ptr(0, 0));
    idx.insert("age", 30.0, make_ptr(0, 1));
    idx.insert("age", 35.0, make_ptr(0, 2));
    idx.insert("age", 40.0, make_ptr(0, 3));

    // age ∈ [28, 36] → 30, 35
    let result = idx.lookup_range("age", 28.0, 36.0);
    assert_eq!(result.len(), 2);
}

#[test]
fn test_range_index_gt() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 80.0, make_ptr(0, 0));
    idx.insert("score", 90.0, make_ptr(0, 1));
    idx.insert("score", 95.0, make_ptr(0, 2));

    let result = idx.lookup_gt("score", 85.0);
    assert_eq!(result.len(), 2); // 90, 95
}

#[test]
fn test_range_index_gte() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 80.0, make_ptr(0, 0));
    idx.insert("score", 90.0, make_ptr(0, 1));

    let result = idx.lookup_gte("score", 90.0);
    assert_eq!(result.len(), 1); // 90
}

#[test]
fn test_range_index_lt() {
    let mut idx = RangeIndex::new();
    idx.insert("price", 10.0, make_ptr(0, 0));
    idx.insert("price", 20.0, make_ptr(0, 1));
    idx.insert("price", 30.0, make_ptr(0, 2));

    let result = idx.lookup_lt("price", 25.0);
    assert_eq!(result.len(), 2); // 10, 20
}

#[test]
fn test_range_index_lte() {
    let mut idx = RangeIndex::new();
    idx.insert("price", 10.0, make_ptr(0, 0));
    idx.insert("price", 20.0, make_ptr(0, 1));

    let result = idx.lookup_lte("price", 20.0);
    assert_eq!(result.len(), 2); // 10, 20
}

#[test]
fn test_range_index_cross_region() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, make_ptr(0, 100));
    idx.insert("age", 30.0, make_ptr(1, 50));
    idx.insert("age", 35.0, make_ptr(2, 200));

    let result = idx.lookup_range("age", 20.0, 40.0);
    assert_eq!(result.len(), 3);
}

#[test]
fn test_range_index_remove_region() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, make_ptr(0, 100));
    idx.insert("age", 30.0, make_ptr(1, 50));
    idx.insert("age", 35.0, make_ptr(0, 200));

    idx.remove_region(0);

    let result = idx.lookup_range("age", 0.0, 100.0);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0], make_ptr(1, 50));
}

#[test]
fn test_range_index_no_field() {
    let idx = RangeIndex::new();
    let result = idx.lookup_range("nonexistent", 0.0, 100.0);
    assert!(result.is_empty());
}

// ── OrderedFloat 测试 ───────────────────────────────────────────

#[test]
fn test_ordered_float_ordering() {
    let a = OrderedFloat(1.0);
    let b = OrderedFloat(2.0);
    let c = OrderedFloat(1.0);

    assert!(a < b);
    assert!(a == c);
    assert!(b > a);
}

#[test]
fn test_ordered_float_nan() {
    let a = OrderedFloat(f64::NAN);
    let b = OrderedFloat(1.0);
    let c = OrderedFloat(f64::NAN);
    // NaN == NaN（自反性）
    assert_eq!(a, c);
    // NaN != normal（IEEE 754 语义）
    assert_ne!(a, b);
    // NaN < normal（NaN 排在最前面）
    assert!(a < b);
    assert!(b > a);
}

// ── GlobalSecondaryIndex 测试 ───────────────────────────────────

#[test]
fn test_global_index_build_and_query() {
    let mut gsi = GlobalSecondaryIndex::new();

    let records = vec![
        ("status".into(), "active".into(), None, make_ptr(0, 0)),
        ("status".into(), "active".into(), None, make_ptr(0, 1)),
        ("status".into(), "inactive".into(), None, make_ptr(0, 2)),
        ("age".into(), "25".into(), Some(25.0), make_ptr(0, 0)),
        ("age".into(), "30".into(), Some(30.0), make_ptr(0, 1)),
        ("age".into(), "35".into(), Some(35.0), make_ptr(0, 2)),
    ];

    gsi.build_from_records(records);

    // 等值查询
    let active = gsi.equality.lookup("status", "active");
    assert_eq!(active.len(), 2);

    // 范围查询
    let age_range = gsi.range.lookup_range("age", 28.0, 32.0);
    assert_eq!(age_range.len(), 1); // 30
}

#[test]
fn test_global_index_remove_region() {
    let mut gsi = GlobalSecondaryIndex::new();

    gsi.build_from_records(vec![
        ("status".into(), "active".into(), None, make_ptr(0, 0)),
        ("status".into(), "active".into(), None, make_ptr(1, 0)),
        ("age".into(), "25".into(), Some(25.0), make_ptr(0, 0)),
        ("age".into(), "30".into(), Some(30.0), make_ptr(1, 0)),
    ]);

    gsi.remove_region(0);

    let active = gsi.equality.lookup("status", "active");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0], make_ptr(1, 0));

    let age_range = gsi.range.lookup_range("age", 0.0, 100.0);
    assert_eq!(age_range.len(), 1);
    assert_eq!(age_range[0], make_ptr(1, 0));
}

#[test]
fn test_global_index_memory_usage() {
    let mut gsi = GlobalSecondaryIndex::new();
    for i in 0..100 {
        gsi.build_from_records(vec![(
            "field".into(),
            format!("val_{}", i),
            Some(i as f64),
            make_ptr(0, i),
        )]);
    }
    let usage = gsi.memory_usage();
    assert!(usage > 0);
    // 100 entries * (8 + 32) = 4000 bytes (粗估)
    assert!(usage >= 4000);
}

#[test]
fn test_global_index_default() {
    let gsi = GlobalSecondaryIndex::new();
    assert_eq!(gsi.total_entries(), 0);
    assert_eq!(gsi.memory_usage(), 0);
}
