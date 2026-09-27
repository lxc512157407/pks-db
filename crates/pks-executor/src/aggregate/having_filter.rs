//! HAVING 过滤辅助（自 aggregate_helpers.rs 1:1 下沉）：matches_having_field/op_passes/rows_to_json。

//! 聚合辅助函数 - 从 aggregate.rs 拆分出的纯函数

use crate::protocol::{AggregateFunction, AggregateSpec};
#[cfg(feature = "approx-query")]
use crate::storage::approximate_query::{
    ApproxParams, approx_avg, approx_count, approx_count_distinct, approx_sum,
};
use crate::storage::pks_backend::Row;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use super::aggregate_helpers::{compute_agg_value, matches_having};

/// 检查单个 HAVING 字段是否匹配。
///
/// - 字段不存在 → 不匹配；
/// - 值为对象 → 逐运算符比较（SQL + MongoDB 风格），任一不满足即不匹配；
/// - 值为标量 → 直接相等比较。
pub(super) fn matches_having_field(result_row: &HashMap<String, Value>, key: &str, expected: &Value) -> bool {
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
pub(super) fn op_passes(op: &str, rv: &Value, threshold: &Value) -> bool {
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
pub(super) fn rows_to_json_values(rows: &[Row]) -> Vec<Value> {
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
