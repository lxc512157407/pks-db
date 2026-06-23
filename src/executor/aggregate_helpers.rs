//! 聚合辅助函数 - 从 aggregate.rs 拆分出的纯函数

use crate::protocol::{AggregateFunction, AggregateSpec};
use crate::storage::approximate_query::{
    approx_avg, approx_count, approx_count_distinct, approx_sum, ApproxParams,
};
use crate::storage::pks_backend::Row;
use serde_json::{json, Value};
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
pub(super) fn matches_having(
    result_row: &HashMap<String, Value>,
    having: &HashMap<String, Value>,
) -> bool {
    having.iter().all(|(k, v)| {
        let rv = match result_row.get(k) {
            Some(rv) => rv,
            None => return false,
        };
        if let Some(obj) = v.as_object() {
            for (op, threshold) in obj {
                let rv_num = rv.as_f64();
                let th_num = threshold.as_f64();
                match (op.as_str(), rv_num, th_num) {
                    (">=", Some(r), Some(t)) if r < t => return false,
                    (">", Some(r), Some(t)) if r <= t => return false,
                    ("<=", Some(r), Some(t)) if r > t => return false,
                    ("<", Some(r), Some(t)) if r >= t => return false,
                    ("!=", Some(r), Some(t)) if (r - t).abs() < f64::EPSILON => return false,
                    ("=", Some(r), Some(t)) if (r - t).abs() >= f64::EPSILON => return false,
                    ("$gte", Some(r), Some(t)) if r < t => return false,
                    ("$gt", Some(r), Some(t)) if r <= t => return false,
                    ("$lte", Some(r), Some(t)) if r > t => return false,
                    ("$lt", Some(r), Some(t)) if r >= t => return false,
                    ("$ne", Some(r), Some(t)) if (r - t).abs() < f64::EPSILON => return false,
                    ("$eq", Some(r), Some(t)) if (r - t).abs() >= f64::EPSILON => return false,
                    _ => {}
                }
            }
            true
        } else {
            rv == v
        }
    })
}

// ── 结果构建 ───────────────────────────────────────────────────

/// 将行转换为近似聚合模块可消费的 JSON 对象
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
