//! aggregate_helpers 单元测试（铁律 16：私有/pub(super) 纯函数 src/ 内嵌）。
//!
//! 覆盖 compute_agg_value（6 种聚合函数）+ matches_having（SQL/MongoDB 风格 HAVING）。
//! 经 `#[cfg(test)] #[path]` 挂载为 aggregate_helpers 子模块，super:: 访问私有项，
//! 不改任何可见性（铁律 16 §4 方案：私有函数内嵌测试优先于暴露）。

use super::{compute_agg_value, matches_having};
use crate::protocol::AggregateFunction;
use crate::storage::pks_backend::Row;
use serde_json::{Value, json};
use std::collections::HashMap;

/// 构造单字段 Row（key, field=val）。
fn row_with(key: i64, field: &str, val: Value) -> Row {
    let names = vec![field.to_string()];
    Row::from_hashmap(key, HashMap::from([(field.to_string(), val)]), &names)
}

// ===== compute_agg_value: 6 种聚合 =====

/// Count 返回行数（忽略字段）。
#[test]
fn count_returns_row_count() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(20));
    let rows: Vec<&Row> = vec![&r1, &r2];

    let result = compute_agg_value(AggregateFunction::Count, None, &rows);

    assert_eq!(result, json!(2));
}

/// CountDistinct 对字段值去重计数。
#[test]
fn count_distinct_dedupes_field_values() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(10)); // 重复值
    let r3 = row_with(3, "x", json!(20));
    let rows: Vec<&Row> = vec![&r1, &r2, &r3];

    let result = compute_agg_value(AggregateFunction::CountDistinct, Some("x"), &rows);

    assert_eq!(result, json!(2), "10/10/20 去重后应为 2");
}

/// Sum 累加数值字段。
#[test]
fn sum_sums_numeric_field_values() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(20));
    let rows: Vec<&Row> = vec![&r1, &r2];

    let result = compute_agg_value(AggregateFunction::Sum, Some("x"), &rows);

    assert_eq!(result, json!(30.0));
}

/// Sum 无数值时返回 Null。
#[test]
fn sum_returns_null_when_no_numeric_values() {
    let r1 = row_with(1, "x", json!("str")); // 非数值被跳过
    let rows: Vec<&Row> = vec![&r1];

    let result = compute_agg_value(AggregateFunction::Sum, Some("x"), &rows);

    assert_eq!(result, Value::Null, "无非数值可加时应返回 Null");
}

/// Avg 计算算术平均。
#[test]
fn avg_computes_arithmetic_mean() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(20));
    let rows: Vec<&Row> = vec![&r1, &r2];

    let result = compute_agg_value(AggregateFunction::Avg, Some("x"), &rows);

    assert_eq!(result, json!(15.0));
}

/// Max 返回最大数值。
#[test]
fn max_returns_largest_value() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(30));
    let r3 = row_with(3, "x", json!(20));
    let rows: Vec<&Row> = vec![&r1, &r2, &r3];

    let result = compute_agg_value(AggregateFunction::Max, Some("x"), &rows);

    assert_eq!(result, json!(30.0));
}

/// Min 返回最小数值。
#[test]
fn min_returns_smallest_value() {
    let r1 = row_with(1, "x", json!(10));
    let r2 = row_with(2, "x", json!(30));
    let rows: Vec<&Row> = vec![&r1, &r2];

    let result = compute_agg_value(AggregateFunction::Min, Some("x"), &rows);

    assert_eq!(result, json!(10.0));
}

/// Max 无数值时返回 Null（NEG_INFINITY 哨兵未替换）。
#[test]
fn max_returns_null_when_empty() {
    let rows: Vec<&Row> = vec![];

    let result = compute_agg_value(AggregateFunction::Max, Some("x"), &rows);

    assert_eq!(result, Value::Null);
}

// ===== matches_having: SQL + MongoDB 风格 HAVING =====

/// SQL 风格 >= 运算符通过。
#[test]
fn having_sql_operator_gte_passes() {
    let result_row = HashMap::from([("total".to_string(), json!(100))]);
    let having = HashMap::from([("total".to_string(), json!({">=": 50}))]);

    assert!(matches_having(&result_row, &having), "100 >= 50 应通过");
}

/// SQL >= 不满足时 HAVING 失败。
#[test]
fn having_sql_operator_gte_fails() {
    let result_row = HashMap::from([("total".to_string(), json!(10))]);
    let having = HashMap::from([("total".to_string(), json!({">=": 50}))]);

    assert!(!matches_having(&result_row, &having), "10 >= 50 应失败");
}

/// MongoDB 风格 $gt 运算符。
#[test]
fn having_mongodb_operator_dollar_gt() {
    let result_row = HashMap::from([("total".to_string(), json!(100))]);
    let having = HashMap::from([("total".to_string(), json!({"$gt": 50}))]);

    assert!(matches_having(&result_row, &having), "100 > 50 应通过");

    let having_fail = HashMap::from([("total".to_string(), json!({"$gt": 150}))]);
    assert!(
        !matches_having(&result_row, &having_fail),
        "100 > 150 应失败"
    );
}

/// HAVING 引用不存在的字段 → 失败。
#[test]
fn having_missing_field_returns_false() {
    let result_row = HashMap::from([("total".to_string(), json!(100))]);
    let having = HashMap::from([("missing".to_string(), json!({">=": 50}))]);

    assert!(!matches_having(&result_row, &having), "字段缺失应失败");
}

/// 标量 HAVING 值（非对象）用直接相等比较。
#[test]
fn having_scalar_value_uses_equality() {
    let result_row = HashMap::from([("status".to_string(), json!("ok"))]);
    let having_pass = HashMap::from([("status".to_string(), json!("ok"))]);
    let having_fail = HashMap::from([("status".to_string(), json!("err"))]);

    assert!(matches_having(&result_row, &having_pass));
    assert!(!matches_having(&result_row, &having_fail));
}

/// 多条件 HAVING 是 AND 语义（任一失败即整体失败）。
#[test]
fn having_multiple_conditions_are_anded() {
    let result_row = HashMap::from([
        ("total".to_string(), json!(100)),
        ("count".to_string(), json!(5)),
    ]);
    let both_pass = HashMap::from([
        ("total".to_string(), json!({">=": 50})),
        ("count".to_string(), json!({"$gte": 3})),
    ]);
    let one_fail = HashMap::from([
        ("total".to_string(), json!({">=": 50})),
        ("count".to_string(), json!({"$gte": 10})), // 5 < 10 失败
    ]);

    assert!(
        matches_having(&result_row, &both_pass),
        "两条件都满足应通过"
    );
    assert!(
        !matches_having(&result_row, &one_fail),
        "任一条件失败应整体失败"
    );
}

/// 非数值运算数保守通过（不阻断，与原实现一致）。
#[test]
fn having_non_numeric_value_passes_conservatively() {
    let result_row = HashMap::from([("name".to_string(), json!("alice"))]);
    // name 非数值，op_passes 对非数值返回 true（保守通过）
    let having = HashMap::from([("name".to_string(), json!({">=": 5}))]);

    assert!(
        matches_having(&result_row, &having),
        "非数值运算数应保守通过"
    );
}
