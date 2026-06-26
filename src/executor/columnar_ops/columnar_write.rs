//! 列存写入操作模块
//!
//! 职责：
//! 1. 创建列存表（定义 Schema）
//! 2. 插入列存数据
//! 3. JSON ↔ ColumnValue 类型转换辅助函数

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::columnar_store::{ColumnDef, ColumnType, ColumnValue, ColumnarSchema};
use serde_json::json;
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
                let nullable = map
                    .get("nullable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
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
        let mut tables = self
            .columnar_tables()
            .write()
            .map_err(|e| PksError::Internal(format!("获取列存管理器失败: {}", e)))?;
        tables.create_table(schema);

        // 4. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("created".into(), json!(true)),
                ("columns".into(), json!(num_cols)),
            ])],
            total: Some(1),
            operation: "columnar_create".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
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
        let mut tables = self
            .columnar_tables()
            .write()
            .map_err(|e| PksError::Internal(format!("获取列存管理器失败: {}", e)))?;
        let table = tables
            .get_table_mut(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("列存表 {} 不存在", req.table)))?;

        // 3. 构建列类型映射用于校验（克隆以避免与 insert_row 的可变借用冲突）
        let col_type_map: HashMap<String, (ColumnType, bool)> = table
            .schema
            .columns
            .iter()
            .map(|c| (c.name.clone(), (c.col_type.clone(), c.nullable)))
            .collect();

        // 4. 插入数据（带类型校验）
        for row_val in rows_data {
            if let Some(map) = row_val.as_object() {
                let mut row = HashMap::new();
                for (k, v) in map {
                    let cv = Self::json_to_column_value(v);
                    // 校验列类型是否匹配 schema 定义
                    if let Some((expected_type, nullable)) = col_type_map.get(k) {
                        let type_matches = match &cv {
                            ColumnValue::Null => *nullable,
                            ColumnValue::Int64(_) => matches!(expected_type, ColumnType::Int64),
                            ColumnValue::Float64(_) => {
                                matches!(expected_type, ColumnType::Float64)
                            }
                            ColumnValue::String(_) => {
                                matches!(expected_type, ColumnType::String)
                            }
                            ColumnValue::Bool(_) => matches!(expected_type, ColumnType::Bool),
                        };
                        if !type_matches {
                            return Ok(DsqpResponse {
                                status: "error".into(),
                                error: Some(format!(
                                    "列 {} 的类型不匹配: 期望 {:?}, 实际 {:?}",
                                    k, expected_type, cv
                                )),
                                error_code: Some(DsqpErrorCode::InvalidType),
                                operation: "columnar_insert".into(),
                                table: req.table.clone(),
                                ..Default::default()
                            });
                        }
                    }
                    row.insert(k.clone(), cv);
                }
                table.insert_row(row);
            }
        }

        // 5. 构建响应
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("inserted".into(), json!(rows_data.len())),
                ("total_rows".into(), json!(table.row_count())),
            ])],
            total: Some(rows_data.len() as u64),
            operation: "columnar_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// JSON 转 ColumnValue
    pub(crate) fn json_to_column_value(v: &serde_json::Value) -> ColumnValue {
        if let Some(n) = v.as_i64() {
            ColumnValue::Int64(n)
        } else if let Some(f) = v.as_f64() {
            ColumnValue::Float64(f)
        } else if let Some(b) = v.as_bool() {
            ColumnValue::Bool(b)
        } else if let Some(s) = v.as_str() {
            ColumnValue::String(s.to_string())
        } else if v.is_null() {
            ColumnValue::Null
        } else {
            ColumnValue::String(v.to_string())
        }
    }

    /// ColumnValue 转 JSON
    pub(crate) fn column_value_to_json(v: &ColumnValue) -> serde_json::Value {
        match v {
            ColumnValue::Int64(n) => json!(n),
            ColumnValue::Float64(f) => json!(f),
            ColumnValue::String(s) => json!(s),
            ColumnValue::Bool(b) => json!(b),
            ColumnValue::Null => serde_json::Value::Null,
        }
    }
}
