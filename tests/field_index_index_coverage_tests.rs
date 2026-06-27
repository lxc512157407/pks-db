//! storage/field_index/index.rs 覆盖率驱动测试
//!
//! 测试目标：FieldIndex — 封存 Region 内字段倒排索引
//! 铁律 16/17：集成测试放 tests/；AAA 三段式 + 精确断言

use pks_db::storage::field_index::FieldIndex;

// ========================================================================
// new() 构造
// ========================================================================

/// new() 设置 region_id，索引为空
#[test]
fn field_index_new_sets_region_id() {
    let fi = FieldIndex::new(42);
    assert_eq!(fi.region_id, 42);
    assert!(fi.indexed_fields().is_empty());
    assert_eq!(fi.memory_usage(), 0);
}

// ========================================================================
// add_record + get_eq
// ========================================================================

/// 添加一条记录后等值查询命中
#[test]
fn add_record_then_get_eq_hit() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);

    let bm = fi.get_eq("status", "active").expect("应命中");
    assert!(bm.get(0));
    assert!(!bm.get(1));
    assert_eq!(fi.memory_usage(), 8); // 1 word * 8 bytes
}

/// 同一 field+value 多次添加 → 聚合到同一 Bitmap
#[test]
fn add_record_same_field_value_aggregates() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("status", "active", 5);
    fi.add_record("status", "active", 10);

    let bm = fi.get_eq("status", "active").expect("应命中");
    assert!(bm.get(0));
    assert!(bm.get(5));
    assert!(bm.get(10));
    // count 由 Bitmap 内部统计
    assert!(!bm.get(1));
    assert!(!bm.get(6));
}

/// 同一字段不同值
#[test]
fn add_record_same_field_different_values() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("status", "inactive", 1);

    let active = fi.get_eq("status", "active").expect("active 应存在");
    assert!(active.get(0));
    assert!(!active.get(1));

    let inactive = fi.get_eq("status", "inactive").expect("inactive 应存在");
    assert!(inactive.get(1));
    assert!(!inactive.get(0));
}

/// 不同字段
#[test]
fn add_record_different_fields() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("category", "electronics", 0);

    assert!(fi.get_eq("status", "active").is_some());
    assert!(fi.get_eq("category", "electronics").is_some());
}

/// get_eq 不存在的字段返回 None
#[test]
fn get_eq_nonexistent_field_returns_none() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);

    assert!(fi.get_eq("nonexistent", "active").is_none());
}

/// get_eq 不存在的值返回 None
#[test]
fn get_eq_nonexistent_value_returns_none() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);

    assert!(fi.get_eq("status", "inactive").is_none());
}

// ========================================================================
// get_ne — 不等值查询
// ========================================================================

/// get_ne 存在值 → 返回 not(bm)
#[test]
fn get_ne_existing_value_returns_not() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("status", "active", 2);
    // 共 5 条记录 (0..5)
    let max_records = 5;

    let ne = fi.get_ne("status", "active", max_records);
    // 应包含除 0 和 2 以外的所有位
    assert!(!ne.get(0), "active=0 不应在 NE 中");
    assert!(ne.get(1), "位 1 应在 NE 中");
    assert!(!ne.get(2), "active=2 不应在 NE 中");
    assert!(ne.get(3), "位 3 应在 NE 中");
    assert!(ne.get(4), "位 4 应在 NE 中");
    assert!(!ne.get(5), "超范围不应置位");
}

/// get_ne 不存在值 → 全 1 位图（None 分支）
#[test]
fn get_ne_nonexistent_value_returns_all_ones() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    let max_records = 5;

    let ne = fi.get_ne("status", "inactive", max_records);
    // 所有 0..5 位都应为 1
    for i in 0..5 {
        assert!(ne.get(i), "位 {} 应在 all-ones 中", i);
    }
    assert!(!ne.get(5), "超范围位不应置位");
}

/// get_ne 不存在字段 → 全 1（get_eq 返回 None 分支）
#[test]
fn get_ne_nonexistent_field_returns_all_ones() {
    let fi = FieldIndex::new(1);
    let max_records = 3;
    let ne = fi.get_ne("nonexistent", "val", max_records);
    for i in 0..3 {
        assert!(ne.get(i));
    }
    assert!(!ne.get(3));
}

// ========================================================================
// indexed_fields
// ========================================================================

/// indexed_fields 返回所有索引字段名
#[test]
fn indexed_fields_returns_field_names() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("category", "electronics", 0);
    fi.add_record("priority", "high", 0);

    let mut fields = fi.indexed_fields();
    fields.sort();
    assert_eq!(fields, vec!["category", "priority", "status"]);
}

/// 空 FieldIndex indexed_fields 为空
#[test]
fn indexed_fields_empty() {
    let fi = FieldIndex::new(1);
    assert!(fi.indexed_fields().is_empty());
}

// ========================================================================
// values_for_field
// ========================================================================

/// values_for_field 返回某字段所有值
#[test]
fn values_for_field_returns_all_values() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("status", "active", 0);
    fi.add_record("status", "inactive", 1);
    fi.add_record("status", "pending", 2);

    let mut values = fi.values_for_field("status");
    values.sort();
    assert_eq!(values, vec!["active", "inactive", "pending"]);
}

/// values_for_field 不存在的字段返回空
#[test]
fn values_for_field_nonexistent_returns_empty() {
    let fi = FieldIndex::new(1);
    assert!(fi.values_for_field("nonexistent").is_empty());
}

// ========================================================================
// memory_usage
// ========================================================================

/// memory_usage 空索引 = 0
#[test]
fn memory_usage_empty_is_zero() {
    assert_eq!(FieldIndex::new(1).memory_usage(), 0);
}

/// memory_usage 随记录增加
#[test]
fn memory_usage_grows_with_records() {
    let mut fi = FieldIndex::new(1);
    assert_eq!(fi.memory_usage(), 0);

    fi.add_record("f", "v", 0); // bit 0 → 1 word → 8 bytes
    assert_eq!(fi.memory_usage(), 8);

    fi.add_record("f", "v", 63); // same word → still 8
    assert_eq!(fi.memory_usage(), 8);

    fi.add_record("f", "v", 64); // new word → 16 bytes
    assert_eq!(fi.memory_usage(), 16);
}

// ========================================================================
// serde roundtrip
// ========================================================================

/// 全字段 serde 往返
#[test]
fn field_index_serde_roundtrip() {
    let mut original = FieldIndex::new(10);
    original.add_record("status", "active", 0);
    original.add_record("status", "inactive", 1);
    original.add_record("category", "electronics", 5);

    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: FieldIndex = serde_json::from_value(json).expect("反序列化失败");

    assert_eq!(restored.region_id, 10);
    assert!(restored.get_eq("status", "active").is_some());
    assert!(restored.get_eq("status", "inactive").is_some());
    assert!(restored.get_eq("category", "electronics").is_some());
}

/// 空 FieldIndex serde 往返
#[test]
fn field_index_serde_empty_roundtrip() {
    let original = FieldIndex::new(7);
    let json = serde_json::to_value(&original).expect("序列化失败");
    let restored: FieldIndex = serde_json::from_value(json).expect("反序列化失败");
    assert_eq!(restored.region_id, 7);
    assert!(restored.indexed_fields().is_empty());
}

// ========================================================================
// Clone
// ========================================================================

/// Clone 独立副本
#[test]
fn field_index_clone_independent() {
    let mut original = FieldIndex::new(1);
    original.add_record("f", "v", 0);

    let cloned = original.clone();
    assert_eq!(cloned.region_id, 1);
    assert!(cloned.get_eq("f", "v").is_some());

    // 修改原对象不影响 clone
    original.add_record("f", "v2", 10);
    assert!(
        cloned.get_eq("f", "v2").is_none(),
        "clone 不受原对象变更影响"
    );
}

// ========================================================================
// Debug
// ========================================================================

/// Debug 不 panic
#[test]
fn field_index_debug_does_not_panic() {
    let mut fi = FieldIndex::new(1);
    fi.add_record("f", "v", 0);
    let s = format!("{:?}", fi);
    assert!(!s.is_empty());
}
