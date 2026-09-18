//! secondary_index 三件套单元测试（plan41.1 P0 批次C：equality/global/range 零内嵌测试清偿）。
//!
//! 覆盖：等值索引正反排联动（insert/lookup/remove_ptr 空桶清理）、region GC
//! 编码（ptr 高 16 位）、RangeIndex 边界语义（gt/gte/lt/lte 开闭区间）、
//! GSI 组合面（build_from_records 双索引落位/初始化标记生命周期/drop 清空）。

use super::equality::EqualityIndex;
use super::global::GlobalSecondaryIndex;
use super::range::RangeIndex;
use super::types::RecordPtr;

/// 构造编码了 region 的 RecordPtr（高 16 位 region，低 48 位 offset）
fn ptr(region: u16, offset: u64) -> RecordPtr {
    ((region as u64) << 48) | (offset & 0x0000_FFFF_FFFF_FFFF)
}

fn ptr_region(p: RecordPtr) -> u16 {
    (p >> 48) as u16
}

// ===== EqualityIndex =====

#[test]
fn equality_insert_lookup_basic() {
    let mut idx = EqualityIndex::new();
    idx.insert("status", "active", ptr(1, 1));
    idx.insert("status", "active", ptr(1, 2));
    idx.insert("status", "inactive", ptr(1, 3));
    idx.insert("dept", "eng", ptr(1, 4));

    assert_eq!(idx.lookup("status", "active"), &[ptr(1, 1), ptr(1, 2)]);
    assert_eq!(idx.lookup("status", "inactive"), &[ptr(1, 3)]);
    assert_eq!(idx.lookup("dept", "eng"), &[ptr(1, 4)]);
    // 缺 field / 缺 value → 空 slice
    assert!(idx.lookup("missing", "x").is_empty());
    assert!(idx.lookup("status", "missing").is_empty());
}

#[test]
fn equality_remove_ptr_cleans_reverse_and_empty_buckets() {
    let mut idx = EqualityIndex::new();
    idx.insert("a", "x", ptr(1, 1));
    idx.insert("a", "y", ptr(1, 1)); // 同 ptr 两字段
    idx.insert("a", "x", ptr(1, 2)); // 同值另一 ptr

    idx.remove_ptr(ptr(1, 1));
    // ptr(1,1) 的两个 (field,value) 条目全清，x 还剩 ptr(1,2)
    assert_eq!(idx.lookup("a", "x"), &[ptr(1, 2)]);
    assert!(idx.lookup("a", "y").is_empty());
    assert!(idx.has_field("a"));

    // 清掉最后一个 ptr → 值桶与字段桶都回收
    idx.remove_ptr(ptr(1, 2));
    assert!(idx.lookup("a", "x").is_empty());
    assert!(!idx.has_field("a"), "空字段桶必须回收（铁律 9 一致性）");
    assert_eq!(idx.total_entries(), 0);

    // 不存在的 ptr：无操作不 panic
    idx.remove_ptr(ptr(9, 9));
}

#[test]
fn equality_remove_region_keeps_other_regions() {
    let mut idx = EqualityIndex::new();
    idx.insert("f", "v", ptr(1, 1));
    idx.insert("f", "v", ptr(2, 2));
    idx.insert("g", "w", ptr(1, 3));

    idx.remove_region(1);
    assert_eq!(idx.lookup("f", "v"), &[ptr(2, 2)]);
    assert!(idx.lookup("g", "w").is_empty());
    assert!(idx.has_field("f"));
    assert!(!idx.has_field("g"), "region 清空后字段桶回收");
    // 反排同步：残留 ptr 可正常 remove
    idx.remove_ptr(ptr(2, 2));
    assert_eq!(idx.total_entries(), 0);
}

#[test]
fn equality_meta_methods_and_clone() {
    let mut idx = EqualityIndex::new();
    idx.insert("a", "x", ptr(1, 1));
    idx.insert("a", "y", ptr(1, 2));
    idx.insert("b", "z", ptr(1, 3));
    assert!(idx.has_field("a") && idx.has_field("b"));
    assert!(!idx.has_field("c"));
    let mut fields = idx.fields();
    fields.sort_unstable();
    assert_eq!(fields, vec!["a", "b"]);
    assert_eq!(idx.total_entries(), 3);

    let cloned = idx.clone();
    assert_eq!(cloned.total_entries(), 3);
    assert_eq!(cloned.lookup("a", "x"), &[ptr(1, 1)]);
}

// ===== RangeIndex =====

#[test]
fn range_boundaries_inclusive_exclusive() {
    let mut idx = RangeIndex::new();
    idx.insert("age", 10.0, ptr(1, 1));
    idx.insert("age", 20.0, ptr(1, 2));
    idx.insert("age", 30.0, ptr(1, 3));

    assert_eq!(idx.lookup_gt("age", 20.0), vec![ptr(1, 3)], "gt 严格排除等值");
    assert_eq!(idx.lookup_gte("age", 20.0), vec![ptr(1, 2), ptr(1, 3)]);
    assert_eq!(idx.lookup_lt("age", 20.0), vec![ptr(1, 1)]);
    assert_eq!(idx.lookup_lte("age", 20.0), vec![ptr(1, 1), ptr(1, 2)]);
    assert_eq!(idx.lookup_range("age", 10.0, 20.0), vec![ptr(1, 1), ptr(1, 2)]);
    // 空区间 / 缺字段
    assert!(idx.lookup_range("age", 30.0, 10.0).is_empty());
    assert!(idx.lookup_gt("missing", 0.0).is_empty());
}

#[test]
fn range_remove_ptr_and_region() {
    let mut idx = RangeIndex::new();
    idx.insert("f", 1.0, ptr(1, 1));
    idx.insert("f", 2.0, ptr(1, 2));
    idx.insert("f", 3.0, ptr(2, 3));

    idx.remove_ptr(ptr(1, 2));
    assert_eq!(idx.lookup_range("f", 0.0, 10.0), vec![ptr(1, 1), ptr(2, 3)]);
    idx.remove_region(2);
    assert_eq!(idx.lookup_range("f", 0.0, 10.0), vec![ptr(1, 1)]);
    assert_eq!(idx.total_entries(), 1);
    // 不存在的 ptr/region 无操作
    idx.remove_ptr(ptr(9, 9));
    idx.remove_region(9);
    assert_eq!(idx.total_entries(), 1);
}

// ===== GlobalSecondaryIndex =====

#[test]
fn gsi_build_from_records_dual_index() {
    let mut gsi = GlobalSecondaryIndex::new();
    // (field, str_val, num_val, ptr)：数值字段双索引，纯字符串字段只进 equality
    gsi.build_from_records([
        ("age".to_string(), "30".to_string(), Some(30.0), ptr(1, 1)),
        ("name".to_string(), "alice".to_string(), None, ptr(1, 1)),
    ]);

    assert_eq!(gsi.equality.lookup("name", "alice"), &[ptr(1, 1)]);
    assert_eq!(gsi.equality.lookup("age", "30"), &[ptr(1, 1)]);
    assert_eq!(gsi.range.lookup_gte("age", 30.0), vec![ptr(1, 1)]);
    assert!(gsi.range.lookup_gt("name", 0.0).is_empty(), "num=None 不进 range");
    assert_eq!(gsi.total_entries(), 3); // equality 2 + range 1
    assert_eq!(gsi.memory_usage(), 3 * (8 + 32), "估算 = 条目 × (8+32)");
}

#[test]
fn gsi_remove_ptr_hits_both_indexes() {
    let mut gsi = GlobalSecondaryIndex::new();
    gsi.build_from_records([
        ("age".to_string(), "30".to_string(), Some(30.0), ptr(1, 1)),
        ("age".to_string(), "40".to_string(), Some(40.0), ptr(1, 2)),
    ]);
    gsi.remove_ptr(ptr(1, 1));
    assert!(gsi.equality.lookup("age", "30").is_empty());
    assert!(gsi.range.lookup_gte("age", 45.0).is_empty(), "range 同步清 30 的条目");
    assert_eq!(gsi.range.lookup_gte("age", 40.0), vec![ptr(1, 2)], "40 的条目不受影响");
    assert_eq!(gsi.equality.lookup("age", "40"), &[ptr(1, 2)]);
}

#[test]
fn gsi_table_initialization_lifecycle() {
    let mut gsi = GlobalSecondaryIndex::new();
    assert!(!gsi.is_table_initialized("t"));
    gsi.mark_table_initialized("t");
    assert!(gsi.is_table_initialized("t"));
    // region GC 后手动清除标记（BATCH13-🔴-3 契约）
    gsi.clear_table_initialized("t");
    assert!(!gsi.is_table_initialized("t"));
    assert!(!gsi.is_table_initialized("other"), "按表隔离");
}

#[test]
fn gsi_remove_region_and_clear_all_for_drop() {
    let mut gsi = GlobalSecondaryIndex::new();
    gsi.build_from_records([
        ("f".to_string(), "v".to_string(), Some(1.0), ptr(1, 1)),
        ("f".to_string(), "w".to_string(), Some(2.0), ptr(2, 2)),
    ]);
    gsi.mark_table_initialized("t");

    gsi.remove_region(1);
    assert_eq!(gsi.equality.lookup("f", "v").len(), 0);
    assert_eq!(gsi.range.lookup_gte("f", 0.0), vec![ptr(2, 2)]);

    // DROP TABLE 级联：全空 + 该表标记清除
    gsi.clear_all_for_drop("t");
    assert_eq!(gsi.total_entries(), 0);
    assert!(!gsi.is_table_initialized("t"), "drop 后标记必须清除以允许重建");
}

#[test]
fn ptr_region_encoding_roundtrip() {
    // 编码契约：高 16 位 region 可逆提取（remove_region 的判定依据）
    assert_eq!(ptr_region(ptr(0, 0)), 0);
    assert_eq!(ptr_region(ptr(1, 1)), 1);
    assert_eq!(ptr_region(ptr(65535, u64::MAX & 0xFFFF_FFFF_FFFF)), 65535);
    assert_eq!(ptr(7, 0x1234), (7u64 << 48) | 0x1234);
}
