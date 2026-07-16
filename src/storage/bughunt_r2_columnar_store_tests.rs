//! BugHunt-R2: columnar_store 边界/异常测试
//!
//! 目标：用混合类型值、截断范围、极端值测出 compare_values / scan_range /
//! ColumnarTable / ColumnBlock 中的真实 bug 和 panic。
//!
//! 已发现 bug：
//! - BUG-7: compare_values 跨类型比较返回 Equal（影响 Min/Max 聚合正确性）
//! - BUG-10: ColumnBlock::scan_range(start, end) 当 end < start 时 slice 越界 panic

use crate::storage::columnar_store::{
    Aggregation, ColumnBlock, ColumnDef, ColumnType, ColumnValue, ColumnarSchema, ColumnarTable,
    compare_values, values_equal,
};
use std::cmp::Ordering;
use std::collections::HashMap;

// ========================================================================
// Helper: 构建简单 schema
// ========================================================================

fn make_schema(name: &str, cols: &[(&str, ColumnType)]) -> ColumnarSchema {
    ColumnarSchema {
        table_name: name.to_string(),
        columns: cols
            .iter()
            .map(|(n, t)| ColumnDef {
                name: n.to_string(),
                col_type: t.clone(),
                nullable: true,
            })
            .collect(),
    }
}

fn make_row(pairs: &[(&str, ColumnValue)]) -> HashMap<String, ColumnValue> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .collect()
}

// ========================================================================
// compare_values: 跨类型比较 BUG-7
// ========================================================================

#[test]
fn bughunt_compare_int64_vs_float64_should_not_be_equal() {
    // BUG-7: Int64(1) vs Float64(1.0) 返回 Equal → Min/Max 聚合错误
    // 修复后应返回确定性排序（按类型 rank 排序）
    let result = compare_values(&ColumnValue::Int64(1), &ColumnValue::Float64(1.0));
    assert_ne!(
        result,
        Ordering::Equal,
        "跨类型比较不应返回 Equal，否则 Min/Max 聚合会出 bug"
    );
}

#[test]
fn bughunt_compare_int64_vs_string_should_not_be_equal() {
    let result = compare_values(
        &ColumnValue::Int64(42),
        &ColumnValue::String("hello".to_string()),
    );
    assert_ne!(result, Ordering::Equal, "Int64 vs String 不应返回 Equal");
}

#[test]
fn bughunt_compare_string_vs_bool_should_not_be_equal() {
    let result = compare_values(
        &ColumnValue::String("a".to_string()),
        &ColumnValue::Bool(true),
    );
    assert_ne!(result, Ordering::Equal, "String vs Bool 不应返回 Equal");
}

#[test]
fn bughunt_compare_null_vs_int64_should_not_be_equal() {
    let result = compare_values(&ColumnValue::Null, &ColumnValue::Int64(0));
    assert_ne!(result, Ordering::Equal, "Null vs Int64 不应返回 Equal");
}

#[test]
fn bughunt_compare_cross_type_is_consistent() {
    // 修复后跨类型比较应满足一致性：a < b ⟹ b > a
    let a = ColumnValue::Int64(1);
    let b = ColumnValue::String("x".to_string());
    let ab = compare_values(&a, &b);
    let ba = compare_values(&b, &a);
    assert_eq!(
        ab.reverse(),
        ba,
        "跨类型比较应满足对称性：a.cmp(b).reverse() == b.cmp(a)"
    );
}

#[test]
fn bughunt_compare_same_type_int64() {
    assert_eq!(
        compare_values(&ColumnValue::Int64(1), &ColumnValue::Int64(2)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Int64(2), &ColumnValue::Int64(1)),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(&ColumnValue::Int64(5), &ColumnValue::Int64(5)),
        Ordering::Equal
    );
}

#[test]
fn bughunt_compare_same_type_float64() {
    assert_eq!(
        compare_values(&ColumnValue::Float64(1.5), &ColumnValue::Float64(2.5)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Float64(2.5), &ColumnValue::Float64(1.5)),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(&ColumnValue::Float64(1.0), &ColumnValue::Float64(1.0)),
        Ordering::Equal
    );
}

#[test]
fn bughunt_compare_float64_nan() {
    // NaN partial_cmp 返回 None → unwrap_or(Equal) → Equal
    let result = compare_values(&ColumnValue::Float64(f64::NAN), &ColumnValue::Float64(1.0));
    assert_eq!(result, Ordering::Equal, "NaN partial_cmp 返回 None → Equal");
}

#[test]
fn bughunt_compare_float64_infinities() {
    assert_eq!(
        compare_values(
            &ColumnValue::Float64(f64::NEG_INFINITY),
            &ColumnValue::Float64(f64::INFINITY)
        ),
        Ordering::Less
    );
    assert_eq!(
        compare_values(
            &ColumnValue::Float64(f64::INFINITY),
            &ColumnValue::Float64(f64::NEG_INFINITY)
        ),
        Ordering::Greater
    );
}

#[test]
fn bughunt_compare_same_type_string() {
    assert_eq!(
        compare_values(
            &ColumnValue::String("abc".to_string()),
            &ColumnValue::String("abd".to_string())
        ),
        Ordering::Less
    );
    assert_eq!(
        compare_values(
            &ColumnValue::String("z".to_string()),
            &ColumnValue::String("a".to_string())
        ),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(
            &ColumnValue::String("hello".to_string()),
            &ColumnValue::String("hello".to_string())
        ),
        Ordering::Equal
    );
}

#[test]
fn bughunt_compare_same_type_bool() {
    assert_eq!(
        compare_values(&ColumnValue::Bool(false), &ColumnValue::Bool(true)),
        Ordering::Less
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(false)),
        Ordering::Greater
    );
    assert_eq!(
        compare_values(&ColumnValue::Bool(true), &ColumnValue::Bool(true)),
        Ordering::Equal
    );
}

// ========================================================================
// compare_values: Min/Max 聚合受跨类型 bug 影响
// ========================================================================

#[test]
fn bughunt_min_aggregation_mixed_types_bug() {
    // BUG-7 的实际影响：当列中存在混合类型时，Min 返回错误的值
    // 构造一个 Int64 和 String 混合的列
    let schema = make_schema("test", &[("col", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("col", ColumnValue::Int64(42))]));
    table.insert_row(make_row(&[("col", ColumnValue::String("aaa".to_string()))]));
    table.insert_row(make_row(&[("col", ColumnValue::Int64(5))]));

    let min_val = table.aggregate("col", &Aggregation::Min);
    assert!(min_val.is_some(), "Min 应返回 Some");
    // 修复后，Int64(5) 应为最小值（Int64 < String）
    match min_val.unwrap() {
        ColumnValue::Int64(v) => assert_eq!(v, 5, "Min 应返回 Int64(5)，而非被跨类型 Equal 干扰"),
        other => panic!("Min 应返回 Int64(5)，实际返回 {:?}", other),
    }
}

#[test]
fn bughunt_max_aggregation_mixed_types_bug() {
    let schema = make_schema("test", &[("col", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("col", ColumnValue::Int64(1))]));
    table.insert_row(make_row(&[("col", ColumnValue::String("zzz".to_string()))]));
    table.insert_row(make_row(&[("col", ColumnValue::Int64(99))]));

    let max_val = table.aggregate("col", &Aggregation::Max);
    assert!(max_val.is_some());
    // 修复后，String("zzz") 应为最大值（String > Int64）
    match max_val.unwrap() {
        ColumnValue::String(s) => assert_eq!(s, "zzz", "Max 应返回 String(\"zzz\")"),
        other => panic!("Max 应返回 String(\"zzz\")，实际返回 {:?}", other),
    }
}

// ========================================================================
// values_equal: 边界
// ========================================================================

#[test]
fn bughunt_values_equal_cross_type_false() {
    assert!(!values_equal(
        &ColumnValue::Int64(1),
        &ColumnValue::Float64(1.0)
    ));
    assert!(!values_equal(
        &ColumnValue::Int64(1),
        &ColumnValue::String("1".to_string())
    ));
    assert!(!values_equal(
        &ColumnValue::Bool(true),
        &ColumnValue::Int64(1)
    ));
    assert!(!values_equal(&ColumnValue::Null, &ColumnValue::Int64(0)));
}

#[test]
fn bughunt_values_equal_same_type() {
    assert!(values_equal(
        &ColumnValue::Int64(42),
        &ColumnValue::Int64(42)
    ));
    assert!(!values_equal(
        &ColumnValue::Int64(42),
        &ColumnValue::Int64(43)
    ));
    assert!(values_equal(&ColumnValue::Null, &ColumnValue::Null));
    assert!(values_equal(
        &ColumnValue::String("abc".to_string()),
        &ColumnValue::String("abc".to_string())
    ));
}

// ========================================================================
// ColumnValue::as_f64 精度边界
// ========================================================================

#[test]
fn bughunt_as_f64_large_int64_precision_loss() {
    // i64::MAX = 9223372036854775807, as f64 = 9223372036854775808.0 (精度丢失)
    let val = ColumnValue::Int64(i64::MAX);
    let f = val.as_f64().unwrap();
    // f64 精度只能表示 ~2^52 精确整数，i64::MAX 超出此范围
    assert_eq!(
        f as i64,
        i64::MAX,
        "i64::MAX 转 f64 再转回 i64 可能丢失精度"
    );
    // 实际上 f != i64::MAX as f64，因为 f64 无法精确表示 i64::MAX
    // 这是已知的精度限制，不是 panic bug
}

#[test]
fn bughunt_as_f64_from_int64() {
    assert_eq!(ColumnValue::Int64(42).as_f64(), Some(42.0));
    assert_eq!(ColumnValue::Int64(0).as_f64(), Some(0.0));
    assert_eq!(ColumnValue::Int64(-1).as_f64(), Some(-1.0));
}

#[test]
fn bughunt_as_f64_from_float64() {
    assert_eq!(ColumnValue::Float64(3.14).as_f64(), Some(3.14));
}

#[test]
fn bughunt_as_f64_from_non_numeric() {
    assert_eq!(ColumnValue::String("abc".to_string()).as_f64(), None);
    assert_eq!(ColumnValue::Bool(true).as_f64(), None);
    assert_eq!(ColumnValue::Null.as_f64(), None);
}

// ========================================================================
// ColumnBlock::scan_range BUG-10
// ========================================================================

#[test]
fn bughunt_scan_range_end_less_than_start_no_panic() {
    // BUG-10: scan_range(5, 3) 时 data[5..3] 越界 panic
    // 修复后应安全返回空 Vec
    let mut block = ColumnBlock::new();
    for i in 0..10 {
        block.push(ColumnValue::Int64(i as i64));
    }
    let result = block.scan_range(5, 3);
    assert!(
        result.is_empty(),
        "scan_range(start=5, end=3) 应返回空 Vec，而非 panic"
    );
}

#[test]
fn bughunt_scan_range_equal_start_end() {
    let mut block = ColumnBlock::new();
    for i in 0..10 {
        block.push(ColumnValue::Int64(i as i64));
    }
    // start == end → 空范围，应返回空
    let result = block.scan_range(3, 3);
    assert!(result.is_empty());
}

#[test]
fn bughunt_scan_range_valid_range() {
    let mut block = ColumnBlock::new();
    for i in 0..10 {
        block.push(ColumnValue::Int64(i as i64));
    }
    let result = block.scan_range(2, 5);
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].0, 2);
    assert_eq!(result[1].0, 3);
    assert_eq!(result[2].0, 4);
}

#[test]
fn bughunt_scan_range_end_beyond_data() {
    let mut block = ColumnBlock::new();
    for i in 0..5 {
        block.push(ColumnValue::Int64(i as i64));
    }
    // end 超出数据长度，应被 clamp
    let result = block.scan_range(2, 100);
    assert_eq!(result.len(), 3);
}

#[test]
fn bughunt_scan_range_start_beyond_data() {
    let mut block = ColumnBlock::new();
    for i in 0..5 {
        block.push(ColumnValue::Int64(i as i64));
    }
    let result = block.scan_range(100, 200);
    assert!(result.is_empty());
}

#[test]
fn bughunt_scan_range_empty_block() {
    let block = ColumnBlock::new();
    let result = block.scan_range(0, 10);
    assert!(result.is_empty());
}

#[test]
fn bughunt_scan_range_zero_zero() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(42));
    let result = block.scan_range(0, 0);
    assert!(result.is_empty());
}

// ========================================================================
// ColumnBlock: push / is_full / get / filter 边界
// ========================================================================

#[test]
fn bughunt_block_get_out_of_bounds() {
    let block = ColumnBlock::new();
    assert!(block.get(0).is_none());
}

#[test]
fn bughunt_block_get_valid() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Int64(42));
    assert!(block.get(0).is_some());
    assert_eq!(*block.get(0).unwrap(), ColumnValue::Int64(42));
    assert!(block.get(1).is_none());
}

#[test]
fn bughunt_block_push_null() {
    let mut block = ColumnBlock::new();
    block.push(ColumnValue::Null);
    assert_eq!(block.row_count, 1);
    assert!(block.null_bitmap[0]);
}

#[test]
fn bughunt_block_filter_empty() {
    let block = ColumnBlock::new();
    let result: Vec<usize> = block.filter(|_| true);
    assert!(result.is_empty());
}

#[test]
fn bughunt_block_filter_all_match() {
    let mut block = ColumnBlock::new();
    for i in 0..5 {
        block.push(ColumnValue::Int64(i as i64));
    }
    let result = block.filter(|_| true);
    assert_eq!(result.len(), 5);
}

#[test]
fn bughunt_block_filter_none_match() {
    let mut block = ColumnBlock::new();
    for _ in 0..5 {
        block.push(ColumnValue::Int64(42));
    }
    let result = block.filter(|v| matches!(v, ColumnValue::String(_)));
    assert!(result.is_empty());
}

// ========================================================================
// ColumnarTable: insert / get_row / scan_column 边界
// ========================================================================

#[test]
fn bughunt_table_get_row_out_of_bounds() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert!(table.get_row(0).is_none());
}

#[test]
fn bughunt_table_insert_and_get() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Int64(42))]));
    let row = table.get_row(0).unwrap();
    assert_eq!(row.get("a"), Some(&ColumnValue::Int64(42)));
}

#[test]
fn bughunt_table_insert_missing_column_defaults_null() {
    // 插入时缺少某列，应默认填充 Null
    let schema = make_schema("t", &[("a", ColumnType::Int64), ("b", ColumnType::String)]);
    let mut table = ColumnarTable::new(schema);
    // 只提供 "a"，缺少 "b"
    table.insert_row(make_row(&[("a", ColumnValue::Int64(1))]));
    let row = table.get_row(0).unwrap();
    assert_eq!(row.get("a"), Some(&ColumnValue::Int64(1)));
    assert_eq!(row.get("b"), Some(&ColumnValue::Null));
}

#[test]
fn bughunt_table_scan_nonexistent_column() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    let result = table.scan_column("nonexistent");
    assert!(result.is_empty());
}

#[test]
fn bughunt_table_filter_scan_nonexistent_column() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    let result = table.filter_scan("nonexistent", |_| true);
    assert!(result.is_empty());
}

#[test]
fn bughunt_table_aggregate_nonexistent_column() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    // Count 对不存在的列返回 Some(0)，其他聚合返回 Some(初始值) 或 None
    let count = table.aggregate("nonexistent", &Aggregation::Count);
    assert_eq!(count, Some(ColumnValue::Int64(0)));
}

// ========================================================================
// ColumnarTable: 聚合边界
// ========================================================================

#[test]
fn bughunt_aggregate_count_empty_column() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert_eq!(
        table.aggregate("a", &Aggregation::Count),
        Some(ColumnValue::Int64(0))
    );
}

#[test]
fn bughunt_aggregate_avg_empty_returns_none() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert_eq!(table.aggregate("a", &Aggregation::Avg), None);
}

#[test]
fn bughunt_aggregate_min_all_null_returns_none() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    assert_eq!(table.aggregate("a", &Aggregation::Min), None);
}

#[test]
fn bughunt_aggregate_max_all_null_returns_none() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    assert_eq!(table.aggregate("a", &Aggregation::Max), None);
}

#[test]
fn bughunt_aggregate_sum_int64() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Int64(10))]));
    table.insert_row(make_row(&[("a", ColumnValue::Int64(20))]));
    table.insert_row(make_row(&[("a", ColumnValue::Int64(30))]));
    let sum = table.aggregate("a", &Aggregation::Sum);
    assert_eq!(sum, Some(ColumnValue::Float64(60.0)));
}

#[test]
fn bughunt_aggregate_sum_with_nulls() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Int64(10))]));
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    table.insert_row(make_row(&[("a", ColumnValue::Int64(20))]));
    let sum = table.aggregate("a", &Aggregation::Sum);
    assert_eq!(sum, Some(ColumnValue::Float64(30.0)));
}

#[test]
fn bughunt_aggregate_count_distinct() {
    let schema = make_schema("t", &[("a", ColumnType::String)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::String("x".to_string()))]));
    table.insert_row(make_row(&[("a", ColumnValue::String("x".to_string()))]));
    table.insert_row(make_row(&[("a", ColumnValue::String("y".to_string()))]));
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    let distinct = table.aggregate("a", &Aggregation::CountDistinct);
    assert_eq!(distinct, Some(ColumnValue::Int64(2))); // "x" 和 "y"
}

#[test]
fn bughunt_aggregate_count_non_null() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Int64(1))]));
    table.insert_row(make_row(&[("a", ColumnValue::Null)]));
    table.insert_row(make_row(&[("a", ColumnValue::Int64(2))]));
    assert_eq!(
        table.aggregate("a", &Aggregation::CountNonNull),
        Some(ColumnValue::Int64(2))
    );
}

// ========================================================================
// ColumnarTable: filter_scan_with_range 边界
// ========================================================================

#[test]
fn bughunt_filter_scan_with_range_basic() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    for i in 0..10 {
        table.insert_row(make_row(&[("a", ColumnValue::Int64(i))]));
    }
    let result = table.filter_scan_with_range("a", &ColumnValue::Int64(3), &ColumnValue::Int64(7));
    assert_eq!(result.len(), 5); // 3,4,5,6,7
}

#[test]
fn bughunt_filter_scan_with_range_empty_table() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    let result = table.filter_scan_with_range("a", &ColumnValue::Int64(0), &ColumnValue::Int64(10));
    assert!(result.is_empty());
}

#[test]
fn bughunt_filter_scan_with_range_nonexistent_column() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    let result = table.filter_scan_with_range(
        "nonexistent",
        &ColumnValue::Int64(0),
        &ColumnValue::Int64(10),
    );
    assert!(result.is_empty());
}

// ========================================================================
// ColumnarTable: multi_column_filter 边界
// ========================================================================

#[test]
fn bughunt_multi_column_filter_empty_filters() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    for i in 0..5 {
        table.insert_row(make_row(&[("a", ColumnValue::Int64(i))]));
    }
    let filters: Vec<(_, Box<dyn Fn(&ColumnValue) -> bool>)> = vec![];
    let result = table.multi_column_filter(&filters);
    assert_eq!(result.len(), 5); // 无过滤条件 → 全部匹配
}

#[test]
fn bughunt_multi_column_filter_intersection() {
    let schema = make_schema("t", &[("a", ColumnType::Int64), ("b", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    for i in 0..10 {
        table.insert_row(make_row(&[
            ("a", ColumnValue::Int64(i)),
            ("b", ColumnValue::Int64(i * 2)),
        ]));
    }
    let filters: Vec<(_, Box<dyn Fn(&ColumnValue) -> bool>)> = vec![
        (
            "a".to_string(),
            Box::new(|v| matches!(v, ColumnValue::Int64(x) if *x >= 3)),
        ),
        (
            "b".to_string(),
            Box::new(|v| matches!(v, ColumnValue::Int64(x) if *x <= 10)),
        ),
    ];
    let result = table.multi_column_filter(&filters);
    // a >= 3 AND b <= 10 → a in [3,4,5], b in [6,8,10] → rows 3,4,5
    assert_eq!(result.len(), 3);
}

// ========================================================================
// ColumnarTable: batch insert
// ========================================================================

#[test]
fn bughunt_insert_batch_empty() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_batch(vec![]);
    assert_eq!(table.row_count(), 0);
}

#[test]
fn bughunt_insert_batch_multiple() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    let rows: Vec<HashMap<String, ColumnValue>> = (0..5)
        .map(|i| make_row(&[("a", ColumnValue::Int64(i))]))
        .collect();
    table.insert_batch(rows);
    assert_eq!(table.row_count(), 5);
}

// ========================================================================
// ColumnarTable: column_stats
// ========================================================================

#[test]
fn bughunt_column_stats_nonexistent() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert!(table.column_stats("nonexistent").is_empty());
}

#[test]
fn bughunt_column_stats_valid() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let mut table = ColumnarTable::new(schema);
    table.insert_row(make_row(&[("a", ColumnValue::Int64(1))]));
    table.finalize();
    let stats = table.column_stats("a");
    assert!(!stats.is_empty());
    assert_eq!(stats[0].row_count, 1);
}

// ========================================================================
// ColumnarTable: get_column
// ========================================================================

#[test]
fn bughunt_get_column_valid() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert!(table.get_column("a").is_some());
}

#[test]
fn bughunt_get_column_nonexistent() {
    let schema = make_schema("t", &[("a", ColumnType::Int64)]);
    let table = ColumnarTable::new(schema);
    assert!(table.get_column("nonexistent").is_none());
}
