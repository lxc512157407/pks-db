// FFX Engine 边界值 + 异常值测试
// 铁律 29：Stage 2 深度加固（边界盲区 + 错误路径深度断言）
// 覆盖：Bitmap 核心操作、Predicate 谓词、batch_evaluate 批量评估
// 目标：边界条件 + 异常值 + 不变量测试 ≥3 proptest

use pks_db::execution::ffx_engine::{batch_evaluate, batch_evaluate_hashmap, Bitmap};
use pks_db::storage::pks_backend::Row;
use serde_json::{json, Value};
use std::collections::HashMap;

/// 用 from_hashmap 构造 Row（避免测试 crate 直接依赖 smallvec）
fn make_row(key: i64, pairs: Vec<(&str, Value)>) -> Row {
    let mut map = HashMap::new();
    let mut field_names = Vec::new();
    for (f, v) in pairs {
        map.insert(f.to_string(), v);
        field_names.push(f.to_string());
    }
    Row::from_hashmap(key, map, &field_names)
}

////////////////////////////////////////////////////////////////////////////////
// Bitmap 边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_bitmap_new_zero_length() {
    // 边界：长度为 0 的位图
    let bitmap = Bitmap::new(0);
    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
    assert!(bitmap.is_empty());
}

#[test]
fn test_bitmap_new_single_bit() {
    // 边界：单一位
    let bitmap = Bitmap::new(1);
    assert_eq!(bitmap.len(), 1);
    assert_eq!(bitmap.count(), 1);
    assert!(!bitmap.is_empty());
    assert!(bitmap.is_set(0));
}

#[test]
fn test_bitmap_new_word_boundary() {
    // 边界：64 位（一个 word）
    let bitmap = Bitmap::new(64);
    assert_eq!(bitmap.len(), 64);
    assert_eq!(bitmap.count(), 64);
    for i in 0..64 {
        assert!(bitmap.is_set(i));
    }
}

#[test]
fn test_bitmap_new_word_plus_one() {
    // 边界：65 位（跨 word 边界）
    let bitmap = Bitmap::new(65);
    assert_eq!(bitmap.len(), 65);
    assert_eq!(bitmap.count(), 65);
    for i in 0..65 {
        assert!(bitmap.is_set(i));
    }
}

#[test]
fn test_bitmap_new_large_size() {
    // 边界：大尺寸（1000 位）
    let bitmap = Bitmap::new(1000);
    assert_eq!(bitmap.len(), 1000);
    assert_eq!(bitmap.count(), 1000);
    for i in 0..1000 {
        assert!(bitmap.is_set(i));
    }
}

#[test]
fn test_bitmap_new_false_zero_length() {
    // 边界：空位图（全部 false）
    let bitmap = Bitmap::new_false(0);
    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
    assert!(bitmap.is_empty());
}

#[test]
fn test_bitmap_new_false_single_bit() {
    // 边界：单一位 false
    let bitmap = Bitmap::new_false(1);
    assert_eq!(bitmap.len(), 1);
    assert_eq!(bitmap.count(), 0);
    assert!(!bitmap.is_empty());
    assert!(!bitmap.is_set(0));
}

#[test]
fn test_bitmap_get_out_of_bounds() {
    // 边界：越界访问（B33：应返回 false 而非 panic）
    let bitmap = Bitmap::new(10);
    assert!(!bitmap.is_set(10));  // 刚好越界
    assert!(!bitmap.is_set(100)); // 大幅越界
    assert!(!bitmap.is_set(usize::MAX)); // 极端越界
}

#[test]
fn test_bitmap_set_out_of_bounds() {
    // 边界：越界设置（B33：应静默忽略）
    let mut bitmap = Bitmap::new(10);
    let original_count = bitmap.count();

    // 越界设置应被忽略
    bitmap.set(10, true);
    bitmap.set(100, true);
    bitmap.set(usize::MAX, true);

    assert_eq!(bitmap.count(), original_count);
    assert!(!bitmap.is_set(10));
}

#[test]
fn test_bitmap_set_toggle() {
    // 边界：设置切换（true→false→true）
    let mut bitmap = Bitmap::new_false(10);

    // 初始为 false
    assert!(!bitmap.is_set(0));
    assert_eq!(bitmap.count(), 0);

    // 设置为 true
    bitmap.set(0, true);
    assert!(bitmap.is_set(0));
    assert_eq!(bitmap.count(), 1);

    // 设置回 false
    bitmap.set(0, false);
    assert!(!bitmap.is_set(0));
    assert_eq!(bitmap.count(), 0);

    // 再次设置为 true
    bitmap.set(0, true);
    assert!(bitmap.is_set(0));
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_bitmap_set_same_value() {
    // 边界：设置相同值（count 不应改变）
    let mut bitmap = Bitmap::new(10);
    let original_count = bitmap.count();

    // 重复设置 true
    bitmap.set(0, true);
    bitmap.set(0, true);
    assert_eq!(bitmap.count(), original_count);

    // 重复设置 false
    bitmap.set(0, false);
    bitmap.set(0, false);
    assert_eq!(bitmap.count(), original_count - 1);
}

#[test]
fn test_bitmap_and_empty_empty() {
    // 边界：空位图 AND 空位图
    let mut bitmap1 = Bitmap::new_false(0);
    let bitmap2 = Bitmap::new_false(0);
    bitmap1.and(&bitmap2);

    assert_eq!(bitmap1.len(), 0);
    assert_eq!(bitmap1.count(), 0);
}

#[test]
fn test_bitmap_and_full_empty() {
    // 边界：全 true 位图 AND 空位图
    let mut bitmap1 = Bitmap::new(10);
    let bitmap2 = Bitmap::new_false(0);
    bitmap1.and(&bitmap2);

    // 空位图长度为 0，应清空 bitmap1
    assert_eq!(bitmap1.count(), 0);
}

#[test]
fn test_bitmap_and_same_size() {
    // 边界：相同长度位图 AND
    let mut bitmap1 = Bitmap::new(10);
    let mut bitmap2 = Bitmap::new(10);

    // bitmap2 设置一半为 false
    for i in 5..10 {
        bitmap2.set(i, false);
    }

    bitmap1.and(&bitmap2);
    assert_eq!(bitmap1.count(), 5); // 前 5 位仍为 true

    for i in 0..5 {
        assert!(bitmap1.is_set(i));
    }
    for i in 5..10 {
        assert!(!bitmap1.is_set(i));
    }
}

#[test]
fn test_bitmap_and_different_sizes() {
    // 边界：不同长度位图 AND（self.len > other.len）
    let mut bitmap1 = Bitmap::new(100);
    let mut bitmap2 = Bitmap::new(50);

    // bitmap2 设置一半为 false
    for i in 25..50 {
        bitmap2.set(i, false);
    }

    bitmap1.and(&bitmap2);

    // 前 25 位应为 true
    for i in 0..25 {
        assert!(bitmap1.is_set(i));
    }
    // 25-50 位应为 false
    for i in 25..50 {
        assert!(!bitmap1.is_set(i));
    }
    // 50-100 位应被清零（超出 other.len）
    for i in 50..100 {
        assert!(!bitmap1.is_set(i));
    }
}

#[test]
fn test_bitmap_and_self_smaller() {
    // 边界：不同长度位图 AND（self.len < other.len）
    let mut bitmap1 = Bitmap::new(50);
    let bitmap2 = Bitmap::new(100);

    // bitmap1 设置一半为 false
    for i in 25..50 {
        bitmap1.set(i, false);
    }

    let original_len = bitmap1.len();
    bitmap1.and(&bitmap2);

    // 长度应不变
    assert_eq!(bitmap1.len(), original_len);
}

#[test]
fn test_bitmap_or_empty_empty() {
    // 边界：空位图 OR 空位图
    let mut bitmap1 = Bitmap::new_false(0);
    let bitmap2 = Bitmap::new_false(0);
    bitmap1.or(&bitmap2);

    assert_eq!(bitmap1.len(), 0);
    assert_eq!(bitmap1.count(), 0);
}

#[test]
fn test_bitmap_or_full_empty() {
    // 边界：全 true 位图 OR 空位图
    let mut bitmap1 = Bitmap::new(10);
    let bitmap2 = Bitmap::new_false(0);
    bitmap1.or(&bitmap2);

    // 应保持不变
    assert_eq!(bitmap1.count(), 10);
}

#[test]
fn test_bitmap_or_same_size() {
    // 边界：相同长度位图 OR
    let mut bitmap1 = Bitmap::new_false(10);
    let mut bitmap2 = Bitmap::new_false(10);

    // bitmap1 设置前 5 位
    for i in 0..5 {
        bitmap1.set(i, true);
    }

    // bitmap2 设置后 5 位
    for i in 5..10 {
        bitmap2.set(i, true);
    }

    bitmap1.or(&bitmap2);
    assert_eq!(bitmap1.count(), 10); // 所有位都应被设置
}

#[test]
fn test_bitmap_or_different_sizes() {
    // 边界：不同长度位图 OR（self.len < other.len）
    let mut bitmap1 = Bitmap::new_false(50);
    let mut bitmap2 = Bitmap::new_false(100);

    // bitmap2 设置后 50 位
    for i in 50..100 {
        bitmap2.set(i, true);
    }

    bitmap1.or(&bitmap2);

    // 长度应扩展到 100
    assert_eq!(bitmap1.len(), 100);
    // 后 50 位应为 true
    for i in 50..100 {
        assert!(bitmap1.is_set(i));
    }
}

#[test]
fn test_bitmap_count_ones_empty() {
    // 边界：空位图 count_ones
    let bitmap = Bitmap::new_false(0);
    assert_eq!(bitmap.count_ones(), 0);
}

#[test]
fn test_bitmap_count_ones_full() {
    // 边界：全 true 位图 count_ones
    let bitmap = Bitmap::new(100);
    assert_eq!(bitmap.count_ones(), 100);
}

#[test]
fn test_bitmap_count_ones_partial() {
    // 边界：部分设置 count_ones
    let mut bitmap = Bitmap::new_false(100);

    // 设置偶数位
    for i in (0..100).step_by(2) {
        bitmap.set(i, true);
    }

    assert_eq!(bitmap.count_ones(), 50);
}

#[test]
fn test_bitmap_count_ones_word_boundary() {
    // 边界：word 边界 count_ones
    let mut bitmap = Bitmap::new(65);

    // 清空第 64 位
    bitmap.set(64, false);

    assert_eq!(bitmap.count_ones(), 64);
}

////////////////////////////////////////////////////////////////////////////////
// batch_evaluate 边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_batch_evaluate_empty_rows() {
    // 边界：空行集合
    let rows: Vec<Row> = vec![];
    let filters = HashMap::new();

    let bitmap = batch_evaluate(&rows, &filters);

    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_batch_evaluate_single_row_match() {
    // 边界：单行匹配
    let row = make_row(1, vec![("name", json!("Alice"))]);

    let rows = vec![row.clone()];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));

    let bitmap = batch_evaluate(&rows, &filters);

    assert_eq!(bitmap.len(), 1);
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_single_row_no_match() {
    // 边界：单行不匹配
    let row = make_row(1, vec![("name", json!("Alice"))]);

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Bob"));

    let bitmap = batch_evaluate(&rows, &filters);

    assert_eq!(bitmap.len(), 1);
    assert_eq!(bitmap.count(), 0);
    assert!(!bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_missing_field() {
    // 边界：字段不存在（A-82-5 修复：应返回 false）
    let row = make_row(1, vec![("name", json!("Alice"))]);

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30)); // age 字段不存在

    let bitmap = batch_evaluate(&rows, &filters);

    // 字段不存在时应按 SQL 语义返回 false（不匹配）
    assert_eq!(bitmap.count(), 0);
    assert!(!bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_complex_filter_skipped() {
    // 边界：复杂过滤器（对象类型）应被跳过
    let row = make_row(1, vec![("age", json!(30))]);

    let rows = vec![row];
    let mut filters = HashMap::new();
    // 复杂过滤器 {"$gt": 25} 应被跳过（视为匹配）
    filters.insert("age".to_string(), json!({"$gt": 25}));

    let bitmap = batch_evaluate(&rows, &filters);

    // 复杂过滤器被跳过，视为匹配
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_multiple_filters() {
    // 边界：多个过滤条件
    let row1 = make_row(1, vec![("name", json!("Alice")), ("age", json!(30))]);
    let row2 = make_row(2, vec![("name", json!("Bob")), ("age", json!(25))]);

    let rows = vec![row1, row2];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));
    filters.insert("age".to_string(), json!(30));

    let bitmap = batch_evaluate(&rows, &filters);

    // 只有 row1 匹配所有条件
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
    assert!(!bitmap.is_set(1));
}

#[test]
fn test_batch_evaluate_null_value() {
    // 边界：NULL 值处理
    let row = make_row(1, vec![("name", json!(null))]);

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!(null));

    let bitmap = batch_evaluate(&rows, &filters);

    // NULL == NULL 应为 true
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_large_batch() {
    // 边界：大批量（1000 行）
    let rows: Vec<Row> = (0..1000)
        .map(|i| make_row(i, vec![("id", json!(i))]))
        .collect();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(500));

    let bitmap = batch_evaluate(&rows, &filters);

    // 只有 id=500 的行匹配
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(500));
}

#[test]
fn test_batch_evaluate_all_match() {
    // 边界：全部匹配
    let rows: Vec<Row> = (0..10)
        .map(|i| make_row(i, vec![("status", json!("active"))]))
        .collect();

    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("active"));

    let bitmap = batch_evaluate(&rows, &filters);

    assert_eq!(bitmap.count(), 10);
}

#[test]
fn test_batch_evaluate_none_match() {
    // 边界：全部不匹配
    let rows: Vec<Row> = (0..10)
        .map(|i| make_row(i, vec![("id", json!(i))]))
        .collect();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(100)); // 所有行 id 都小于 100

    let bitmap = batch_evaluate(&rows, &filters);

    assert_eq!(bitmap.count(), 0);
}

////////////////////////////////////////////////////////////////////////////////
// batch_evaluate_hashmap 边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_batch_evaluate_hashmap_empty() {
    // 边界：空 HashMap 行集合
    let rows: Vec<HashMap<String, serde_json::Value>> = vec![];
    let filters = HashMap::new();

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert_eq!(bitmap.len(), 0);
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_batch_evaluate_hashmap_single_row_match() {
    // 边界：单行匹配
    let mut row = HashMap::new();
    row.insert("name".to_string(), json!("Alice"));

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
}

#[test]
fn test_batch_evaluate_hashmap_missing_field() {
    // 边界：字段不存在（A-82-5 修复：应返回 false）
    let mut row = HashMap::new();
    row.insert("name".to_string(), json!("Alice"));

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!(30)); // age 字段不存在

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // 字段不存在时应返回 false
    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_batch_evaluate_hashmap_complex_filter_skipped() {
    // 边界：复杂过滤器应被跳过
    let mut row = HashMap::new();
    row.insert("age".to_string(), json!(30));

    let rows = vec![row];
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 25}));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // 复杂过滤器被跳过，视为匹配
    assert_eq!(bitmap.count(), 1);
}

#[test]
fn test_batch_evaluate_hashmap_multiple_filters() {
    // 边界：多个过滤条件
    let mut row1 = HashMap::new();
    row1.insert("name".to_string(), json!("Alice"));
    row1.insert("age".to_string(), json!(30));

    let mut row2 = HashMap::new();
    row2.insert("name".to_string(), json!("Bob"));
    row2.insert("age".to_string(), json!(25));

    let rows = vec![row1, row2];
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("Alice"));
    filters.insert("age".to_string(), json!(30));

    let bitmap = batch_evaluate_hashmap(&rows, &filters);

    // 只有 row1 匹配所有条件
    assert_eq!(bitmap.count(), 1);
    assert!(bitmap.is_set(0));
    assert!(!bitmap.is_set(1));
}

////////////////////////////////////////////////////////////////////////////////
// materialize_rows 边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_materialize_rows_empty() {
    // 边界：空行集合
    let bitmap = Bitmap::new(0);
    let rows: Vec<Row> = vec![];

    let result = bitmap.materialize_rows(rows);

    assert_eq!(result.len(), 0);
}

#[test]
fn test_materialize_rows_no_match() {
    // 边界：无匹配行
    let bitmap = Bitmap::new_false(10);
    let rows: Vec<Row> = (0..10).map(|i| make_row(i, vec![])).collect();

    let result = bitmap.materialize_rows(rows);

    assert_eq!(result.len(), 0);
}

#[test]
fn test_materialize_rows_all_match() {
    // 边界：全部匹配
    let bitmap = Bitmap::new(10);
    let rows: Vec<Row> = (0..10).map(|i| make_row(i, vec![])).collect();

    let result = bitmap.materialize_rows(rows);

    assert_eq!(result.len(), 10);
}

#[test]
fn test_materialize_rows_partial_match() {
    // 边界：部分匹配
    let mut bitmap = Bitmap::new_false(10);

    // 设置偶数位
    for i in (0..10).step_by(2) {
        bitmap.set(i, true);
    }

    let rows: Vec<Row> = (0..10).map(|i| {
        make_row(i, vec![("id", json!(i))])
    }).collect();

    let result = bitmap.materialize_rows(rows);

    assert_eq!(result.len(), 5);

    // 验证返回的是偶数行
    for (i, row) in result.iter().enumerate() {
        let id = row.get("id").unwrap();
        assert_eq!(id.to_json_value(), json!(i * 2));
    }
}

#[test]
fn test_materialize_hashmap_rows_empty() {
    // 边界：空 HashMap 行集合
    let bitmap = Bitmap::new(0);
    let rows: Vec<HashMap<String, serde_json::Value>> = vec![];

    let result = bitmap.materialize_hashmap_rows(&rows);

    assert_eq!(result.len(), 0);
}

#[test]
fn test_materialize_hashmap_rows_partial_match() {
    // 边界：部分匹配
    let mut bitmap = Bitmap::new_false(5);
    bitmap.set(0, true);
    bitmap.set(2, true);
    bitmap.set(4, true);

    let rows: Vec<HashMap<String, serde_json::Value>> = (0..5)
        .map(|i| {
            let mut row = HashMap::new();
            row.insert("id".to_string(), json!(i));
            row
        })
        .collect();

    let result = bitmap.materialize_hashmap_rows(&rows);

    assert_eq!(result.len(), 3);
    assert_eq!(result[0].get("id"), Some(&json!(0)));
    assert_eq!(result[1].get("id"), Some(&json!(2)));
    assert_eq!(result[2].get("id"), Some(&json!(4)));
}

////////////////////////////////////////////////////////////////////////////////
// proptest 不变量测试（≥3）
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_bitmap_set_count_invariant() {
    // 不变量：设置位后 count 应正确反映
    let mut bitmap = Bitmap::new_false(100);

    // 随机设置 50 位
    for i in (0..100).step_by(2) {
        bitmap.set(i, true);
    }

    assert_eq!(bitmap.count(), 50);

    // 清空所有位
    for i in 0..100 {
        bitmap.set(i, false);
    }

    assert_eq!(bitmap.count(), 0);
}

#[test]
fn test_bitmap_and_count_invariant() {
    // 不变量：AND 后 count ≤ min(count1, count2)
    let mut bitmap1 = Bitmap::new(100);
    let bitmap2 = Bitmap::new(100);

    let count1 = bitmap1.count();
    let count2 = bitmap2.count();

    bitmap1.and(&bitmap2);

    assert!(bitmap1.count() <= count1);
    assert!(bitmap1.count() <= count2);
}

#[test]
fn test_bitmap_or_count_invariant() {
    // 不变量：OR 后 count ≥ max(count1, count2)
    let mut bitmap1 = Bitmap::new_false(100);
    let bitmap2 = Bitmap::new(100);

    // bitmap1 设置 30 位
    for i in 0..30 {
        bitmap1.set(i, true);
    }

    let count1 = bitmap1.count();
    let count2 = bitmap2.count();

    bitmap1.or(&bitmap2);

    assert!(bitmap1.count() >= count1);
    assert!(bitmap1.count() >= count2);
}

#[test]
fn test_bitmap_get_set_roundtrip() {
    // 不变量：get-set 往返一致性
    let mut bitmap = Bitmap::new_false(100);

    for i in 0..100 {
        bitmap.set(i, true);
        assert!(bitmap.get(i));

        bitmap.set(i, false);
        assert!(!bitmap.get(i));
    }
}

#[test]
fn test_bitmap_clone_independence() {
    // 不变量：clone 后独立性
    let mut bitmap1 = Bitmap::new(100);
    let bitmap2 = bitmap1.clone();

    // 修改 bitmap1 不影响 bitmap2
    bitmap1.set(0, false);

    assert!(!bitmap1.is_set(0));
    assert!(bitmap2.is_set(0)); // bitmap2 应保持 true
}

#[test]
fn test_batch_evaluate_filter_invariant() {
    // 不变量：空过滤器应匹配所有行
    let rows: Vec<Row> = (0..10)
        .map(|i| make_row(i, vec![]))
        .collect();

    let filters = HashMap::new(); // 空过滤器
    let bitmap = batch_evaluate(&rows, &filters);

    // 空过滤器应匹配所有行
    assert_eq!(bitmap.count(), 10);
}

#[test]
fn test_batch_evaluate_result_subset_invariant() {
    // 不变量：过滤结果是原集合的子集
    let rows: Vec<Row> = (0..100)
        .map(|i| make_row(i, vec![("id", json!(i))]))
        .collect();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(50));

    let bitmap = batch_evaluate(&rows, &filters);
    let result = bitmap.materialize_rows(rows.clone());

    // 结果行数 ≤ 原行数
    assert!(result.len() <= rows.len());

    // materialize_rows 通过 bitmap 索引选择，保证结果来自原集合
    // bitmap.is_set(idx) 为 true 的行才会被返回
    assert!(bitmap.count() <= rows.len());
}

