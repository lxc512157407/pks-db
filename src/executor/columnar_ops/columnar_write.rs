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
                    "int64" | "i64" => ColumnType::I64,
                    "float64" | "f64" => ColumnType::F64,
                    "bool" => ColumnType::Bool,
                    _ => ColumnType::Str,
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

        // 4. 先校验所有行，再批量插入（🟠-18.9 修复：原子性）
        // 原实现逐行 insert_row，第 N 行类型不匹配时前 N-1 行已落盘——部分写入。
        // 改为先全部校验通过后统一写入。
        let mut validated_rows: Vec<HashMap<String, ColumnValue>> =
            Vec::with_capacity(rows_data.len());
        for row_val in rows_data {
            match Self::build_validated_row(row_val, &col_type_map, &req.table) {
                Ok(Some(row)) => validated_rows.push(row),
                Ok(None) => {}
                Err(resp) => return Ok(resp),
            }
        }
        // 校验全通过后才写入——任一行失败则 0 行落盘
        // 用 insert_batch 而非逐行 insert_row：后者每行触发 flush_buffer → 每行 spawn
        // rayon 并行构建，N 行 = N 次 rayon fork-join，吞吐从千万级暴跌到 3 万。
        // insert_batch 一次性 rayon 并行构建所有 block，与 PaxBackend bulk_insert 对齐。

        // 【统一钩子体系】③ 批量行级闸门（P0 修复 扫描 #6）：
        // dispatch 入口对 ColumnarInsert 只做表级检查（req.key=None → key=0），
        // 行级 RLS 拿不到真实行。落盘前用**实际行号区间**整批过门——
        // 表级 O(1) 短路 + 行级 O(批)，未注册 registry 零开销。
        // 列存无显式主键，行号即身份：start = 当前 row_count（本批第 0 行的行号）。
        let start_row = table.row_count() as i64;
        let gate_keys: Vec<i64> = (start_row..start_row + validated_rows.len() as i64).collect();
        self.gate_batch_writes(
            crate::storage::wal::WalOpType::Insert,
            &req.table,
            &gate_keys,
        )?;

        table.insert_batch(validated_rows);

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

    /// 校验并转换单行 JSON 对象为 (列名 → ColumnValue) 映射。
    /// - 非对象行返回 `Ok(None)`（调用方跳过）。
    /// - 列类型不匹配 schema 返回 `Err(错误响应)`。
    fn build_validated_row(
        row_val: &serde_json::Value,
        col_type_map: &HashMap<String, (ColumnType, bool)>,
        req_table: &str,
    ) -> Result<Option<HashMap<String, ColumnValue>>, DsqpResponse> {
        let map = match row_val.as_object() {
            Some(m) => m,
            None => return Ok(None),
        };
        let mut row = HashMap::new();
        for (k, v) in map {
            let cv = Self::json_to_column_value(v);
            // 校验列类型是否匹配 schema 定义
            if let Some((expected_type, nullable)) = col_type_map.get(k)
                && !Self::value_type_matches(&cv, expected_type, *nullable)
            {
                return Err(DsqpResponse {
                    status: "error".into(),
                    error: Some(format!(
                        "列 {} 的类型不匹配: 期望 {:?}, 实际 {:?}",
                        k, expected_type, cv
                    )),
                    error_code: Some(DsqpErrorCode::InvalidType),
                    operation: "columnar_insert".into(),
                    table: req_table.to_string(),
                    ..Default::default()
                });
            }
            row.insert(k.clone(), cv);
        }
        Ok(Some(row))
    }

    /// 判断 ColumnValue 是否与 schema 声明的类型（含 nullable）匹配。
    fn value_type_matches(cv: &ColumnValue, expected_type: &ColumnType, nullable: bool) -> bool {
        match cv {
            ColumnValue::Null => nullable,
            ColumnValue::I64(_) => matches!(expected_type, ColumnType::I64),
            ColumnValue::F64(_) => matches!(expected_type, ColumnType::F64),
            ColumnValue::Str(_) => matches!(expected_type, ColumnType::Str),
            ColumnValue::Bool(_) => matches!(expected_type, ColumnType::Bool),
            _ => true,
        }
    }

    /// JSON 转 ColumnValue
    pub(crate) fn json_to_column_value(v: &serde_json::Value) -> ColumnValue {
        if let Some(n) = v.as_i64() {
            ColumnValue::I64(n)
        } else if let Some(f) = v.as_f64() {
            ColumnValue::F64(f)
        } else if let Some(b) = v.as_bool() {
            ColumnValue::Bool(b)
        } else if let Some(s) = v.as_str() {
            ColumnValue::Str(s.to_string())
        } else if v.is_null() {
            ColumnValue::Null
        } else {
            ColumnValue::Str(v.to_string())
        }
    }

    /// ColumnValue 转 JSON
    pub(crate) fn column_value_to_json(v: &ColumnValue) -> serde_json::Value {
        match v {
            ColumnValue::Null => serde_json::Value::Null,
            ColumnValue::Bool(b) => json!(b),
            ColumnValue::Str(s) | ColumnValue::Xml(s) => json!(s),
            ColumnValue::I4(i) | ColumnValue::I8(i) => json!(*i as i64),
            ColumnValue::I16(i) => json!(*i),
            ColumnValue::I32(i) | ColumnValue::Date(i) => json!(*i),
            ColumnValue::I64(i) | ColumnValue::Time(i) | ColumnValue::Timestamp(i) => json!(*i),
            ColumnValue::U8(u) => json!(*u),
            ColumnValue::U16(u) => json!(*u),
            ColumnValue::U32(u) | ColumnValue::IPv4(u) => json!(*u),
            ColumnValue::U64(u) | ColumnValue::MacAddr(u) => json!(*u),
            ColumnValue::F32(f) => json!(*f as f64),
            ColumnValue::F64(f) => json!(*f),
            ColumnValue::Decimal128(v) => json!(v.to_string()),
            ColumnValue::Uuid(v) | ColumnValue::IPv6(v) => json!(format!("{:032x}", v)),
            ColumnValue::Point(lng, lat) => json!([lng, lat]),
            ColumnValue::Rect(xmin, ymin, xmax, ymax) => json!([xmin, ymin, xmax, ymax]),
            ColumnValue::Bytes(b) | ColumnValue::Json(b) | ColumnValue::Wkb(b) => {
                json!(b.iter().map(|x| format!("{:02x}", x)).collect::<String>())
            }
        }
    }
}
