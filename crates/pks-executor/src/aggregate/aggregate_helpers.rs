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
    /// plan28：返回指定字段的定点数精确值（unscaled i128 + scale）。
    /// 仅 Decimal128 列返回 Some；其它数值列返回 None（走 f64 通道）。
    fn decimal_field(&self, field: &str) -> Option<(i128, u8)>;
    fn json_field(&self, field: &str) -> Option<Value>;
}

impl Aggregatable for Row {
    #[inline]
    fn numeric_field(&self, field: &str) -> Option<f64> {
        self.get(field).and_then(|v| v.as_f64())
    }

    #[inline]
    fn decimal_field(&self, field: &str) -> Option<(i128, u8)> {
        match self.get(field) {
            Some(crate::storage::pks_backend::CompactValue::Decimal128(v, s)) => Some((*v, *s)),
            _ => None,
        }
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
    fn decimal_field(&self, field: &str) -> Option<(i128, u8)> {
        // JOIN 行的 Value 边界不区分定点数（serde_json 无 i128），恒走 f64 通道
        let _ = field;
        None
    }

    #[inline]
    fn json_field(&self, field: &str) -> Option<Value> {
        self.get(field).cloned()
    }
}

// ── 聚合计算（泛型实现）────────────────────────────────────────

/// 泛型聚合计算：对任意支持 Aggregatable 的行集合执行单个聚合函数。
/// 复杂度来自 match 分支遍历所有 AggregateFunction 变体，属分发热路径。
#[allow(clippy::cognitive_complexity)]
fn compute_agg_value_generic<R: Aggregatable + ?Sized>(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&R],
) -> Value {
    let f = field.unwrap_or("");
    match function {
        AggregateFunction::Count => json!(group_rows.len() as u64),
        AggregateFunction::CountDistinct => {
            // BATCH-42-🟠-2：类型化判等（serde_json::Value 本身 Eq+Hash）——
            // 移除逐值 serde_json::to_string 文本序列化（二进制红线：查询热路径零 JSON 文本）。
            // 语义不变：Value 的 Eq 与其规范 JSON 序列化一致。（json_field 返回拥有值，
            // 无借用可提，HashSet<Value> 直接判等。）
            let distinct: HashSet<Value> = group_rows
                .iter()
                .filter_map(|r| r.json_field(f))
                .collect();
            json!(distinct.len() as u64)
        }
        AggregateFunction::Sum => {
            // plan28：定点数走 i128 精确累加（f64 尾数 52bit 会在 DECIMAL(18+,s)
            // SUM 时静默丢整数位）。任一行是 Decimal128 即 i128 通道；溢出/缩放
            // 失败退回 f64 通道（精度边界与声明一致）。
            let has_decimal = group_rows.iter().any(|r| r.decimal_field(f).is_some());
            let mut acc: Option<(i128, u8)> = None;
            let mut overflow = false;
            if has_decimal {
                for r in group_rows {
                    let Some((v, s)) = r.decimal_field(f) else {
                        continue;
                    };
                    match acc {
                        None => acc = Some((v, s)),
                        Some((a, a_scale)) => {
                            let target = a_scale.max(s);
                            match (
                                crate::storage::pks_backend::decimal::rescale_i128(
                                    a, a_scale, target,
                                ),
                                crate::storage::pks_backend::decimal::rescale_i128(v, s, target),
                            ) {
                                (Some(ra), Some(rv)) => match ra.checked_add(rv) {
                                    Some(sum) => acc = Some((sum, target)),
                                    None => {
                                        overflow = true;
                                        break;
                                    }
                                },
                                _ => {
                                    overflow = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if let (false, Some((sum, scale))) = (overflow, acc) {
                json!(crate::storage::pks_backend::decimal::format_decimal_i128(
                    sum, scale
                ))
            } else {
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
        }
        AggregateFunction::Avg => {
            // plan28：定点数 i128 累加 + scale+4 位精度除法（f64 通道保留为回退）
            let has_decimal = group_rows.iter().any(|r| r.decimal_field(f).is_some());
            let mut acc: Option<(i128, u8)> = None;
            let mut count: usize = 0;
            let mut overflow = false;
            if has_decimal {
                for r in group_rows {
                    let Some((v, s)) = r.decimal_field(f) else {
                        continue;
                    };
                    count += 1;
                    match acc {
                        None => acc = Some((v, s)),
                        Some((a, a_scale)) => {
                            let target = a_scale.max(s);
                            match (
                                crate::storage::pks_backend::decimal::rescale_i128(
                                    a, a_scale, target,
                                ),
                                crate::storage::pks_backend::decimal::rescale_i128(v, s, target),
                            ) {
                                (Some(ra), Some(rv)) => match ra.checked_add(rv) {
                                    Some(sum) => acc = Some((sum, target)),
                                    None => {
                                        overflow = true;
                                        break;
                                    }
                                },
                                _ => {
                                    overflow = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if let (false, Some((sum, scale)), false) = (overflow, acc, count == 0) {
                // 商保留 scale+4 位：如 7.5/2 @ scale 2 → 3.7500
                let out_scale = (scale + 4).min(37) as u32;
                let up = crate::storage::pks_backend::decimal::rescale_i128(sum, scale, out_scale as u8)
                    .unwrap_or(sum);
                let avg = up / count as i128;
                json!(crate::storage::pks_backend::decimal::format_decimal_i128(
                    avg,
                    out_scale as u8
                ))
            } else {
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
        }
        AggregateFunction::Max => {
            // plan28：定点数数值序（i128 归一 scale 后精确比较）
            if let Some(mx) = group_rows
                .iter()
                .filter_map(|r| r.decimal_field(f))
                .reduce(max_decimal)
            {
                json!(crate::storage::pks_backend::decimal::format_decimal_i128(
                    mx.0, mx.1
                ))
            } else {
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
        }
        AggregateFunction::Min => {
            // plan28：定点数数值序（i128 归一 scale 后精确比较）
            if let Some(mn) = group_rows
                .iter()
                .filter_map(|r| r.decimal_field(f))
                .reduce(min_decimal)
            {
                json!(crate::storage::pks_backend::decimal::format_decimal_i128(
                    mn.0, mn.1
                ))
            } else {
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
}

/// 跨 scale 定点数取大（rescale 失败回退 f64 比较）
fn max_decimal(a: (i128, u8), b: (i128, u8)) -> (i128, u8) {
    let target = a.1.min(b.1);
    match (
        crate::storage::pks_backend::decimal::rescale_i128(a.0, a.1, target),
        crate::storage::pks_backend::decimal::rescale_i128(b.0, b.1, target),
    ) {
        (Some(ra), Some(rb)) => {
            if ra >= rb {
                a
            } else {
                b
            }
        }
        _ => {
            let (fa, fb) = (a.0 as f64 / 10_f64.powi(a.1 as i32), b.0 as f64 / 10_f64.powi(b.1 as i32));
            if fa >= fb {
                a
            } else {
                b
            }
        }
    }
}

/// 跨 scale 定点数取小（与 max_decimal 对称）
fn min_decimal(a: (i128, u8), b: (i128, u8)) -> (i128, u8) {
    let target = a.1.min(b.1);
    match (
        crate::storage::pks_backend::decimal::rescale_i128(a.0, a.1, target),
        crate::storage::pks_backend::decimal::rescale_i128(b.0, b.1, target),
    ) {
        (Some(ra), Some(rb)) => {
            if ra <= rb {
                a
            } else {
                b
            }
        }
        _ => {
            let (fa, fb) = (a.0 as f64 / 10_f64.powi(a.1 as i32), b.0 as f64 / 10_f64.powi(b.1 as i32));
            if fa <= fb {
                a
            } else {
                b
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
