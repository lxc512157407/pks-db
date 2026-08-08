//! 聚合辅助函数 - 从 aggregate.rs 拆分出的纯函数

use crate::protocol::{AggregateFunction, AggregateSpec};
#[cfg(feature = "approx-query")]
use crate::storage::approximate_query::{
    ApproxParams, approx_avg, approx_count, approx_count_distinct, approx_sum,
};
use crate::storage::pks_backend::Row;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

// ── 行数据聚合访问抽象 ───────────────────────────────────────────

/// 分组类型：GROUP BY 字段键 → 行引用列表
pub(super) type GroupedRows<'a> = HashMap<Vec<(String, Value)>, Vec<&'a HashMap<String, Value>>>;

/// 可聚合的行类型：提供按字段名取数值的能力。
trait Aggregatable {
    /// 返回指定字段的 f64 数值；字段缺失或非数值时返回 None。
    fn numeric_field(&self, field: &str) -> Option<f64>;
    fn json_field(&self, field: &str) -> Option<Value>;
}

impl Aggregatable for Row {
    #[inline]
    fn numeric_field(&self, field: &str) -> Option<f64> {
        self.get(field).and_then(|v| v.as_f64())
    }

    #[inline]
    fn json_field(&self, field: &str) -> Option<Value> {
        self.get(field).map(|v| v.to_json_value())
    }
}

impl Aggregatable for HashMap<String, Value> {
    #[inline]
    fn numeric_field(&self, field: &str) -> Option<f64> {
        self.get(field).and_then(|v| v.as_f64())
    }

    #[inline]
    fn json_field(&self, field: &str) -> Option<Value> {
        self.get(field).cloned()
    }
}

// ── 聚合计算（泛型实现）────────────────────────────────────────

/// 泛型聚合计算：对任意支持 Aggregatable 的行集合执行单个聚合函数。
fn compute_agg_value_generic<R: Aggregatable + ?Sized>(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&R],
) -> Value {
    let f = field.unwrap_or("");
    match function {
        AggregateFunction::Count => json!(group_rows.len() as u64),
        AggregateFunction::CountDistinct => {
            let distinct: HashSet<String> = group_rows
                .iter()
                .filter_map(|r| r.json_field(f))
                .filter_map(|v| serde_json::to_string(&v).ok())
                .collect();
            json!(distinct.len() as u64)
        }
        AggregateFunction::Sum => {
            let values: Vec<f64> = group_rows
                .iter()
                .filter_map(|r| r.numeric_field(f))
                .collect();
            if values.is_empty() {
                json!(Value::Null)
            } else {
                json!(values.iter().sum::<f64>())
            }
        }
        AggregateFunction::Avg => {
            let values: Vec<f64> = group_rows
                .iter()
                .filter_map(|r| r.numeric_field(f))
                .collect();
            if values.is_empty() {
                json!(Value::Null)
            } else {
                json!(values.iter().sum::<f64>() / values.len() as f64)
            }
        }
        AggregateFunction::Max => {
            let max = group_rows
                .iter()
                .filter_map(|r| r.numeric_field(f))
                .fold(f64::NEG_INFINITY, f64::max);
            if max == f64::NEG_INFINITY {
                json!(Value::Null)
            } else {
                json!(max)
            }
        }
        AggregateFunction::Min => {
            let min = group_rows
                .iter()
                .filter_map(|r| r.numeric_field(f))
                .fold(f64::INFINITY, f64::min);
            if min == f64::INFINITY {
                json!(Value::Null)
            } else {
                json!(min)
            }
        }
    }
}

/// 对一组 Row 计算聚合值
pub(super) fn compute_agg_value(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&Row],
) -> Value {
    compute_agg_value_generic(function, field, group_rows)
}

/// 对 HashMap<String, Value> 类型的行计算聚合（JOIN 场景）
pub(super) fn compute_agg_value_joined(
    function: AggregateFunction,
    field: &str,
    group_rows: &[&HashMap<String, Value>],
) -> Value {
    compute_agg_value_generic(function, Some(field), group_rows)
}

// ── HAVING 过滤 ────────────────────────────────────────────────

/// 检查 HAVING 条件是否匹配（支持 SQL 和 MongoDB 风格运算符）
///
/// 编排逻辑（满足铁律 3）：每个字段的运算符比较委托给
/// `matches_having_field`，本函数仅做迭代与短路。
pub(super) fn matches_having(
    result_row: &HashMap<String, Value>,
    having: &HashMap<String, Value>,
) -> bool {
    having
        .iter()
        .all(|(k, v)| matches_having_field(result_row, k, v))
}

/// 检查单个 HAVING 字段是否匹配。
///
/// - 字段不存在 → 不匹配；
/// - 值为对象 → 逐运算符比较（SQL + MongoDB 风格），任一不满足即不匹配；
/// - 值为标量 → 直接相等比较。
fn matches_having_field(result_row: &HashMap<String, Value>, key: &str, expected: &Value) -> bool {
    let rv = match result_row.get(key) {
        Some(rv) => rv,
        None => return false,
    };
    let Some(obj) = expected.as_object() else {
        return rv == expected;
    };
    obj.iter()
        .all(|(op, threshold)| op_passes(op, rv, threshold))
}

/// 单个运算符判定（SQL 与 MongoDB 同语义成对出现）。
fn op_passes(op: &str, rv: &Value, threshold: &Value) -> bool {
    let (r, t) = match (rv.as_f64(), threshold.as_f64()) {
        (Some(r), Some(t)) => (r, t),
        // 非数值运算数：保守地视为通过（与原实现 `_ => {}` 一致，不阻断）。
        _ => return true,
    };
    match op {
        ">=" | "$gte" => r >= t,
        ">" | "$gt" => r > t,
        "<=" | "$lte" => r <= t,
        "<" | "$lt" => r < t,
        "!=" | "$ne" => (r - t).abs() >= f64::EPSILON,
        "=" | "$eq" => (r - t).abs() < f64::EPSILON,
        _ => true,
    }
}

// ── 结果构建 ───────────────────────────────────────────────────

/// 将行转换为近似聚合模块可消费的 JSON 对象
#[cfg(feature = "approx-query")]
fn rows_to_json_values(rows: &[Row]) -> Vec<Value> {
    rows.iter()
        .map(|row| {
            let mut obj = serde_json::Map::new();
            obj.insert("_id".into(), json!(row.key));
            for field in row.field_names.iter() {
                if let Some(value) = row.get(field) {
                    obj.insert(field.clone(), value.to_json_value());
                }
            }
            Value::Object(obj)
        })
        .collect()
}

/// 对大数据量无分组聚合执行近似聚合
#[cfg(feature = "approx-query")]
pub(super) fn build_approx_results(
    rows: &[Row],
    agg_spec: &AggregateSpec,
) -> Vec<HashMap<String, Value>> {
    let data = rows_to_json_values(rows);
    let params = ApproxParams::default();
    let mut result_row = HashMap::new();
    for agg in &agg_spec.aggregates {
        let alias = agg.alias.clone().unwrap_or_else(|| {
            format!("{:?}_{}", agg.function, agg.field.as_deref().unwrap_or("*"))
        });
        let value = match agg.function {
            AggregateFunction::Count => json!(approx_count(&data, &params).estimate),
            AggregateFunction::CountDistinct => json!(
                approx_count_distinct(&data, agg.field.as_deref().unwrap_or(""), &params).estimate
            ),
            AggregateFunction::Sum => {
                json!(approx_sum(&data, agg.field.as_deref().unwrap_or(""), &params).estimate)
            }
            AggregateFunction::Avg => {
                json!(approx_avg(&data, agg.field.as_deref().unwrap_or(""), &params).estimate)
            }
            _ => compute_agg_value(
                agg.function,
                agg.field.as_deref(),
                &rows.iter().collect::<Vec<_>>(),
            ),
        };
        result_row.insert(alias, value);
    }
    vec![result_row]
}

/// 对分组后的行执行聚合计算并应用 HAVING 过滤
pub(super) fn build_grouped_results(
    groups: &HashMap<Vec<(String, Value)>, Vec<&Row>>,
    agg_spec: &AggregateSpec,
) -> Vec<HashMap<String, Value>> {
    let mut result_data = Vec::new();
    for (group_key, group_rows) in groups {
        let mut result_row = HashMap::new();
        for (k, v) in group_key {
            result_row.insert(k.clone(), v.clone());
        }
        for agg_field in &agg_spec.aggregates {
            let alias = agg_field.alias.clone().unwrap_or_else(|| {
                format!(
                    "{:?}_{}",
                    agg_field.function,
                    agg_field.field.as_deref().unwrap_or("*")
                )
            });
            let agg_value =
                compute_agg_value(agg_field.function, agg_field.field.as_deref(), group_rows);
            result_row.insert(alias, agg_value);
        }
        if !agg_spec.having.is_empty() && !matches_having(&result_row, &agg_spec.having) {
            continue;
        }
        result_data.push(result_row);
    }
    result_data
}

#[cfg(test)]
#[path = "aggregate_helpers_tests.rs"]
mod tests;
