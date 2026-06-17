//! 聚合模块 - 负责 COUNT, SUM, AVG, MIN, MAX 等聚合操作

/// 分组类型：GROUP BY 字段键 → 行引用列表
type GroupedRows<'a> = HashMap<Vec<(String, Value)>, Vec<&'a HashMap<String, Value>>>;

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{AggregateFunction, AggregateSpec, DsqpRequest, DsqpResponse};
use crate::storage::approximate_query::{approx_avg, approx_count, approx_sum, ApproxParams};
use crate::storage::pks_backend::Row;
use serde_json::{json, Value};
use std::collections::HashMap;

// ── 辅助函数 ──────────────────────────────────────────────────────

/// 对一组行计算单个聚合函数的值
fn compute_agg_value(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&Row],
) -> Value {
    match function {
        AggregateFunction::Count => json!(group_rows.len() as u64),
        AggregateFunction::Sum => {
            let f = field.unwrap_or("");
            let sum: f64 = group_rows
                .iter()
                .filter_map(|r| r.get(f).and_then(|v| v.as_f64()))
                .sum();
            json!(sum)
        }
        AggregateFunction::Avg => {
            let f = field.unwrap_or("");
            let values: Vec<f64> = group_rows
                .iter()
                .filter_map(|r| r.get(f).and_then(|v| v.as_f64()))
                .collect();
            if values.is_empty() {
                json!(Value::Null)
            } else {
                json!(values.iter().sum::<f64>() / values.len() as f64)
            }
        }
        AggregateFunction::Max => {
            let f = field.unwrap_or("");
            let max = group_rows
                .iter()
                .filter_map(|r| r.get(f).and_then(|v| v.as_f64()))
                .fold(f64::NEG_INFINITY, f64::max);
            if max == f64::NEG_INFINITY {
                json!(Value::Null)
            } else {
                json!(max)
            }
        }
        AggregateFunction::Min => {
            let f = field.unwrap_or("");
            let min = group_rows
                .iter()
                .filter_map(|r| r.get(f).and_then(|v| v.as_f64()))
                .fold(f64::INFINITY, f64::min);
            if min == f64::INFINITY {
                json!(Value::Null)
            } else {
                json!(min)
            }
        }
    }
}

/// 对 HashMap<String, Value> 类型的行计算聚合（跨表 JOIN 用）
fn compute_agg_value_joined(
    function: AggregateFunction,
    field: &str,
    group_rows: &[&HashMap<String, Value>],
) -> Value {
    match function {
        AggregateFunction::Count => json!(group_rows.len() as u64),
        AggregateFunction::Sum => {
            let sum: f64 = group_rows
                .iter()
                .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                .sum();
            json!(sum)
        }
        AggregateFunction::Avg => {
            let values: Vec<f64> = group_rows
                .iter()
                .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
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
                .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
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
                .filter_map(|r| r.get(field).and_then(|v| v.as_f64()))
                .fold(f64::INFINITY, f64::min);
            if min == f64::INFINITY {
                json!(Value::Null)
            } else {
                json!(min)
            }
        }
    }
}

/// 检查 HAVING 条件是否匹配（支持 SQL 和 MongoDB 风格运算符）
fn matches_having(result_row: &HashMap<String, Value>, having: &HashMap<String, Value>) -> bool {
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
fn build_approx_results(rows: &[Row], agg_spec: &AggregateSpec) -> Vec<HashMap<String, Value>> {
    let data = rows_to_json_values(rows);
    let params = ApproxParams::default();
    let mut result_row = HashMap::new();
    for agg in &agg_spec.aggregates {
        let alias = agg.alias.clone().unwrap_or_else(|| {
            format!("{:?}_{}", agg.function, agg.field.as_deref().unwrap_or("*"))
        });
        let value = match agg.function {
            AggregateFunction::Count => json!(approx_count(&data, &params).estimate),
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
fn build_grouped_results(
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

// ── DsqpExecutor 实现 ────────────────────────────────────────────

impl DsqpExecutor {
    /// 执行聚合查询
    pub fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("Aggregate 操作必须提供 aggregate 规格".into())
        })?;

        // A60: 检测并执行跨表 JOIN 聚合（将死代码接入流程）
        // 当 filters 或 fields 涉及跨表字段时，先执行 JOIN 再做聚合
        let join_tables = Self::detect_join_tables(req);
        if !join_tables.is_empty() {
            // 先执行 JOIN 获取联合结果行，再对这些行进行聚合
            let join_response = self.execute_select_joined(req, &join_tables)?;
            let aggregated_data = self.execute_aggregate_joined(&join_response.data, agg_spec);
            let total = aggregated_data.len() as u64;
            return Ok(DsqpResponse {
                status: "success".into(),
                data: aggregated_data,
                total: Some(total),
                operation: "aggregate".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            });
        }

        let stf = Self::extract_table_filters(&req.filters, &req.table);

        // MM 快速路径：简单 COUNT(*) 无 GROUP BY 无 filter 无 HAVING → O(1)
        if stf.is_empty()
            && agg_spec.group_by.is_empty()
            && agg_spec.having.is_empty()
            && agg_spec.aggregates.len() == 1
        {
            let agg = &agg_spec.aggregates[0];
            let is_count_star = agg.function == AggregateFunction::Count
                && matches!(agg.field.as_deref(), None | Some("*"));
            if is_count_star {
                let count = self.storage.count(&req.table)?;
                let alias = agg.alias.clone().unwrap_or_else(|| "count_*".into());
                let mut result_row = HashMap::new();
                result_row.insert(alias, json!(count));
                return Ok(DsqpResponse {
                    status: "success".into(),
                    data: vec![result_row],
                    total: Some(1),
                    operation: "aggregate".into(),
                    table: req.table.clone(),
                    error: None,
                    error_code: None,
                    ..Default::default()
                });
            }
        }

        let rows = if stf.is_empty() {
            self.storage.scan(&req.table)?
        } else {
            self.storage.scan_filtered(&req.table, &stf)?
        };

        let total_rows = rows.len();
        if total_rows > 100_000 && agg_spec.group_by.is_empty() && agg_spec.having.is_empty() {
            let result_data = build_approx_results(&rows, agg_spec);
            return Ok(DsqpResponse {
                status: "success".into(),
                data: result_data,
                total: Some(1),
                operation: "aggregate".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            });
        }

        // GROUP BY 分组
        let mut groups: HashMap<Vec<(String, Value)>, Vec<&Row>> = HashMap::new();
        for row in &rows {
            let group_key: Vec<(String, Value)> = if agg_spec.group_by.is_empty() {
                vec![]
            } else {
                agg_spec
                    .group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.to_json_value())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let result_data = build_grouped_results(&groups, agg_spec);
        let total = result_data.len() as u64;
        Ok(DsqpResponse {
            status: "success".into(),
            data: result_data,
            total: Some(total),
            operation: "aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 跨表聚合：对 JOIN 后的 HashMap<String, Value> 数据做聚合
    pub fn execute_aggregate_joined(
        &self,
        rows: &[HashMap<String, Value>],
        agg_spec: &AggregateSpec,
    ) -> Vec<HashMap<String, Value>> {
        let mut groups: GroupedRows = HashMap::new();
        for row in rows {
            let group_key: Vec<(String, Value)> = if agg_spec.group_by.is_empty() {
                vec![]
            } else {
                agg_spec
                    .group_by
                    .iter()
                    .filter_map(|f| row.get(f).map(|v| (f.clone(), v.clone())))
                    .collect()
            };
            groups.entry(group_key).or_default().push(row);
        }

        let mut result_data = Vec::new();
        for (group_key, group_rows) in &groups {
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
                let field = agg_field.field.as_deref().unwrap_or("");
                let agg_value = compute_agg_value_joined(agg_field.function, field, group_rows);
                result_row.insert(alias, agg_value);
            }
            if !agg_spec.having.is_empty() && !matches_having(&result_row, &agg_spec.having) {
                continue;
            }
            result_data.push(result_row);
        }
        result_data
    }
}
