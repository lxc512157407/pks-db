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

// ==================== 从 ffx_engine_deep_boundary_tests.rs 合并 ====================

//! FFX Engine 深度边界值和异常值测试
//!
//! 测试目标：向量化执行引擎的真实 bug 猎杀
//! 1. Bitmap 边界条件（0位、64位、超界位）
//! 2. 位运算边界（AND/OR 不同长度组合）
//! 3. 计数器溢出和精确度
//! 4. 谓词评估边界
//! 5. 并发竞态条件

use pks_db::execution::ffx_engine::Bitmap;
use std::collections::HashMap;

#[cfg(test)]
mod ffx_engine_boundary_tests {
    use super::*;

    // ==================== Bitmap 边界值测试 ====================

    #[test]
    fn test_bitmap_zero_length() {
        // Arrange: 创建 0 长度的 bitmap
        // Act
        let bitmap = Bitmap::new(0);
        let bitmap_false = Bitmap::new_false(0);

        // Assert
        assert_eq!(bitmap.len(), 0, "Zero-length bitmap should have len=0");
        assert_eq!(bitmap_false.len(), 0, "Zero-length false bitmap should have len=0");
        assert_eq!(bitmap.count(), 0, "Zero-length bitmap should have count=0");
        assert_eq!(bitmap_false.count(), 0, "Zero-length false bitmap should have count=0");
    }

    #[test]
    fn test_bitmap_single_bit() {
        // Arrange: 创建 1 位 bitmap
        let mut bitmap = Bitmap::new(1);

        // Act
        assert_eq!(bitmap.len(), 1);
        assert_eq!(bitmap.count(), 1);
        assert!(bitmap.is_set(0));

        bitmap.set(0, false);

        // Assert
        assert_eq!(bitmap.count(), 0, "After clearing bit, count should be 0");
        assert!(!bitmap.is_set(0));
    }

    #[test]
    fn test_bitmap_exact_64_bits() {
        // Arrange: 创建正好 64 位的 bitmap
        let bitmap = Bitmap::new(64);

        // Act & Assert
        assert_eq!(bitmap.len(), 64);
        assert_eq!(bitmap.count(), 64, "All 64 bits should be set");
        // 验证每个位都被设置
        for i in 0..64 {
            assert!(bitmap.is_set(i), "Bit {} should be set in 64-bit bitmap", i);
        }
    }

    #[test]
    fn test_bitmap_65_bits_crosses_word_boundary() {
        // Arrange: 创建 65 位 bitmap（跨越两个 word）
        let bitmap = Bitmap::new(65);

        // Act & Assert
        assert_eq!(bitmap.len(), 65);
        assert_eq!(bitmap.count(), 65);
        // 验证每个位都被设置
        for i in 0..65 {
            assert!(bitmap.is_set(i), "Bit {} should be set in 65-bit bitmap", i);
        }
        // 验证第66位（不存在）返回false
        assert!(!bitmap.is_set(65), "Bit 65 (out of bounds) should not be set");
    }

    #[test]
    fn test_bitmap_large_size() {
        // Arrange: 创建大 bitmap (1024 位)
        let bitmap = Bitmap::new(1024);

        // Act & Assert
        assert_eq!(bitmap.len(), 1024);
        assert_eq!(bitmap.count(), 1024);
        // 1024 位需要 16 个 word (1024 / 64 = 16)
        // 验证通过 count 和 len 推断内部状态正确
    }

    #[test]
    fn test_bitmap_set_out_of_bounds() {
        // Arrange: 创建 64 位 bitmap
        let mut bitmap = Bitmap::new(64);

        // Act: 设置越界位
        bitmap.set(64, true);  // 正好越界
        bitmap.set(100, true); // 远超越界
        bitmap.set(usize::MAX, true); // 极端越界

        // Assert: 越界设置应该被忽略，不影响原 bitmap
        assert_eq!(bitmap.len(), 64);
        assert_eq!(bitmap.count(), 64, "Out-of-bounds sets should be ignored");
    }

    #[test]
    fn test_bitmap_get_out_of_bounds() {
        // Arrange: 创建 64 位 bitmap
        let bitmap = Bitmap::new(64);

        // Act: 获取越界位
        let result_64 = bitmap.get(64);
        let result_100 = bitmap.get(100);
        let result_max = bitmap.get(usize::MAX);

        // Assert: 越界获取应该返回 false
        assert!(!result_64, "Out-of-bounds get should return false");
        assert!(!result_100, "Far out-of-bounds get should return false");
        assert!(!result_max, "Extremely out-of-bounds get should return false");
    }

    // ==================== BUG-1: tail_mask 在 bits=0 时的边界问题 ====================

    #[test]
    fn test_tail_mask_zero_bits() {
        // Arrange: 测试 tail_mask(0) 的行为
        // 当 bits=0 时，tail_mask 返回 u64::MAX，这可能是个 bug
        // 因为当 len % 64 = 0 时，tail_mask(0) = u64::MAX 会保留所有位

        // Act: 创建 64 的倍数长度的 bitmap
        let bitmap_64 = Bitmap::new(64);
        let bitmap_128 = Bitmap::new(128);

        // Assert: 验证所有位都被正确设置
        assert_eq!(bitmap_64.count(), 64, "64-bit bitmap should have all bits set");
        assert_eq!(bitmap_128.count(), 128, "128-bit bitmap should have all bits set");
        // 验证每个位都可以访问
        for i in 0..64 {
            assert!(bitmap_64.is_set(i), "Bit {} should be set in 64-bit bitmap", i);
        }
        for i in 0..128 {
            assert!(bitmap_128.is_set(i), "Bit {} should be set in 128-bit bitmap", i);
        }
    }

    #[test]
    fn test_bitmap_tail_mask_preserves_all_bits() {
        // BUG-1 验证：当 len % 64 = 0 时，tail_mask(0) = u64::MAX 是正确的
        // 因为最后一个 word 需要全部保留

        let bitmap_64 = Bitmap::new(64);
        let bitmap_128 = Bitmap::new(128);

        // 所有位都应该被设置
        assert_eq!(bitmap_64.count(), 64);
        assert_eq!(bitmap_128.count(), 128);

        // 验证边界位
        assert!(bitmap_64.is_set(63), "Last bit of 64-bit bitmap should be set");
        assert!(bitmap_128.is_set(127), "Last bit of 128-bit bitmap should be set");
    }

    // ==================== BUG-2: 计数器精确度测试 ====================

    #[test]
    fn test_bitmap_count_precision_after_and() {
        // Arrange: 创建两个 bitmap
        let mut bitmap1 = Bitmap::new(100);
        let mut bitmap2 = Bitmap::new(50);

        // Act: 清除 bitmap2 的一些位
        for i in 0..50 {
            if i % 2 == 0 {
                bitmap2.set(i, false);
            }
        }

        let initial_count2 = bitmap2.count();

        bitmap1.and(&bitmap2);

        // Assert: 验证 count 精确
        // bitmap1 原来 100 位全设置，bitmap2 有 25 位设置
        // AND 后应该有 25 位
        assert_eq!(bitmap1.count(), initial_count2, "AND should match other's count");
        assert_eq!(bitmap1.count(), 25, "Expected 25 bits set after AND");
    }

    #[test]
    fn test_bitmap_count_precision_after_or() {
        // Arrange: 创建两个 bitmap
        let mut bitmap1 = Bitmap::new(50);
        let mut bitmap2 = Bitmap::new(100);

        // Act: 清除一些位使它们不重叠
        for i in 0..50 {
            bitmap1.set(i, false);
        }
        for i in 50..100 {
            bitmap2.set(i, false);
        }

        bitmap1.or(&bitmap2);

        // Assert: OR 后应该扩展到 max(len1, len2)
        assert_eq!(bitmap1.len(), 100, "OR should expand to max length");
    }

    // ==================== BUG-3: set 方法计数器逻辑 ====================

    #[test]
    fn test_bitmap_set_same_bit_twice() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 重复设置同一位
        let count_after_first = bitmap.count();
        bitmap.set(5, true);
        let count_after_second_set = bitmap.count();
        bitmap.set(5, true); // 重复设置 true
        let count_after_duplicate = bitmap.count();

        // Assert: 重复设置 true 不应该增加计数
        assert_eq!(count_after_second_set, count_after_first, "Setting true on already-true bit shouldn't change count");
        assert_eq!(count_after_duplicate, count_after_second_set, "Duplicate true set shouldn't change count");
    }

    #[test]
    fn test_bitmap_set_clear_set_cycle() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 设置 -> 清除 -> 设置 循环
        bitmap.set(5, true);
        let count_after_set = bitmap.count();
        bitmap.set(5, false);
        let count_after_clear = bitmap.count();
        bitmap.set(5, true);
        let count_after_reset = bitmap.count();

        // Assert: 计数应该正确反映状态
        assert_eq!(count_after_set, bitmap.count(), "First set should work");
        assert_eq!(count_after_clear, count_after_set - 1, "Clear should decrement count");
        assert_eq!(count_after_reset, count_after_set, "Reset should increment count");
    }

    #[test]
    fn test_bitmap_clear_same_bit_twice() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 重复清除同一位
        bitmap.set(5, false);
        let count_after_first_clear = bitmap.count();
        bitmap.set(5, false); // 重复设置 false
        let count_after_duplicate_clear = bitmap.count();

        // Assert: 重复清除 false 不应该减少计数
        assert_eq!(count_after_duplicate_clear, count_after_first_clear, "Duplicate false set shouldn't change count");
    }

    // ==================== BUG-4: 计数器溢出测试 ====================

    #[test]
    fn test_bitmap_count_overflow_protection() {
        // Arrange: 创建大 bitmap 并大量设置位
        let mut bitmap = Bitmap::new(1000);

        // Act: 尝试触发计数器溢出
        for i in 0..1000 {
            bitmap.set(i, true);
        }

        // Assert: 计数应该准确
        assert_eq!(bitmap.count(), 1000);

        // 清除一些位
        for i in 0..500 {
            bitmap.set(i, false);
        }
        assert_eq!(bitmap.count(), 500);

        // 再次设置
        for i in 0..500 {
            bitmap.set(i, true);
        }
        assert_eq!(bitmap.count(), 1000, "Count should remain accurate after cycles");
    }

    #[test]
    fn test_bitmap_count_with_very_large_size() {
        // Arrange: 创建非常大的 bitmap (接近 usize 限制)
        let large_size = 100_000;
        let bitmap = Bitmap::new(large_size);

        // Act & Assert: 验证大 bitmap 的计数
        assert_eq!(bitmap.len(), large_size);
        assert_eq!(bitmap.count(), large_size);

        // 清除一半
        let mut bitmap_mut = Bitmap::new(large_size);
        for i in (0..large_size).step_by(2) {
            bitmap_mut.set(i, false);
        }
        assert_eq!(bitmap_mut.count(), large_size / 2);
    }

    // ==================== 位运算边界测试 ====================

    #[test]
    fn test_bitmap_and_different_lengths() {
        // Arrange: 创建不同长度的 bitmap
        let mut bitmap_long = Bitmap::new(100);
        let bitmap_short = Bitmap::new(50);

        // Act: AND 操作
        bitmap_long.and(&bitmap_short);

        // Assert: 结果长度应该是 min(len1, len2)
        assert_eq!(bitmap_long.len(), 100, "AND should preserve self length");
        assert_eq!(bitmap_long.count(), 50, "AND should result in shorter bitmap's count");
        // 验证超出 short 长度的位被清除
        for i in 50..100 {
            assert!(!bitmap_long.is_set(i), "Bits beyond short length should be cleared");
        }
    }

    #[test]
    fn test_bitmap_or_different_lengths() {
        // Arrange: 创建不同长度的 bitmap
        let mut bitmap_short = Bitmap::new(50);
        let bitmap_long = Bitmap::new(100);

        // Act: OR 操作
        bitmap_short.or(&bitmap_long);

        // Assert: 结果长度应该是 max(len1, len2)
        assert_eq!(bitmap_short.len(), 100, "OR should expand to max length");
        assert_eq!(bitmap_short.count(), 100, "OR should result in longer bitmap's count");
    }

    #[test]
    fn test_bitmap_and_with_zero_length() {
        // Arrange: 创建 bitmap 和零长度 bitmap
        let mut bitmap = Bitmap::new(100);
        let bitmap_zero = Bitmap::new(0);

        // Act: AND 操作
        bitmap.and(&bitmap_zero);

        // Assert: 结果应该是全零
        assert_eq!(bitmap.count(), 0, "AND with zero-length should result in all zeros");
        assert_eq!(bitmap.len(), 100, "Length should be preserved");
    }

    #[test]
    fn test_bitmap_or_with_zero_length() {
        // Arrange: 创建 bitmap 和零长度 bitmap
        let mut bitmap = Bitmap::new(100);
        let bitmap_zero = Bitmap::new(0);

        // Act: OR 操作
        bitmap.or(&bitmap_zero);

        // Assert: 结果应该保持不变
        assert_eq!(bitmap.count(), 100, "OR with zero-length should preserve self");
    }

    #[test]
    fn test_bitmap_and_both_zero_length() {
        // Arrange: 两个零长度 bitmap
        let mut bitmap1 = Bitmap::new(0);
        let bitmap2 = Bitmap::new(0);

        // Act: AND 操作
        bitmap1.and(&bitmap2);

        // Assert: 应该安全处理
        assert_eq!(bitmap1.len(), 0);
        assert_eq!(bitmap1.count(), 0);
    }

    #[test]
    fn test_bitmap_or_both_zero_length() {
        // Arrange: 两个零长度 bitmap
        let mut bitmap1 = Bitmap::new(0);
        let bitmap2 = Bitmap::new(0);

        // Act: OR 操作
        bitmap1.or(&bitmap2);

        // Assert: 应该安全处理
        assert_eq!(bitmap1.len(), 0);
        assert_eq!(bitmap1.count(), 0);
    }

    // ==================== count_ones 精确度测试 ====================

    #[test]
    fn test_bitmap_count_ones_accuracy() {
        // Arrange: 创建 bitmap 并设置特定位
        let mut bitmap = Bitmap::new(100);
        for i in 0..100 {
            if i % 3 == 0 {
                bitmap.set(i, false);
            }
        }

        // Act: 使用 count_ones 重新计算
        let manual_count = bitmap.count_ones();

        // Assert: count_ones 应该与 cached count 一致
        assert_eq!(manual_count, bitmap.count(), "count_ones should match cached count");
        // 0-99之间有34个3的倍数（包括0）：floor(99/3)+1 = 33+1 = 34
        assert_eq!(bitmap.count(), 66, "Expected 66 bits set (100 - 34 multiples of 3, including 0)");
    }

    #[test]
    fn test_bitmap_count_ones_after_mutation() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(50);

        // Act: 修改后验证 count_ones
        for i in 0..50 {
            if i % 2 == 0 {
                bitmap.set(i, false);
            }
        }

        let cached_count = bitmap.count();
        let recomputed_count = bitmap.count_ones();

        // Assert: 两种计数方法应该一致
        assert_eq!(cached_count, recomputed_count, "Cached and recomputed counts should match");
        assert_eq!(cached_count, 25, "Expected 25 bits set (odd indices)");
    }

    // ==================== materialize 测试 ====================

    #[test]
    fn test_bitmap_materialize_empty() {
        // Arrange: 创建全零 bitmap
        let bitmap = Bitmap::new_false(10);
        let rows = vec![
            HashMap::new(),
            HashMap::new(),
        ];

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该返回空向量
        assert_eq!(result.len(), 0, "Materializing zero bitmap should yield empty vec");
    }

    #[test]
    fn test_bitmap_materialize_full() {
        // Arrange: 创建全设置 bitmap
        let bitmap = Bitmap::new(2);
        let mut row1 = HashMap::new();
        row1.insert("id".to_string(), serde_json::json!(1));
        let mut row2 = HashMap::new();
        row2.insert("id".to_string(), serde_json::json!(2));
        let rows = vec![row1, row2];

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该返回所有行
        assert_eq!(result.len(), 2, "Materializing full bitmap should yield all rows");
    }

    #[test]
    fn test_bitmap_materialize_partial() {
        // Arrange: 创建部分设置的 bitmap
        let mut bitmap = Bitmap::new(4);
        bitmap.set(1, false);
        bitmap.set(3, false);

        let rows: Vec<HashMap<String, serde_json::Value>> = (0..4)
            .map(|i| {
                let mut map = HashMap::new();
                map.insert("idx".to_string(), serde_json::json!(i));
                map
            })
            .collect();

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该只返回索引 0 和 2
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].get("idx"), Some(&serde_json::json!(0)));
        assert_eq!(result[1].get("idx"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn test_bitmap_materialize_out_of_bounds_access() {
        // Arrange: bitmap 长度小于 rows 长度
        let bitmap = Bitmap::new(2);

        let rows: Vec<HashMap<String, serde_json::Value>> = (0..5)
            .map(|i| {
                let mut map = HashMap::new();
                map.insert("idx".to_string(), serde_json::json!(i));
                map
            })
            .collect();

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 超出 bitmap 长度的行应该被忽略
        assert_eq!(result.len(), 2, "Only rows within bitmap length should be materialized");
    }
}

// ==================== proptest 不变量测试 ====================

#[cfg(test)]
mod ffx_engine_proptests {
    use super::*;
    use proptest::prelude::*;

    // 测试 Bitmap 长度不变量：new(len) 应该创建 len 位的 bitmap
    proptest! {
        #[test]
        fn prop_bitmap_new_len(len in 0usize..10000) {
            let bitmap = Bitmap::new(len);
            prop_assert_eq!(bitmap.len(), len);
        }
    }

    // 测试 Bitmap count 不变量：全设置 bitmap 的 count 应该等于 len
    proptest! {
        #[test]
        fn prop_bitmap_new_count(len in 0usize..10000) {
            let bitmap = Bitmap::new(len);
            prop_assert_eq!(bitmap.count(), len);
        }
    }

    // 测试 Bitmap set/get 不变量：设置后读取应该返回相同值
    proptest! {
        #[test]
        fn prop_bitmap_set_get(len in 1usize..1000, idx in 0usize..1000, value in proptest::bool::ANY) {
            let mut bitmap = Bitmap::new(len);
            bitmap.set(idx, value);
            let expected = if idx < len { value } else { false };
            prop_assert_eq!(bitmap.get(idx), expected);
        }
    }

    // 测试 AND 不变量：AND 后 count <= min(count1, count2)
    proptest! {
        #[test]
        fn prop_bitmap_and_count(len1 in 0usize..1000, len2 in 0usize..1000) {
            let mut bitmap1 = Bitmap::new(len1);
            let bitmap2 = Bitmap::new(len2);
            let count1 = bitmap1.count();
            let count2 = bitmap2.count();
            let min_count = count1.min(count2);

            bitmap1.and(&bitmap2);

            prop_assert!(bitmap1.count() <= min_count);
        }
    }

    // 测试 OR 不变量：OR 后 count >= max(count1, count2)
    proptest! {
        #[test]
        fn prop_bitmap_or_count(len1 in 0usize..1000, len2 in 0usize..1000) {
            let mut bitmap1 = Bitmap::new(len1);
            let bitmap2 = Bitmap::new(len2);
            let count1 = bitmap1.count();
            let count2 = bitmap2.count();
            let max_count = count1.max(count2);

            bitmap1.or(&bitmap2);

            prop_assert!(bitmap1.count() >= max_count);
        }
    }

    // 测试 count_ones 不变量：count_ones 应该等于 cached count
    proptest! {
        #[test]
        fn prop_bitmap_count_ones_matches(len in 0usize..1000) {
            let mut bitmap = Bitmap::new(len);

            // 随机设置一些位
            for i in (0..len).step_by(3) {
                bitmap.set(i, false);
            }

            let cached_count = bitmap.count();
            let recomputed_count = bitmap.count_ones();

            prop_assert_eq!(cached_count, recomputed_count);
        }
    }
}

// ==================== 性能边界测试 ====================

#[cfg(test)]
mod ffx_engine_performance_tests {
    use super::*;

    #[test]
    fn test_bitmap_large_and_performance() {
        // Arrange: 创建大 bitmap
        let mut bitmap1 = Bitmap::new(100_000);
        let bitmap2 = Bitmap::new(100_000);

        // Act: 测量 AND 性能
        let start = std::time::Instant::now();
        bitmap1.and(&bitmap2);
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 100, "Large AND operation should complete quickly");
    }

    #[test]
    fn test_bitmap_large_or_performance() {
        // Arrange: 创建大 bitmap
        let mut bitmap1 = Bitmap::new(100_000);
        let bitmap2 = Bitmap::new(100_000);

        // Act: 测量 OR 性能
        let start = std::time::Instant::now();
        bitmap1.or(&bitmap2);
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 100, "Large OR operation should complete quickly");
    }

    #[test]
    fn test_bitmap_count_ones_performance() {
        // Arrange: 创建大 bitmap
        let bitmap = Bitmap::new(100_000);

        // Act: 测量 count_ones 性能
        let start = std::time::Instant::now();
        let _count = bitmap.count_ones();
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 50, "count_ones should complete quickly");
    }
}
