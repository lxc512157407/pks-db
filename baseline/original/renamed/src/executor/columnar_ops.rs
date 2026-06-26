/// 鍒楀瓨妯″潡 - 璐熻矗鍒楀瓨琛ㄧ殑鍒涘缓銆佹彃鍏ャ€佹壂鎻?///
/// 鑱岃矗锛?/// 1. 鍒涘缓鍒楀瓨琛紙瀹氫箟 Schema锛?/// 2. 鎻掑叆鍒楀瓨鏁版嵁
/// 3. 鍒楀瓨鎵弿锛堟寜鍒楁煡璇級
///
/// 璁捐鎬濇兂锛?/// - 鍒楀瓨閫傚悎 OLAP 鍦烘櫙锛堝ぇ閲忔暟鎹仛鍚堝垎鏋愶級
/// - PAX 鏍煎紡锛氳缁勫唴鍒楀瓨鍌紝鍏奸【 OLTP 鍜?OLAP

use super::DsqpExecutor;
use super::COLUMNAR_TABLES;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::{
    ColumnDef, ColumnType, ColumnValue, ColumnarSchema,
};
use serde_json::{json, Value};
use std::collections::HashMap;

impl DsqpExecutor {
    /// 鍒涘缓鍒楀瓨琛?    ///
    /// # 鍙傛暟
    /// - `req`: 鍖呭惈 columns锛堝垪瀹氫箟鏁扮粍锛?    ///
    /// # 杩斿洖
    /// - 鍒涘缓鐘舵€佸拰鍒楁暟
    pub fn execute_columnar_create(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 瑙ｆ瀽鍒楀畾涔?        let columns_data = req
            .data
            .get("columns")
            .and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.columns 涓嶈兘涓虹┖".into()))?;

        let mut columns = Vec::new();
        for col_val in columns_data {
            if let Some(map) = col_val.as_object() {
                let name = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let col_type = match map.get("type").and_then(|v| v.as_str()).unwrap_or("string") {
                    "int64" | "i64" => ColumnType::Int64,
                    "float64" | "f64" => ColumnType::Float64,
                    "bool" => ColumnType::Bool,
                    _ => ColumnType::String,
                };
                let nullable = map.get("nullable").and_then(|v| v.as_bool()).unwrap_or(true);
                columns.push(ColumnDef {
                    name,
                    col_type,
                    nullable,
                });
            }
        }

        // 2. 鍒涘缓 Schema
        let schema = ColumnarSchema {
            table_name: req.table.clone(),
            columns,
        };
        let num_cols = schema.columns.len();

        // 3. 鍐欏叆鍒楀瓨绠＄悊鍣?        let mut tables = COLUMNAR_TABLES
            .write()
            .map_err(|e| PksError::Internal(format!("鑾峰彇鍒楀瓨绠＄悊鍣ㄥけ璐? {}", e)))?;
        tables.create_table(schema);

        // 4. 鏋勫缓鍝嶅簲
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("created".into(), json!(true)),
                ("columns".into(), json!(num_cols)),
            ])],
            total: Some(1),
            operation: "columnar_create".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨鎻掑叆鏁版嵁
    ///
    /// # 鍙傛暟
    /// - `req`: 鍖呭惈 rows锛堣鏁版嵁鏁扮粍锛?    pub fn execute_columnar_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 瑙ｆ瀽琛屾暟鎹?        let rows_data = req
            .data
            .get("rows")
            .and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.rows 涓嶈兘涓虹┖".into()))?;

        // 2. 鑾峰彇鍒楀瓨琛?        let mut tables = COLUMNAR_TABLES
            .write()
            .map_err(|e| PksError::Internal(format!("鑾峰彇鍒楀瓨绠＄悊鍣ㄥけ璐? {}", e)))?;
        let table = tables
            .get_table_mut(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table)))?;

        // 3. 鎻掑叆鏁版嵁
        for row_val in rows_data {
            if let Some(map) = row_val.as_object() {
                let mut row = HashMap::new();
                for (k, v) in map {
                    let cv = Self::json_to_column_value(v);
                    row.insert(k.clone(), cv);
                }
                table.insert_row(row);
            }
        }

        // 4. 鏋勫缓鍝嶅簲
        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("inserted".into(), json!(rows_data.len())),
                ("total_rows".into(), json!(table.row_count())),
            ])],
            total: Some(rows_data.len() as u64),
            operation: "columnar_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨鎵弿
    ///
    /// # 鍙傛暟
    /// - `req`: 鍖呭惈 column锛堝垪鍚嶏級
    pub fn execute_columnar_scan(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 瑙ｆ瀽鍒楀悕
        let col_name = req
            .column
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into()))?;

        // 2. 鑾峰彇鍒楀瓨琛?        let tables = COLUMNAR_TABLES
            .read()
            .map_err(|e| PksError::Internal(format!("鑾峰彇鍒楀瓨绠＄悊鍣ㄥけ璐? {}", e)))?;
        let table = tables
            .get_table(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table)))?;

        // 3. 鎵弿鍒楁暟鎹?        let values = table.scan_column(col_name);

        let data: Vec<HashMap<String, Value>> = values
            .into_iter()
            .map(|v| {
                let mut row = HashMap::new();
                row.insert(col_name.to_string(), Self::column_value_to_json(&v));
                row
            })
            .collect();

        // 4. 鏋勫缓鍝嶅簲
        let total = data.len() as u64;
        Ok(DsqpResponse {
            data,
            total: Some(total),
            operation: "columnar_scan".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// JSON 杞?ColumnValue
    fn json_to_column_value(v: &Value) -> ColumnValue {
        if v.is_i64() {
            ColumnValue::Int64(v.as_i64().unwrap())
        } else if v.is_f64() {
            ColumnValue::Float64(v.as_f64().unwrap())
        } else if v.is_boolean() {
            ColumnValue::Bool(v.as_bool().unwrap())
        } else if v.is_string() {
            ColumnValue::String(v.as_str().unwrap().to_string())
        } else if v.is_null() {
            ColumnValue::Null
        } else {
            ColumnValue::String(v.to_string())
        }
    }

    /// ColumnValue 杞?JSON
    fn column_value_to_json(v: &ColumnValue) -> Value {
        match v {
            ColumnValue::Int64(n) => json!(n),
            ColumnValue::Float64(f) => json!(f),
            ColumnValue::String(s) => json!(s),
            ColumnValue::Bool(b) => json!(b),
            ColumnValue::Null => Value::Null,
        }
    }

    /// 鍒楀瓨鑱氬悎
    pub fn execute_columnar_aggregate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        use crate::storage::columnar_store::Aggregation;

        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let agg_type = req.agg_type.as_deref().ok_or_else(|| {
            PksError::ValidationError(
                "agg_type 瀛楁涓嶈兘涓虹┖ (count/sum/avg/min/max/count_distinct)".into(),
            )
        })?;

        let agg = match agg_type {
            "count" => Aggregation::Count,
            "count_non_null" => Aggregation::CountNonNull,
            "sum" => Aggregation::Sum,
            "avg" => Aggregation::Avg,
            "min" => Aggregation::Min,
            "max" => Aggregation::Max,
            "count_distinct" => Aggregation::CountDistinct,
            _ => return Err(PksError::ValidationError(format!("鏈煡鑱氬悎绫诲瀷: {}", agg_type))),
        };

        let tables = super::COLUMNAR_TABLES.read().map_err(|e| {
            PksError::Internal(format!("鑾峰彇鍒楀瓨绠＄悊鍣ㄩ攣澶辫触: {}", e))
        })?;
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        let result = table.aggregate(col_name, &agg);

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("aggregation".into(), json!(agg_type)),
                ("value".into(), json!(result)),
            ])],
            total: Some(1),
            operation: "columnar_aggregate".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 鍒楀瓨杩囨护
    pub fn execute_columnar_filter(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let col_name = req.column.as_deref().ok_or_else(|| {
            PksError::ValidationError("column 瀛楁涓嶈兘涓虹┖".into())
        })?;
        let filter_op = req.filter_op.as_deref().ok_or_else(|| {
            PksError::ValidationError("filter_op 涓嶈兘涓虹┖ ($gt/$lt/$eq/$gte/$lte/$ne)".into())
        })?;
        let filter_val = req
            .filter_value
            .as_ref()
            .ok_or_else(|| PksError::ValidationError("filter_value 涓嶈兘涓虹┖".into()))?;

        let tables = super::COLUMNAR_TABLES.read().map_err(|e| {
            PksError::Internal(format!("鑾峰彇鍒楀瓨绠＄悊鍣ㄩ攣澶辫触: {}", e))
        })?;
        let table = tables.get_table(&req.table).ok_or_else(|| {
            PksError::ValidationError(format!("鍒楀瓨琛?{} 涓嶅瓨鍦?, req.table))
        })?;

        // 灏?JSON filter_val 杞负 ColumnValue 杩涜姣旇緝
        let target = match filter_val {
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    ColumnValue::Int64(i)
                } else if let Some(f) = n.as_f64() {
                    ColumnValue::Float64(f)
                } else {
                    ColumnValue::Null
                }
            }
            Value::String(s) => ColumnValue::String(s.clone()),
            Value::Bool(b) => ColumnValue::Bool(*b),
            _ => ColumnValue::Null,
        };
        let matched = table.filter_scan(col_name, |v| {
            match filter_op {
                "$eq" => v == &target,
                "$ne" => v != &target,
                "$gt" => {
                    match (v.as_f64(), target.as_f64()) {
                        (Some(a), Some(b)) => a > b,
                        (Some(_a), None) => false,
                        (None, Some(_)) => false,
                        (None, None) => v.as_str().map(|a| target.as_str().map(|b| a > b).unwrap_or(false)).unwrap_or(false),
                    }
                }
                "$lt" => {
                    match (v.as_f64(), target.as_f64()) {
                        (Some(a), Some(b)) => a < b,
                        (Some(_a), None) => false,
                        (None, Some(_)) => false,
                        (None, None) => v.as_str().map(|a| target.as_str().map(|b| a < b).unwrap_or(false)).unwrap_or(false),
                    }
                }
                "$gte" => {
                    match (v.as_f64(), target.as_f64()) {
                        (Some(a), Some(b)) => a >= b,
                        (Some(_a), None) => false,
                        (None, Some(_)) => false,
                        (None, None) => v.as_str().map(|a| target.as_str().map(|b| a >= b).unwrap_or(false)).unwrap_or(false),
                    }
                }
                "$lte" => {
                    match (v.as_f64(), target.as_f64()) {
                        (Some(a), Some(b)) => a <= b,
                        (Some(_a), None) => false,
                        (None, Some(_)) => false,
                        (None, None) => v.as_str().map(|a| target.as_str().map(|b| a <= b).unwrap_or(false)).unwrap_or(false),
                    }
                }
                _ => false,
            }
        });

        Ok(DsqpResponse {
            data: vec![HashMap::from([
                ("column".into(), json!(col_name)),
                ("filter_op".into(), json!(filter_op)),
                ("matched_count".into(), json!(matched.len())),
                ("matched_rows".into(), json!(matched)),
            ])],
            total: Some(matched.len() as u64),
            operation: "columnar_filter".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }
}
