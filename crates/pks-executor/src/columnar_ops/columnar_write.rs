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
            .ok_or_else(|| PksError::ValidationError("data.columns must not be empty".into()))?;

        let mut columns = Vec::new();
        for col_val in columns_data {
            if let Some(map) = col_val.as_object() {
                let name = map
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                // plan59 Task 1：类型映射支持 VECTOR——`vector`（dim 取 "dim" 字段）
                // 或 `vector(N)` 内联语法；dim 缺失/非法 = 响亮报错（dim 是插入
                // 校验与 fill_vector 定维的权威依据，静默默认会让维度错误延迟到落块）。
                let type_str = map.get("type").and_then(|v| v.as_str()).unwrap_or("string");
                let (col_type, dim) = if let Some(rest) = type_str.strip_prefix("vector") {
                    let d = if let Some(paren) = rest.strip_prefix('(').and_then(|p| p.strip_suffix(')')) {
                        paren.trim().parse::<u32>().ok()
                    } else {
                        map.get("dim").and_then(|v| v.as_u64()).map(|d| d as u32)
                    };
                    let d = d.filter(|d| *d > 0).ok_or_else(|| {
                        PksError::ValidationError(format!(
                            "column '{}' declared as vector requires a positive dim (\"vector(N)\" or \"type\":\"vector\",\"dim\":N)",
                            name
                        ))
                    })?;
                    (ColumnType::Vector, Some(d))
                } else {
                    (
                        match type_str {
                            "int64" | "i64" => ColumnType::I64,
                            "float64" | "f64" => ColumnType::F64,
                            "bool" => ColumnType::Bool,
                            _ => ColumnType::Str,
                        },
                        None,
                    )
                };
                let nullable = map
                    .get("nullable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                columns.push(ColumnDef {
                    name,
                    col_type,
                    nullable,
                    dim,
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
            .map_err(|e| PksError::Internal(format!("failed to get columnar manager: {}", e)))?;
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
            .ok_or_else(|| PksError::ValidationError("data.rows must not be empty".into()))?;

        // 2. 获取列存表
        let mut tables = self
            .columnar_tables()
            .write()
            .map_err(|e| PksError::Internal(format!("failed to get columnar manager: {}", e)))?;
        let table = tables
            .get_table_mut(&req.table)
            .ok_or_else(|| PksError::ValidationError(format!("columnar table {} not found", req.table)))?;

        // 3. 构建列类型映射用于校验（克隆以避免与 insert_row 的可变借用冲突）
        // plan59：映射携带 dim——VECTOR 列插入时按 schema 定维校验
        let col_type_map: HashMap<String, (ColumnType, bool, Option<u32>)> = table
            .schema
            .columns
            .iter()
            .map(|c| (c.name.clone(), (c.col_type.clone(), c.nullable, c.dim)))
            .collect();

        // 4. 先校验所有行，再批量插入（🟠-18.9 修复：原子性）
        // 原实现逐行 insert_row，第 N 行类型不匹配时前 N-1 行已落盘——部分写入。
        // 改为先全部校验通过后统一写入。
        let mut validated_rows: Vec<HashMap<String, ColumnValue>> =
            Vec::with_capacity(rows_data.len());
        for row_val in rows_data {
            match Self::build_validated_row(row_val, &col_type_map, &req.table) {
                Ok(row) => validated_rows.push(row),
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

        let inserted = validated_rows.len();
        // plan59 Task 5：insert_batch 会 move validated_rows，先提取 VECTOR 列载荷
        // （行号 = start_row + 行序——与上方 gate 行号、扫描行号同一口径）
        #[cfg(feature = "vector-search")]
        let vector_payload =
            Self::extract_columnar_vector_payload(&col_type_map, start_row, &validated_rows);
        table.insert_batch(validated_rows);
        let total_rows = table.row_count();
        // 释放列存锁后再建向量索引（vector_stores 是独立锁；先锁后索引的嵌套
        // 无反向获取路径，但保持锁不嵌套的纪律）
        drop(table);
        drop(tables);
        // plan59 Task 5：列存向量索引钩子——与行存 insert 路径同语义：索引失败
        // = Err 上抛（数据已落盘、索引部分缺失的既有失败语义，不虚报成功）。
        // 行号即 vector id（列存无主键）；compaction 漂移处置见 plan59 §3——
        // columnar_store 现无 compaction，行号稳定，风险登记在案。
        #[cfg(feature = "vector-search")]
        self.index_columnar_vectors(&req.table, &vector_payload)?;

        // 5. 构建响应（v1.6 协议硬债：变更响应行数统一 `rows_affected`
        // ——spec 变更日志 :1843 删除 deleted/inserted/updated/affected 旧写法。
        // H3b 语义保留：报实际落库行数，校验失败已提前返回两者恒等，
        // 写成实际数防御未来校验逻辑变化时口径漂移。）
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![HashMap::from([
                ("rows_affected".into(), json!(inserted)),
                ("total_rows".into(), json!(total_rows)),
            ])],
            total: Some(inserted as u64),
            operation: "columnar_insert".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }
    /// 校验并转换单行 JSON 对象为 (列名 → ColumnValue) 映射。
    /// - 非对象行返回 `Err`（H3b：静默跳过会让响应虚报 inserted，改为整批拒绝）。
    /// - 未知列（不在 schema）返回 `Err`（H3a：insert_batch 只按 schema 取值，
    ///   未知列会被静默丢弃——类型错报错、列未知无声吞是校验不对称，数据静默丢）。
    /// - NOT NULL 列缺失返回 `Err`（H3c：insert_batch 对缺失列写 Null，
    ///   nullable=false 的 schema 声明失效）。
    /// - 列类型不匹配 schema 返回 `Err`。
    ///
    /// Err 是携带完整 DsqpResponse 的行级错误（含错误码/表名上下文），
    /// 装箱会让每行错误多一次分配——写路径错误是异常态，大尺寸可接受。
    #[allow(clippy::result_large_err)]
    fn build_validated_row(
        row_val: &serde_json::Value,
        col_type_map: &HashMap<String, (ColumnType, bool, Option<u32>)>,
        req_table: &str,
    ) -> Result<HashMap<String, ColumnValue>, DsqpResponse> {
        let map = row_val.as_object().ok_or_else(|| Self::columnar_row_error(
            req_table,
            format!("row must be a JSON object, got: {}", row_val),
        ))?;
        // H3a：未知列拒绝（insert_batch 按 schema 取值，未知列会静默丢失）
        if let Some(k) = map.keys().find(|k| !col_type_map.contains_key(*k)) {
            return Err(Self::columnar_row_error(
                req_table,
                format!("unknown column '{}' (not in table schema; will be silently dropped — check column names)", k),
            ));
        }
        let mut row = HashMap::new();
        for (k, v) in map {
            // plan59 Task 2：schema 感知转换——VECTOR 列的 JSON 数组转 ColumnValue::Vector
            // （旧 json_to_column_value 无 schema 上下文，数组一律降级 Str，VECTOR 列必炸）。
            let cv = match col_type_map.get(k) {
                Some((ColumnType::Vector, _, _)) => {
                    Self::json_to_vector_value(v, req_table, k)?
                }
                _ => Self::json_to_column_value(v),
            };
            // 校验列类型是否匹配 schema 定义
            if let Some((expected_type, nullable, dim)) = col_type_map.get(k)
                && !Self::value_type_matches(&cv, expected_type, *nullable, *dim)
            {
                return Err(Self::columnar_row_error(
                    req_table,
                    format!(
                        "type mismatch for column {}: expected {:?}, got {:?}",
                        k, expected_type, cv
                    ),
                ));
            }
            row.insert(k.clone(), cv);
        }
        // H3c：NOT NULL 列缺失拒绝（insert_batch 对缺失列写 Null，声明失效）。
        // 注意谓词必须一次到位：find(!nullable).filter(missing) 是错的——
        // find 只取 HashMap 迭代序的第一个非空列，若该列恰好已提供，filter
        // 会把整个 Option 丢掉，漏检其余缺失的非空列（HashMap 无序 → 时好时坏）。
        if let Some((name, (ty, _, _))) = col_type_map
            .iter()
            .find(|(name, (_, nullable, _))| !*nullable && !map.contains_key(name.as_str()))
        {
            return Err(Self::columnar_row_error(
                req_table,
                format!(
                    "NOT NULL column '{}' (type {:?}) is missing; cannot insert Null",
                    name, ty
                ),
            ));
        }
        Ok(row)
    }

    /// plan59 Task 5：提取 VECTOR 列的索引载荷（列名, schema dim, [(行号, 向量)]）。
    /// 空/null 向量行跳过（与行存 extract_vector_with_meta 的静默跳过语义一致）。
    #[cfg(feature = "vector-search")]
    fn extract_columnar_vector_payload(
        col_type_map: &HashMap<String, (ColumnType, bool, Option<u32>)>,
        start_row: i64,
        rows: &[HashMap<String, ColumnValue>],
    ) -> Vec<(String, Option<u32>, Vec<(i64, Vec<f32>)>)> {
        let mut payload = Vec::new();
        for (col, (ty, _, dim)) in col_type_map {
            if !matches!(ty, ColumnType::Vector) {
                continue;
            }
            let mut items = Vec::new();
            for (i, row) in rows.iter().enumerate() {
                if let Some(ColumnValue::Vector(v)) = row.get(col) {
                    items.push((start_row + i as i64, v.to_vec()));
                }
            }
            if !items.is_empty() {
                payload.push((col.clone(), *dim, items));
            }
        }
        payload
    }

    /// columnar 行级校验失败的统一错误响应。
    fn columnar_row_error(req_table: &str, msg: String) -> DsqpResponse {
        DsqpResponse {
            status: "error".into(),
            error: Some(msg),
            error_code: Some(DsqpErrorCode::InvalidType),
            operation: "columnar_insert".into(),
            table: req_table.to_string(),
            ..Default::default()
        }
    }

    /// 判断 ColumnValue 是否与 schema 声明的类型（含 nullable）匹配。
    /// plan59 Task 3：加 Vector 臂（VECTOR 列拒非 Vector 值——旧 `_ => true` 兜底
    /// 放行是校验洞，Str 值混入 VECTOR 列会到落块才被 fill_vector 单行置 null 吞掉），
    /// 且按 schema dim 定维校验（向量长度 ≠ dim = 响亮拒绝；dim 是权威表达，
    /// 不允许静默截断/填充）。其余未覆盖变体维持 `_ => true` 宽容语义
    /// （List/Struct 等嵌套列校验另行演进，见 plan59 不做清单）。
    fn value_type_matches(
        cv: &ColumnValue,
        expected_type: &ColumnType,
        nullable: bool,
        dim: Option<u32>,
    ) -> bool {
        match cv {
            ColumnValue::Null => nullable,
            ColumnValue::I64(_) => matches!(expected_type, ColumnType::I64),
            ColumnValue::F64(_) => matches!(expected_type, ColumnType::F64),
            ColumnValue::Str(_) => matches!(expected_type, ColumnType::Str),
            ColumnValue::Bool(_) => matches!(expected_type, ColumnType::Bool),
            ColumnValue::Vector(v) => {
                matches!(expected_type, ColumnType::Vector)
                    && dim.map(|d| v.len() as u64 == d as u64).unwrap_or(true)
            }
            _ => true,
        }
    }

    /// plan59 Task 2：VECTOR 列的 schema 感知 JSON→ColumnValue 转换。
    ///
    /// - JSON 数组 → `ColumnValue::Vector`（f32）；非数值元素 = 响亮 Err
    ///   （行存向量路径同语义：`extract_vector_with_meta` 对非数值元素报错）
    /// - null → `ColumnValue::Null`（nullable 语义交由 value_type_matches）
    /// - 其他形态（字符串/数字/对象）→ 原值返回，由 value_type_matches 拒
    ///   （错误信息保留"expected Vector, got 实际形态"，比在此处报错信息更全）
    fn json_to_vector_value(
        v: &serde_json::Value,
        req_table: &str,
        col_name: &str,
    ) -> Result<ColumnValue, DsqpResponse> {
        match v {
            serde_json::Value::Array(arr) => {
                let vec: Vec<f32> = arr
                    .iter()
                    .enumerate()
                    .map(|(idx, el)| {
                        el.as_f64().map(|f| f as f32).ok_or_else(|| {
                            Self::columnar_row_error(
                                req_table,
                                format!(
                                    "vector column '{}': element [{}] must be a number, got {}",
                                    col_name, idx, el
                                ),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(ColumnValue::Vector(vec.into_boxed_slice()))
            }
            _ => Ok(Self::json_to_column_value(v)),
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
            // plan28 P0-1：canonical 字符串（"250.00"）。裸 unscaled i128（"25000"）
            // 会让 columnar_read 结果 JSON 值错 10^scale 倍。scale 由变体自身携带。
            ColumnValue::Decimal128(v, scale) => json!(
                crate::storage::pks_backend::decimal::format_decimal_i128(*v, *scale)
            ),
            ColumnValue::Uuid(v) | ColumnValue::IPv6(v) => json!(format!("{:032x}", v)),
            ColumnValue::Point(lng, lat) => json!([lng, lat]),
            ColumnValue::Rect(xmin, ymin, xmax, ymax) => json!([xmin, ymin, xmax, ymax]),
            // batch-3：向量 → JSON 数组（MCP/DSQP 出口口径）
            ColumnValue::Vector(v) => json!(v.iter().map(|f| *f as f64).collect::<Vec<_>>()),
            // batch-4：嵌套 → JSON 递归（子值经 column_value_to_json）
            ColumnValue::List(vals) => json!(
                vals.iter().map(Self::column_value_to_json).collect::<Vec<_>>()
            ),
            ColumnValue::Struct(fields) => {
                let m: serde_json::Map<String, serde_json::Value> = fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Self::column_value_to_json(v)))
                    .collect();
                serde_json::Value::Object(m)
            }
            ColumnValue::Bytes(b) | ColumnValue::Json(b) | ColumnValue::Wkb(b) => {
                json!(b.iter().map(|x| format!("{:02x}", x)).collect::<String>())
            }
        }
    }
}

// plan41.1 P0 批次C：create/insert 编排 + 校验矩阵 + 全变体 JSON 转换
#[cfg(test)]
#[path = "columnar_write_cov_tests.rs"]
mod columnar_write_cov_tests;

// plan59：列存 VECTOR 列全链验收（建表/插入/统计/索引/回归五门）
#[cfg(test)]
#[path = "columnar_vector_tests.rs"]
mod columnar_vector_tests;
