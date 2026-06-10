/// 列存模块 - 负责列存表的创建、插入、扫描
///
/// 职责：
/// 1. 创建列存表（定义 Schema）
/// 2. 插入列存数据
/// 3. 列存扫描（按列查询）
///
/// 设计思想：
/// - 列存适合 OLAP 场景（大量数据聚合分析）
/// - PAX 格式：行组内列存储，兼顾 OLTP 和 OLAP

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
    /// 创建列存表
    ///
    /// # 参数
    /// - `req`: 包含 columns（列定义数组）
    ///
    /// # 返回
    /// - 创建状态和列数
    pub fn execute_columnar_create(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析列定义
        let columns_data = req
            .data
            .get("columns")
            .and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.columns 不能为空".into()))?;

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

        // 2. 创建 Schema
        let schema = ColumnarSchema {
            table_name: req.table.clone(),
            columns,
        };
        let num_cols = schema.columns.len();

        // 3. 写入列存管理器
        let mut tables = COLUMNAR_TABLES
            .write()
            .map_err(|e| PksError::Internal(format!("获取列存管理器失败: {}", e)))?;
        tables.create_table(schema);

        // 4. 构建响应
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

    /// 列存插入数据
    ///
    /// # 参数
    /// - `req`: 包含 rows（行数据数组）
    pub fn execute_columnar_insert(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析行数据
        let rows_data = req
            .data
            .get("rows")
            .and_then(|v| v.as_array())
            .ok_or_else(|| PksError::ValidationError("data.rows 不能为空".into()))?;

        // 2. 获取列存表
        let mut tables = COLUMNAR_TABLES
            .write()
            .map_err(|e| PksError::Internal(format!("获取列存管理器失败: {}", e)))?;
        let table = tables
            .get_table_mut(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("列存表 {} 不存在", req.table)))?;

        // 3. 插入数据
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

        // 4. 构建响应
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

    /// 列存扫描
    ///
    /// # 参数
    /// - `req`: 包含 column（列名）
    pub fn execute_columnar_scan(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 1. 解析列名
        let col_name = req
            .column
            .as_deref()
            .ok_or_else(|| PksError::ValidationError("column 字段不能为空".into()))?;

        // 2. 获取列存表
        let tables = COLUMNAR_TABLES
            .read()
            .map_err(|e| PksError::Internal(format!("获取列存管理器失败: {}", e)))?;
        let table = tables
            .get_table(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("列存表 {} 不存在", req.table)))?;

        // 3. 扫描列数据
        let values = table.scan_column(col_name);

        let data: Vec<HashMap<String, Value>> = values
            .into_iter()
            .map(|v| {
                let mut row = HashMap::new();
                row.insert(col_name.to_string(), Self::column_value_to_json(&v));
                row
            })
            .collect();

        // 4. 构建响应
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

    /// JSON 转 ColumnValue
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

    /// ColumnValue 转 JSON
    fn column_value_to_json(v: &ColumnValue) -> Value {
        match v {
            ColumnValue::Int64(n) => json!(n),
            ColumnValue::Float64(f) => json!(f),
            ColumnValue::String(s) => json!(s),
            ColumnValue::Bool(b) => json!(b),
            ColumnValue::Null => Value::Null,
        }
    }
}
