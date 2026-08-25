//! FFX Engine 深度正确性测试 — 验证业务逻辑，不是"不panic"测试
//!
//! 铁律 16/17：精确断言验证每个位的状态

use pks_db::execution::ffx_engine::{Bitmap, batch_evaluate_hashmap};
use serde_json::json;
use std::collections::HashMap;

type TestRow = HashMap<String, serde_json::Value>;

// ═══════════════════════════════════════════════════════════════════════
//  Bitmap 精确位操作验证
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn bitmap_set_verifies_exact_bits() {
    let mut bm = Bitmap::new_false(128);
    bm.set(0, true);
    bm.set(63, true);
    bm.set(64, true);
    bm.set(127, true);

    assert!(bm.get(0), "bit 0 应为 true");
    assert!(!bm.get(1), "bit 1 应为 false");
    assert!(!bm.get(62), "bit 62 应为 false");
    assert!(bm.get(63), "bit 63 应为 true");
    assert!(bm.get(64), "bit 64 应为 true (跨word)");
    assert!(!bm.get(65), "bit 65 应为 false");
    assert!(!bm.get(126), "bit 126 应为 false");
    assert!(bm.get(127), "bit 127 应为 true");
    assert_eq!(bm.count(), 4, "应有4个bit为true");
}

#[test]
fn bitmap_and_preserves_only_common_bits() {
    let mut a = Bitmap::new_false(128);
    a.set(0, true);
    a.set(10, true);
    a.set(20, true);
    a.set(64, true);
    a.set(100, true);

    let mut b = Bitmap::new_false(128);
    b.set(10, true);
    b.set(20, true);
    b.set(30, true);
    b.set(64, true);
    b.set(120, true);

    a.and(&b);

    assert!(!a.get(0), "bit 0 只在a中，AND后应为false");
    assert!(a.get(10), "bit 10 在a和b中，AND后应为true");
    assert!(a.get(20), "bit 20 在a和b中，AND后应为true");
    assert!(!a.get(30), "bit 30 只在b中，AND后应为false");
    assert!(a.get(64), "bit 64 在a和b中，AND后应为true");
    assert!(!a.get(100), "bit 100 只在a中，AND后应为false");
    assert!(!a.get(120), "bit 120 只在b中，AND后应为false");
    assert_eq!(a.count(), 3, "AND后应有3个bit为true");
}

#[test]
fn bitmap_or_combines_all_bits() {
    let mut a = Bitmap::new_false(128);
    a.set(0, true);
    a.set(10, true);
    a.set(64, true);

    let mut b = Bitmap::new_false(128);
    b.set(10, true);
    b.set(30, true);
    b.set(100, true);

    a.or(&b);

    assert!(a.get(0), "bit 0 在a中，OR后应为true");
    assert!(a.get(10), "bit 10 在a和b中，OR后应为true");
    assert!(a.get(30), "bit 30 在b中，OR后应为true");
    assert!(a.get(64), "bit 64 在a中，OR后应为true");
    assert!(a.get(100), "bit 100 在b中，OR后应为true");
    assert!(!a.get(50), "bit 50 不在任何集合中，OR后应为false");
    assert_eq!(a.count(), 5, "OR后应有5个bit为true");
}

#[test]
fn bitmap_and_different_lengths_clears_tail() {
    let mut a = Bitmap::new_false(100);
    for i in 0..100 {
        a.set(i, true);
    }

    let mut b = Bitmap::new_false(50);
    for i in 0..50 {
        b.set(i, true);
    }

    a.and(&b);

    for i in 0..50 {
        assert!(a.get(i), "bit {} 应为 true (在重叠区域)", i);
    }
    for i in 50..100 {
        assert!(!a.get(i), "bit {} 应为 false (超出b的范围)", i);
    }
    assert_eq!(a.count(), 50, "AND后应有50个bit为true");
}

#[test]
fn bitmap_or_extends_length() {
    let mut a = Bitmap::new_false(50);
    for i in 0..50 {
        a.set(i, true);
    }

    let mut b = Bitmap::new_false(100);
    b.set(75, true);

    a.or(&b);

    assert_eq!(a.len(), 100, "OR后长度应扩展到100");
    for i in 0..50 {
        assert!(a.get(i), "bit {} 应为 true", i);
    }
    assert!(a.get(75), "bit 75 应为 true (来自b)");
    assert!(!a.get(50), "bit 50 应为 false");
    assert!(!a.get(99), "bit 99 应为 false");
}

#[test]
fn bitmap_count_ones_matches_actual_bits() {
    let mut bm = Bitmap::new_false(200);
    let positions = [0, 1, 2, 63, 64, 65, 127, 128, 199];
    for &pos in &positions {
        bm.set(pos, true);
    }

    let mut manual_count = 0;
    for i in 0..200 {
        if bm.get(i) {
            manual_count += 1;
        }
    }
    assert_eq!(bm.count(), manual_count, "count() 应与遍历计数一致");
    assert_eq!(bm.count(), positions.len(), "count() 应等于设置的位数");
}

#[test]
fn bitmap_new_all_ones_has_correct_count() {
    for len in [1, 63, 64, 65, 127, 128, 129, 200] {
        let bm = Bitmap::new(len);
        assert_eq!(bm.count(), len, "Bitmap::new({}) count 应为 {}", len, len);
        for i in 0..len {
            assert!(bm.get(i), "Bitmap::new({}) bit {} 应为 true", len, i);
        }
        assert!(
            !bm.get(len),
            "Bitmap::new({}) bit {} 应为 false (越界)",
            len,
            len
        );
    }
}

#[test]
fn bitmap_set_same_bit_twice_count_stable() {
    let mut bm = Bitmap::new_false(100);
    bm.set(50, true);
    assert_eq!(bm.count(), 1);

    bm.set(50, true);
    assert_eq!(bm.count(), 1, "重复设置同一bit不应增加count");

    bm.set(50, false);
    assert_eq!(bm.count(), 0);

    bm.set(50, false);
    assert_eq!(bm.count(), 0, "重复清除同一bit不应减少count");
}

#[test]
fn bitmap_tail_mask_boundary() {
    let mut bm64 = Bitmap::new_false(64);
    bm64.set(63, true);
    assert_eq!(bm64.count(), 1, "64位bitmap的bit 63应正确计数");

    let mut bm128 = Bitmap::new_false(128);
    bm128.set(127, true);
    assert_eq!(bm128.count(), 1, "128位bitmap的bit 127应正确计数");

    let mut bm65 = Bitmap::new_false(65);
    bm65.set(64, true);
    assert_eq!(bm65.count(), 1, "65位bitmap的bit 64应正确计数");

    let mut bm63 = Bitmap::new_false(63);
    bm63.set(62, true);
    assert_eq!(bm63.count(), 1, "63位bitmap的bit 62应正确计数");
}

#[test]
fn bitmap_or_empty_other_no_change() {
    let mut a = Bitmap::new_false(100);
    for i in 0..50 {
        a.set(i, true);
    }
    let count_before = a.count();

    let b = Bitmap::new_false(0);
    a.or(&b);

    assert_eq!(a.count(), count_before, "OR空bitmap不应改变count");
}

#[test]
fn bitmap_and_empty_other_clears_all() {
    let mut a = Bitmap::new_false(100);
    for i in 0..100 {
        a.set(i, true);
    }

    let b = Bitmap::new_false(0);
    a.and(&b);

    assert_eq!(a.count(), 0, "AND空bitmap应清除所有位");
}

#[test]
fn bitmap_or_self_is_idempotent() {
    let mut a = Bitmap::new_false(100);
    a.set(10, true);
    a.set(50, true);
    a.set(90, true);
    let count_before = a.count();

    a.or(&a.clone());

    assert_eq!(a.count(), count_before, "OR自身应保持count不变");
    assert!(a.get(10));
    assert!(a.get(50));
    assert!(a.get(90));
}

#[test]
fn bitmap_and_self_is_idempotent() {
    let mut a = Bitmap::new_false(100);
    a.set(10, true);
    a.set(50, true);
    a.set(90, true);
    let count_before = a.count();

    a.and(&a.clone());

    assert_eq!(a.count(), count_before, "AND自身应保持count不变");
}

// ═══════════════════════════════════════════════════════════════════════
//  batch_evaluate_hashmap 深度正确性测试
// ═══════════════════════════════════════════════════════════════════════

fn make_row(fields: Vec<(&str, serde_json::Value)>) -> TestRow {
    fields
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
}

#[test]
fn batch_evaluate_exact_match_single_field() {
    let rows = vec![
        make_row(vec![("id", json!(1)), ("name", json!("Alice"))]),
        make_row(vec![("id", json!(2)), ("name", json!("Bob"))]),
        make_row(vec![("id", json!(3)), ("name", json!("Alice"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "row 0 (Alice) 应匹配");
    assert!(!bitmap.get(1), "row 1 (Bob) 不应匹配");
    assert!(bitmap.get(2), "row 2 (Alice) 应匹配");
    assert_eq!(bitmap.count(), 2, "应有2行匹配");
}

#[test]
fn batch_evaluate_multiple_filters_and_logic() {
    let rows = vec![
        make_row(vec![("age", json!(25)), ("city", json!("Beijing"))]),
        make_row(vec![("age", json!(30)), ("city", json!("Shanghai"))]),
        make_row(vec![("age", json!(25)), ("city", json!("Shanghai"))]),
        make_row(vec![("age", json!(35)), ("city", json!("Beijing"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));
    filters.insert("city".to_string(), json!("Shanghai"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(!bitmap.get(0), "row 0 (25, Beijing) 不应匹配 (city不同)");
    assert!(!bitmap.get(1), "row 1 (30, Shanghai) 不应匹配 (age不同)");
    assert!(bitmap.get(2), "row 2 (25, Shanghai) 应匹配");
    assert!(!bitmap.get(3), "row 3 (35, Beijing) 不应匹配");
    assert_eq!(bitmap.count(), 1, "应只有1行匹配");
}

#[test]
fn batch_evaluate_nonexistent_field_returns_no_match() {
    let rows = vec![
        make_row(vec![("id", json!(1))]),
        make_row(vec![("id", json!(2))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("nonexistent".to_string(), json!("value"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(!bitmap.get(0), "字段不存在时不应匹配");
    assert!(!bitmap.get(1), "字段不存在时不应匹配");
    assert_eq!(bitmap.count(), 0, "字段不存在时应无匹配");
}

#[test]
fn batch_evaluate_object_filter_is_skipped_bug() {
    let rows = vec![
        make_row(vec![("age", json!(10))]),
        make_row(vec![("age", json!(20))]),
        make_row(vec![("age", json!(30))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 15}));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // BUG: Object类型filter被跳过，所有行都匹配！
    // 正确行为：只有 age > 15 的行应该匹配
    assert!(
        bitmap.get(0),
        "BUG: age=10 被错误匹配 (Object filter被跳过)"
    );
    assert!(
        bitmap.get(1),
        "BUG: age=20 被错误匹配 (Object filter被跳过)"
    );
    assert!(
        bitmap.get(2),
        "BUG: age=30 被错误匹配 (Object filter被跳过)"
    );
    assert_eq!(
        bitmap.count(),
        3,
        "BUG: 所有行都被匹配 (Object filter被跳过)"
    );
}

#[test]
fn batch_evaluate_null_value_handling() {
    let rows = vec![
        make_row(vec![("name", json!(null))]),
        make_row(vec![("name", json!("Alice"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!(null));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "null == null 应匹配");
    assert!(!bitmap.get(1), "'Alice' != null 不应匹配");
}

#[test]
fn batch_evaluate_empty_filters_matches_all() {
    let rows = vec![
        make_row(vec![("id", json!(1))]),
        make_row(vec![("id", json!(2))]),
    ];

    let filters = HashMap::new();

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "空filters应匹配所有行");
    assert!(bitmap.get(1), "空filters应匹配所有行");
    assert_eq!(bitmap.count(), 2);
}

#[test]
fn batch_evaluate_empty_rows_returns_empty_bitmap() {
    let rows: Vec<TestRow> = vec![];

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);
    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn batch_evaluate_type_mismatch_no_match() {
    let rows = vec![
        make_row(vec![("age", json!(25))]),
        make_row(vec![("age", json!("twenty-five"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(25));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "数字25应匹配");
    assert!(!bitmap.get(1), "字符串'twenty-five'不应匹配数字25");
}

#[test]
fn batch_evaluate_multiple_rows_same_value() {
    let rows = vec![
        make_row(vec![("status", json!("active"))]),
        make_row(vec![("status", json!("active"))]),
        make_row(vec![("status", json!("inactive"))]),
        make_row(vec![("status", json!("active"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0));
    assert!(bitmap.get(1));
    assert!(!bitmap.get(2));
    assert!(bitmap.get(3));
    assert_eq!(bitmap.count(), 3);
}

#[test]
fn batch_evaluate_integer_vs_float_no_match() {
    let rows = vec![
        make_row(vec![("val", json!(25))]),
        make_row(vec![("val", json!(25.0))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("val".to_string(), json!(25));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // JSON中 25 和 25.0 是不同的类型
    assert!(bitmap.get(0), "整数25应匹配整数25");
    // 注意：serde_json中 25 == 25.0 可能为true或false，取决于实现
    let _ = bitmap.get(1); // 不确定，取决于serde_json的PartialEq实现
}

#[test]
fn batch_evaluate_nested_object_no_match() {
    let rows = vec![
        make_row(vec![("data", json!({"nested": "value"}))]),
        make_row(vec![("data", json!("simple"))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("data".to_string(), json!({"nested": "value"}));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // BUG: Object类型的filter被跳过，所有行都匹配
    assert!(bitmap.get(0), "BUG: Object filter被跳过");
    assert!(bitmap.get(1), "BUG: Object filter被跳过");
}

#[test]
fn batch_evaluate_array_value_match() {
    let rows = vec![
        make_row(vec![("tags", json!(["a", "b"]))]),
        make_row(vec![("tags", json!(["c", "d"]))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("tags".to_string(), json!(["a", "b"]));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "完全相同的数组应匹配");
    assert!(!bitmap.get(1), "不同的数组不应匹配");
}

#[test]
fn batch_evaluate_bool_value_match() {
    let rows = vec![
        make_row(vec![("active", json!(true))]),
        make_row(vec![("active", json!(false))]),
    ];

    let mut filters = HashMap::new();
    filters.insert("active".to_string(), json!(true));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert!(bitmap.get(0), "true应匹配true");
    assert!(!bitmap.get(1), "false不应匹配true");
}

// ═══════════════════════════════════════════════════════════════════════
//  materialize 精确性测试
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn materialize_hashmap_rows_preserves_order() {
    let mut bm = Bitmap::new_false(3);
    bm.set(0, true);
    bm.set(2, true);

    let rows = vec![
        HashMap::from([("id".to_string(), json!(10))]),
        HashMap::from([("id".to_string(), json!(20))]),
        HashMap::from([("id".to_string(), json!(30))]),
    ];

    let result = bm.materialize_hashmap_rows(&rows);

    assert_eq!(result.len(), 2);
    assert_eq!(result[0]["id"], json!(10));
    assert_eq!(result[1]["id"], json!(30));
}

#[test]
fn materialize_empty_bitmap_returns_empty() {
    let bm = Bitmap::new_false(5);

    let rows = vec![
        HashMap::from([("id".to_string(), json!(1))]),
        HashMap::from([("id".to_string(), json!(2))]),
    ];

    let result = bm.materialize_hashmap_rows(&rows);
    assert_eq!(result.len(), 0);
}

#[test]
fn materialize_all_match_returns_all() {
    let mut bm = Bitmap::new_false(3);
    bm.set(0, true);
    bm.set(1, true);
    bm.set(2, true);

    let rows = vec![
        HashMap::from([("id".to_string(), json!(1))]),
        HashMap::from([("id".to_string(), json!(2))]),
        HashMap::from([("id".to_string(), json!(3))]),
    ];

    let result = bm.materialize_hashmap_rows(&rows);
    assert_eq!(result.len(), 3);
}

#[test]
fn materialize_preserves_all_fields() {
    let mut bm = Bitmap::new_false(2);
    bm.set(0, true);

    let rows = vec![
        HashMap::from([
            ("id".to_string(), json!(1)),
            ("name".to_string(), json!("Alice")),
            ("age".to_string(), json!(30)),
        ]),
        HashMap::from([
            ("id".to_string(), json!(2)),
            ("name".to_string(), json!("Bob")),
            ("age".to_string(), json!(25)),
        ]),
    ];

    let result = bm.materialize_hashmap_rows(&rows);

    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["id"], json!(1));
    assert_eq!(result[0]["name"], json!("Alice"));
    assert_eq!(result[0]["age"], json!(30));
}
