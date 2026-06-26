//! 鑱氬悎妯″潡 - 璐熻矗 COUNT, SUM, AVG, MIN, MAX 绛夎仛鍚堟搷浣?
/// 鍒嗙粍绫诲瀷锛欸ROUP BY 瀛楁閿?鈫?琛屽紩鐢ㄥ垪琛?type GroupedRows<'a> = HashMap<Vec<(String, Value)>, Vec<&'a HashMap<String, Value>>>;

use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{AggregateFunction, AggregateSpec, DsqpRequest, DsqpResponse};
use crate::storage::approximate_query::{approx_avg, approx_count, approx_sum, ApproxParams};
use crate::storage::pks_backend::Row;
use serde_json::{json, Value};
use std::collections::HashMap;

// 鈹€鈹€ 琛屾暟鎹仛鍚堣闂娊璞?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€
//
// 缁熶竴涓ょ琛岀被鍨嬬殑鏁板€煎瓧娈佃闂紝娑堥櫎鑱氬悎鍑芥暟鐨勯噸澶嶅疄鐜帮細
// - Row锛堝瓨鍌ㄥ眰锛夛細get 杩斿洖 &CompactValue
// - HashMap<String, Value>锛圝OIN 缁撴灉锛夛細get 杩斿洖 &Value
//
// 涓よ€呰繑鍥炵被鍨嬩笉鍚岋紝鏃犳硶鐢?杩斿洖寮曠敤"缁熶竴锛涙晠 trait 鐩存帴杩斿洖 Option<f64>锛?// 闆跺爢鍒嗛厤锛屽鍚堣仛鍚堝満鏅彧闇€鏁板€肩殑璇箟銆?
/// 鍙仛鍚堢殑琛岀被鍨嬶細鎻愪緵鎸夊瓧娈靛悕鍙栨暟鍊肩殑鑳藉姏銆?trait Aggregatable {
    /// 杩斿洖鎸囧畾瀛楁鐨?f64 鏁板€硷紱瀛楁缂哄け鎴栭潪鏁板€兼椂杩斿洖 None銆?    fn numeric_field(&self, field: &str) -> Option<f64>;
}

// 涓哄瓨鍌ㄥ眰 Row 瀹炵幇锛圕ompactValue 鈫?f64锛?impl Aggregatable for Row {
    #[inline]
    fn numeric_field(&self, field: &str) -> Option<f64> {
        self.get(field).and_then(|v| v.as_f64())
    }
}

// 涓?JOIN 缁撴灉琛?HashMap<String, Value> 瀹炵幇锛坰erde Value 鈫?f64锛?impl Aggregatable for HashMap<String, Value> {
    #[inline]
    fn numeric_field(&self, field: &str) -> Option<f64> {
        self.get(field).and_then(|v| v.as_f64())
    }
}

// 鈹€鈹€ 鑱氬悎璁＄畻锛堟硾鍨嬪疄鐜帮紝娑堥櫎閲嶅锛夆攢鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 娉涘瀷鑱氬悎璁＄畻锛氬浠绘剰鏀寔 Aggregatable 鐨勮闆嗗悎鎵ц鍗曚釜鑱氬悎鍑芥暟銆?///
/// 缁熶竴浜?Row锛堝瓨鍌ㄥ眰锛夊拰 HashMap<String, Value>锛圝OIN 缁撴灉锛変袱绉嶈绫诲瀷鐨勮仛鍚堥€昏緫銆?/// 鏂板琛岀被鍨嬪彧闇€瀹炵幇 Aggregatable trait锛屾棤闇€澶嶅埗鑱氬悎浠ｇ爜銆?fn compute_agg_value_generic<R: Aggregatable + ?Sized>(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&R],
) -> Value {
    let f = field.unwrap_or("");
    match function {
        AggregateFunction::Count => json!(group_rows.len() as u64),
        AggregateFunction::Sum => {
            let sum: f64 = group_rows
                .iter()
                .filter_map(|r| r.numeric_field(f))
                .sum();
            json!(sum)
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

/// 瀵逛竴缁?Row 璁＄畻鑱氬悎鍊硷紙娉涘瀷瀹炵幇鐨勫寘瑁咃紝淇濇寔瀵瑰绛惧悕鍏煎锛?fn compute_agg_value(
    function: AggregateFunction,
    field: Option<&str>,
    group_rows: &[&Row],
) -> Value {
    compute_agg_value_generic(function, field, group_rows)
}

/// 瀵?HashMap<String, Value> 绫诲瀷鐨勮璁＄畻鑱氬悎锛圝OIN 鍦烘櫙锛屾硾鍨嬪疄鐜扮殑鍖呰锛?fn compute_agg_value_joined(
    function: AggregateFunction,
    field: &str,
    group_rows: &[&HashMap<String, Value>],
) -> Value {
    compute_agg_value_generic(function, Some(field), group_rows)
}

/// 妫€鏌?HAVING 鏉′欢鏄惁鍖归厤锛堟敮鎸?SQL 鍜?MongoDB 椋庢牸杩愮畻绗︼級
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

/// 灏嗚杞崲涓鸿繎浼艰仛鍚堟ā鍧楀彲娑堣垂鐨?JSON 瀵硅薄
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

/// 瀵瑰ぇ鏁版嵁閲忔棤鍒嗙粍鑱氬悎鎵ц杩戜技鑱氬悎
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

/// 瀵瑰垎缁勫悗鐨勮鎵ц鑱氬悎璁＄畻骞跺簲鐢?HAVING 杩囨护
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

// 鈹€鈹€ DsqpExecutor 瀹炵幇 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

impl DsqpExecutor {
    /// 鎵ц鑱氬悎鏌ヨ
    pub fn execute_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let agg_spec = req.aggregate.as_ref().ok_or_else(|| {
            PksError::ValidationError("Aggregate 鎿嶄綔蹇呴』鎻愪緵 aggregate 瑙勬牸".into())
        })?;

        // A60: 妫€娴嬪苟鎵ц璺ㄨ〃 JOIN 鑱氬悎锛堝皢姝讳唬鐮佹帴鍏ユ祦绋嬶級
        // 褰?filters 鎴?fields 娑夊強璺ㄨ〃瀛楁鏃讹紝鍏堟墽琛?JOIN 鍐嶅仛鑱氬悎
        let join_tables = Self::detect_join_tables(req);
        if !join_tables.is_empty() {
            // 鍏堟墽琛?JOIN 鑾峰彇鑱斿悎缁撴灉琛岋紝鍐嶅杩欎簺琛岃繘琛岃仛鍚?            let join_response = self.execute_select_joined(req, &join_tables)?;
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

        // MM 蹇€熻矾寰勶細绠€鍗?COUNT(*) 鏃?GROUP BY 鏃?filter 鏃?HAVING 鈫?O(1)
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

        // GROUP BY 鍒嗙粍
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

    /// 璺ㄨ〃鑱氬悎锛氬 JOIN 鍚庣殑 HashMap<String, Value> 鏁版嵁鍋氳仛鍚?    pub fn execute_aggregate_joined(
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
