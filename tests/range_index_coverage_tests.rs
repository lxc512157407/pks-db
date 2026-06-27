//! secondary_index/range.rs 覆盖率测试
//!
//! 覆盖：OrderedFloat 全 trait + RangeIndex 全 11 公开方法

use pks_db::storage::secondary_index::{OrderedFloat, RangeIndex};

type RecordPtr = u64;
fn ptr(id: u64) -> RecordPtr {
    id
}

// ==================== OrderedFloat ====================

#[test]
fn ordered_float_nan_equals_nan() {
    assert_eq!(OrderedFloat(f64::NAN), OrderedFloat(f64::NAN));
}

#[test]
fn ordered_float_nan_not_equal_normal() {
    assert_ne!(OrderedFloat(f64::NAN), OrderedFloat(1.0));
    assert_ne!(OrderedFloat(1.0), OrderedFloat(f64::NAN));
}

#[test]
fn ordered_float_normal_equality() {
    assert_eq!(OrderedFloat(0.0), OrderedFloat(0.0));
    assert_eq!(OrderedFloat(42.5), OrderedFloat(42.5));
    assert_ne!(OrderedFloat(1.0), OrderedFloat(2.0));
}

#[test]
fn ordered_float_negative_zero_equality() {
    // f64: -0.0 == 0.0
    assert_eq!(OrderedFloat(-0.0), OrderedFloat(0.0));
}

#[test]
fn ordered_float_nan_less_than_normal() {
    assert!(OrderedFloat(f64::NAN) < OrderedFloat(-100.0));
    assert!(OrderedFloat(f64::NAN) < OrderedFloat(0.0));
    assert!(OrderedFloat(f64::NAN) < OrderedFloat(f64::INFINITY));
}

#[test]
fn ordered_float_normal_greater_than_nan() {
    assert!(OrderedFloat(0.0) > OrderedFloat(f64::NAN));
}

#[test]
fn ordered_float_nan_eq_nan_for_sort() {
    assert_eq!(
        OrderedFloat(f64::NAN).cmp(&OrderedFloat(f64::NAN)),
        std::cmp::Ordering::Equal
    );
}

#[test]
fn ordered_float_sort_order() {
    let mut vals = [
        OrderedFloat(3.0),
        OrderedFloat(f64::NAN),
        OrderedFloat(1.0),
        OrderedFloat(2.0),
    ];
    vals.sort();
    // NaN 最小
    assert!(vals[0].0.is_nan());
    assert_eq!(vals[1].0, 1.0);
    assert_eq!(vals[2].0, 2.0);
    assert_eq!(vals[3].0, 3.0);
}

#[test]
fn ordered_float_infinity_ordering() {
    assert!(OrderedFloat(f64::NEG_INFINITY) < OrderedFloat(0.0));
    assert!(OrderedFloat(0.0) < OrderedFloat(f64::INFINITY));
}

#[test]
fn ordered_float_clone_and_copy() {
    let a = OrderedFloat(42.0);
    let b = a; // Copy
    let c = a; // Copy
    assert_eq!(a, b);
    assert_eq!(a, c);
}

// ==================== RangeIndex ====================

#[test]
fn range_index_new_is_empty() {
    let idx = RangeIndex::new();
    assert!(idx.fields().is_empty());
    assert_eq!(idx.total_entries(), 0);
}

#[test]
fn range_index_default_equals_new() {
    let a = RangeIndex::default();
    let b = RangeIndex::new();
    assert_eq!(a.fields().len(), b.fields().len());
    assert_eq!(a.total_entries(), b.total_entries());
}

#[test]
fn insert_single_field_single_value() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(100));
    assert_eq!(idx.total_entries(), 1);
    assert!(idx.has_field("age"));
}

#[test]
fn insert_multiple_values_same_field() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 25.0, ptr(3));
    assert_eq!(idx.total_entries(), 3);
    assert_eq!(idx.fields(), vec!["age"]);
}

#[test]
fn insert_multiple_records_same_value() {
    let mut idx = RangeIndex::new();
    idx.insert("score", 100.0, ptr(1));
    idx.insert("score", 100.0, ptr(2));
    idx.insert("score", 100.0, ptr(3));
    assert_eq!(idx.total_entries(), 3);
}

#[test]
fn insert_multiple_fields() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    idx.insert("score", 90.0, ptr(2));
    idx.insert("height", 170.0, ptr(3));
    assert_eq!(idx.total_entries(), 3);
    assert_eq!(idx.fields().len(), 3);
}

// ==================== lookup_range ====================

#[test]
fn lookup_range_empty_index_returns_empty() {
    let idx = RangeIndex::new();
    assert!(idx.lookup_range("age", 0.0, 100.0).is_empty());
}

#[test]
fn lookup_range_missing_field_returns_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    assert!(idx.lookup_range("score", 0.0, 100.0).is_empty());
}

#[test]
fn lookup_range_exact_match() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(100));
    let result = idx.lookup_range("age", 25.0, 25.0);
    assert_eq!(result, vec![ptr(100)]);
}

#[test]
fn lookup_range_within_bounds() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 40.0, ptr(3));
    let result = idx.lookup_range("age", 25.0, 35.0);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&ptr(2)));
}

#[test]
fn lookup_range_boundary_inclusive() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 40.0, ptr(3));
    // [20, 30] 应包含 20 和 30
    let result = idx.lookup_range("age", 20.0, 30.0);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&ptr(1)));
    assert!(result.contains(&ptr(2)));
}

#[test]
fn lookup_range_no_match() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 50.0, ptr(1));
    idx.insert("age", 60.0, ptr(2));
    assert!(idx.lookup_range("age", 0.0, 10.0).is_empty());
}

// ==================== lookup_gt ====================

#[test]
fn lookup_gt_missing_field_returns_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    assert!(idx.lookup_gt("score", 0.0).is_empty());
}

#[test]
fn lookup_gt_strictly_greater() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 40.0, ptr(3));
    // > 20 不应包含 20
    let result = idx.lookup_gt("age", 20.0);
    assert_eq!(result.len(), 2);
    assert!(!result.contains(&ptr(1)));
    assert!(result.contains(&ptr(2)));
    assert!(result.contains(&ptr(3)));
}

#[test]
fn lookup_gt_none_greater() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    assert!(idx.lookup_gt("age", 50.0).is_empty());
}

#[test]
fn lookup_gt_all_greater() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    let result = idx.lookup_gt("age", 10.0);
    assert_eq!(result.len(), 2);
}

// ==================== lookup_gte ====================

#[test]
fn lookup_gte_includes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    // >= 20 应包含 20
    let result = idx.lookup_gte("age", 20.0);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&ptr(1)));
}

#[test]
fn lookup_gte_missing_field_returns_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    assert!(idx.lookup_gte("score", 0.0).is_empty());
}

// ==================== lookup_lt ====================

#[test]
fn lookup_lt_strictly_less() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 40.0, ptr(3));
    // < 30 不应包含 30
    let result = idx.lookup_lt("age", 30.0);
    assert_eq!(result.len(), 1);
    assert!(result.contains(&ptr(1)));
}

#[test]
fn lookup_lt_none_less() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 50.0, ptr(1));
    assert!(idx.lookup_lt("age", 10.0).is_empty());
}

#[test]
fn lookup_lt_all_less() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    let result = idx.lookup_lt("age", 50.0);
    assert_eq!(result.len(), 2);
}

#[test]
fn lookup_lt_missing_field_returns_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    assert!(idx.lookup_lt("score", 100.0).is_empty());
}

// ==================== lookup_lte ====================

#[test]
fn lookup_lte_includes_boundary() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    // <= 30 应包含 30
    let result = idx.lookup_lte("age", 30.0);
    assert_eq!(result.len(), 2);
    assert!(result.contains(&ptr(2)));
}

#[test]
fn lookup_lte_missing_field_returns_empty() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 25.0, ptr(1));
    assert!(idx.lookup_lte("score", 100.0).is_empty());
}

// ==================== remove_ptr ====================

#[test]
fn remove_ptr_matching_pointer() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    idx.insert("age", 30.0, ptr(3)); // same value, different ptr
    assert_eq!(idx.total_entries(), 3);

    idx.remove_ptr(ptr(2));
    assert_eq!(idx.total_entries(), 2);
    // ptr(2) 被移除，ptr(3) 仍保留
    let result = idx.lookup_gte("age", 30.0);
    assert_eq!(result, vec![ptr(3)]);
}

#[test]
fn remove_ptr_last_entry_clears_field() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    assert!(idx.has_field("age"));

    idx.remove_ptr(ptr(1));
    assert!(!idx.has_field("age"));
    assert_eq!(idx.total_entries(), 0);
}

#[test]
fn remove_ptr_nonexistent_no_effect() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.remove_ptr(ptr(999));
    assert_eq!(idx.total_entries(), 1);
}

#[test]
fn remove_ptr_clears_value_entry_but_keeps_field() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("age", 30.0, ptr(2));
    // 移除 ptr(1) → 仍然有 ptr(2) 在另一个值
    idx.remove_ptr(ptr(1));
    assert_eq!(idx.total_entries(), 1);
    assert!(idx.has_field("age"));
}

// ==================== remove_region ====================

#[test]
fn remove_region_matching_region() {
    let mut idx = RangeIndex::new();
    let r0 = 100u64; // region 0, offset 100
    let r1 = (1u64 << 48) | 200; // region 1, offset 200
    idx.insert("age", 20.0, r0);
    idx.insert("age", 30.0, r1);
    assert_eq!(idx.total_entries(), 2);

    idx.remove_region(0);
    assert_eq!(idx.total_entries(), 1);
    // r0 被移除
    let result = idx.lookup_gte("age", 0.0);
    assert_eq!(result, vec![r1]);
}

#[test]
fn remove_region_clears_field_if_empty() {
    let mut idx = RangeIndex::new();
    let r0 = 100u64; // region 0
    idx.insert("age", 20.0, r0);
    idx.remove_region(0);
    assert!(!idx.has_field("age"));
}

#[test]
fn remove_region_nonexistent_no_panic() {
    let mut idx = RangeIndex::new();
    let r0 = 100u64;
    idx.insert("age", 20.0, r0);
    idx.remove_region(99); // 不存在的 region
    assert_eq!(idx.total_entries(), 1);
}

// ==================== has_field ====================

#[test]
fn has_field_existing_returns_true() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    assert!(idx.has_field("age"));
}

#[test]
fn has_field_nonexistent_returns_false() {
    let idx = RangeIndex::new();
    assert!(!idx.has_field("age"));
}

#[test]
fn has_field_after_remove_all_returns_false() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.remove_ptr(ptr(1));
    assert!(!idx.has_field("age"));
}

// ==================== fields ====================

#[test]
fn fields_empty_returns_empty() {
    let idx = RangeIndex::new();
    assert!(idx.fields().is_empty());
}

#[test]
fn fields_after_insert_returns_fields() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 20.0, ptr(1));
    idx.insert("score", 90.0, ptr(2));
    let mut fields = idx.fields();
    fields.sort();
    assert_eq!(fields, vec!["age", "score"]);
}

// ==================== total_entries ====================

#[test]
fn total_entries_empty_returns_zero() {
    let idx = RangeIndex::new();
    assert_eq!(idx.total_entries(), 0);
}

#[test]
fn total_entries_after_insert_accurate() {
    let mut idx = RangeIndex::new();
    idx.insert("a", 1.0, ptr(1));
    idx.insert("a", 2.0, ptr(2));
    idx.insert("b", 3.0, ptr(3));
    assert_eq!(idx.total_entries(), 3);
}

#[test]
fn total_entries_after_remove_decrements() {
    let mut idx = RangeIndex::new();
    idx.insert("a", 1.0, ptr(1));
    idx.insert("a", 2.0, ptr(2));
    assert_eq!(idx.total_entries(), 2);
    idx.remove_ptr(ptr(1));
    assert_eq!(idx.total_entries(), 1);
}

// ==================== 综合 ====================

#[test]
fn full_lifecycle_insert_lookup_remove() {
    let mut idx = RangeIndex::new();

    // 插入
    idx.insert("price", 10.0, ptr(1));
    idx.insert("price", 20.0, ptr(2));
    idx.insert("price", 30.0, ptr(3));
    assert_eq!(idx.total_entries(), 3);

    // 范围查询
    assert_eq!(idx.lookup_range("price", 15.0, 25.0).len(), 1);
    assert_eq!(idx.lookup_gte("price", 20.0).len(), 2);
    assert_eq!(idx.lookup_lt("price", 20.0).len(), 1);

    // 删除
    idx.remove_ptr(ptr(2));
    assert_eq!(idx.total_entries(), 2);
    assert_eq!(idx.lookup_gte("price", 20.0).len(), 1);
}
