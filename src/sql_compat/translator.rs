//! SQL → DsqpRequest 转译器
//!
//! 将 sqlparser-rs 的 Statement 转换为 PKS-DB 的 DsqpRequest。
//! 支持简单 CRUD 操作，复杂查询暂不支持。

// 重新导出过滤器提取模块（translator_filters 在 mod.rs 中声明为 sql_compat 直接子模块）
use crate::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use sqlparser::ast::{DataType, ExactNumberInfo, Expr, Query, SetExpr, Statement, Value};
use std::collections::HashMap;

/// SQL 类型（sqlparser `DataType`）→ PKS-DB `FieldType`（#16 类型 DDL）。
///
/// 存储层（FieldType 枚举 / Arrow 双向转译 / ExtendedValue 运行时值 / bitcask 写入编码）
/// 对所有类型已实现，唯一缺口就是本转译 + CREATE TABLE 列解析。
/// 映射规则对齐 `plans/1.数据库字段映射.md` §1.1 FieldType→Arrow 表与 §1.2 反向推断。
pub fn sql_data_type_to_field_type(
    dt: &DataType,
) -> Result<crate::entity::field::FieldType, String> {
    use crate::entity::field::FieldType;
    use sqlparser::ast::DataType as Dt;
    Ok(match dt {
        // 整数族 → I64（PKS-DB 统一 i64 点查，不区分 int16/int32/int64）
        Dt::Int(_)
        | Dt::Integer(_)
        | Dt::Int2(_)
        | Dt::Int4(_)
        | Dt::Int8(_)
        | Dt::Int16
        | Dt::Int32
        | Dt::Int64
        | Dt::BigInt(_)
        | Dt::SmallInt(_)
        | Dt::MediumInt(_) => FieldType::I64,
        // 无符号整数 → 仍 I64（存储层未区分无符号，按有符号存）
        Dt::IntUnsigned(_)
        | Dt::IntegerUnsigned(_)
        | Dt::Int4Unsigned(_)
        | Dt::Int8Unsigned(_)
        | Dt::BigIntUnsigned(_)
        | Dt::SmallIntUnsigned(_)
        | Dt::MediumIntUnsigned(_)
        | Dt::Int2Unsigned(_) => FieldType::I64,
        // 浮点族 → F64
        Dt::Float(_)
        | Dt::Float4
        | Dt::Float8
        | Dt::Float64
        | Dt::Double(_)
        | Dt::Real
        | Dt::DoublePrecision => FieldType::F64,
        // 无符号浮点
        Dt::FloatUnsigned(_) | Dt::DoubleUnsigned(_) | Dt::DoublePrecisionUnsigned => {
            FieldType::F64
        }
        // Decimal/Numeric → Decimal{precision, scale}（保留精度标度，消除导入 F64 精度损失）
        Dt::Decimal(info)
        | Dt::Numeric(info)
        | Dt::Dec(info)
        | Dt::BigNumeric(info)
        | Dt::BigDecimal(info) => exact_number_to_decimal(info),
        Dt::DecimalUnsigned(info) | Dt::DecUnsigned(info) => exact_number_to_decimal(info),
        // 布尔
        Dt::Boolean | Dt::Bool => FieldType::Bool,
        // 日期/时间族
        Dt::Date => FieldType::Date,
        Dt::Timestamp(_, _) | Dt::TimestampNtz(_) | Dt::Datetime(_) | Dt::Time(_, _) => {
            FieldType::Timestamp
        }
        // 字符串族
        Dt::Varchar(_)
        | Dt::Nvarchar(_)
        | Dt::Char(_)
        | Dt::Character(_)
        | Dt::CharacterVarying(_)
        | Dt::CharacterLargeObject(_)
        | Dt::String(_)
        | Dt::Text
        | Dt::TinyText
        | Dt::MediumText
        | Dt::LongText
        | Dt::CharVarying(_) => FieldType::String,
        // 二进制族
        Dt::Blob(_)
        | Dt::Binary(_)
        | Dt::Varbinary(_)
        | Dt::Bytea
        | Dt::TinyBlob
        | Dt::MediumBlob
        | Dt::LongBlob
        | Dt::Clob(_) => FieldType::Bytes,
        // 枚举（MySQL/ClickHouse ENUM）→ Enum{values}
        Dt::Enum(members, _) => FieldType::Enum {
            values: members
                .iter()
                .map(|m| match m {
                    sqlparser::ast::EnumMember::Name(n) => n.clone(),
                    sqlparser::ast::EnumMember::NamedValue(n, _) => n.clone(),
                })
                .collect(),
        },
        // JSON → String（plans/1 §1.1 "Json→Utf8"，存储层统一按字符串存 JSON 文本）
        Dt::JSON | Dt::JSONB => FieldType::String,
        // UUID
        Dt::Uuid => FieldType::Uuid,
        // 其余未覆盖 → 兜底 String（与 plans/1 §1.2 arrow_to_pks 兜底一致）
        _ => {
            return Err(format!(
                "SQL 类型 '{dt}' 暂未映射到 PKS-DB FieldType，默认按 String 处理失败（请通过 DSQP schema API 指定类型）"
            ));
        }
    })
}

/// ExactNumberInfo（DECIMAL 精度标度）→ Decimal{precision, scale}。
fn exact_number_to_decimal(info: &ExactNumberInfo) -> crate::entity::field::FieldType {
    use crate::entity::field::FieldType;
    match info {
        ExactNumberInfo::None => FieldType::Decimal {
            precision: 38,
            scale: 0,
        },
        ExactNumberInfo::Precision(p) => FieldType::Decimal {
            precision: *p as u8,
            scale: 0,
        },
        ExactNumberInfo::PrecisionAndScale(p, s) => FieldType::Decimal {
            precision: *p as u8,
            scale: (*s).max(0) as u8,
        },
    }
}

// 重新导出过滤器模块的公共函数
pub use super::translator_filters::{
    extract_column_name, extract_expr_value, extract_filters_from_expr, extract_filters_from_query,
    translate_expr_to_filters,
};

/// 转译 SQL Statement 为 DsqpRequest
/// 无 schema 上下文的转译（旧入口，兼容既有调用）。
///
/// 注意：无列清单的 INSERT（`INSERT INTO t VALUES ...`）在此入口下无法
/// 确定列序会报错——持有 `PksDb` 的调用方应改用
/// [`translate_statement_to_dsqp_with_schema`]。
pub fn translate_statement_to_dsqp(statement: Statement) -> Result<DsqpRequest, String> {
    translate_statement_to_dsqp_with_schema(statement, &|_table| None)
}

/// 带 schema 查询回调的转译：无列清单 INSERT 按表 schema 用户列对位 VALUES。
///
/// 回调返回该表 schema 的**全部列名**（含内核注入的系统列，按存储列序）；
/// `_pks_` 前缀系统列不参与用户 VALUES 对位，按 null 补齐（nullable，内核回填）。
pub fn translate_statement_to_dsqp_with_schema(
    statement: Statement,
    schema_columns: &dyn Fn(&str) -> Option<Vec<String>>,
) -> Result<DsqpRequest, String> {
    match statement {
        // SELECT 查询
        Statement::Query(query) => translate_select(*query),

        // INSERT
        Statement::Insert { 0: insert } => {
            let table_name = insert_table_name(&insert.table)?;
            let columns: Vec<String> = insert.columns.iter().map(extract_object_name).collect();
            let source = insert
                .source
                .ok_or_else(|| "INSERT missing VALUES source".to_string())?;
            translate_insert(table_name, columns, *source, schema_columns)
        }

        // UPDATE - sqlparser 0.62 结构
        Statement::Update { 0: update } => {
            let table = update.table;
            let assignments = update.assignments;
            let selection = update.selection;

            translate_update(table, assignments, selection)
        }

        // DELETE
        Statement::Delete { 0: delete } => {
            let table_name = delete_table_name(&delete.from)?;
            let selection = delete.selection;
            translate_delete(table_name, selection)
        }

        // 🎯 DDL 语句支持（返回特殊标记，交由 DDL 处理器处理）
        Statement::CreateTable { .. } => Err("DDL_STATEMENT:CREATE_TABLE".into()),
        Statement::CreateIndex { .. } => Err("DDL_STATEMENT:CREATE_INDEX".into()),
        Statement::AlterTable { .. } => Err("DDL_STATEMENT:ALTER_TABLE".into()),
        Statement::Drop { .. } => Err("DDL_STATEMENT:DROP".into()),
        Statement::Truncate { .. } => Err("DDL_STATEMENT:TRUNCATE".into()),

        // 其他语句暂不支持
        _ => Err("unsupported SQL type (only SELECT/INSERT/UPDATE/DELETE + DDL are supported)".into()),
    }
}

/// 从 ObjectName 提取字符串表名/列名
fn extract_object_name(obj_name: &sqlparser::ast::ObjectName) -> String {
    obj_name
        .0
        .iter()
        .map(|part| match part {
            sqlparser::ast::ObjectNamePart::Identifier(ident) => ident.value.as_str(),
            _ => "",
        })
        .collect::<Vec<&str>>()
        .join(".")
}

/// 从 INSERT 的 TableObject 提取表名（仅支持 TableObject::TableName）。
fn insert_table_name(table: &sqlparser::ast::TableObject) -> Result<String, String> {
    use sqlparser::ast::TableObject;
    match table {
        TableObject::TableName(name) => {
            let full = extract_object_name(name);
            Ok(full
                .rsplit_once('.')
                .map(|(_, b)| b.to_string())
                .unwrap_or(full))
        }
        _ => Err("unsupported INSERT target (only table names)".into()),
    }
}

/// 从 DELETE 的 FromTable 提取首表名。
fn delete_table_name(from: &sqlparser::ast::FromTable) -> Result<String, String> {
    use sqlparser::ast::FromTable;
    let twj = match from {
        FromTable::WithFromKeyword(t) | FromTable::WithoutKeyword(t) => t,
    };
    let first = twj
        .first()
        .ok_or_else(|| "DELETE missing FROM table".to_string())?;
    extract_table_from_table_with_joins(first)
}

/// 从 ObjectName 提取单个 Ident (用于列名)
fn extract_ident_from_object_name(obj_name: sqlparser::ast::ObjectName) -> sqlparser::ast::Ident {
    if obj_name.0.len() == 1 {
        match obj_name.0.into_iter().next() {
            Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => ident,
            _ => sqlparser::ast::Ident::new("".to_string()),
        }
    } else {
        // 多部分标识符，取最后一部分
        match obj_name.0.into_iter().last() {
            Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => ident,
            _ => sqlparser::ast::Ident::new("".to_string()),
        }
    }
}

/// 转译 SELECT
fn translate_select(query: Query) -> Result<DsqpRequest, String> {
    // 提取表名
    let table_name = crate::sql_compat::parser::extract_table_from_body(&query.body)
        .ok_or("cannot extract table name from SELECT")?;

    // 提取字段
    let fields = extract_projection(&query.body, &table_name)?;

    // 转译 WHERE 条件为 filters
    let filters = extract_filters_from_query(&query)?;

    // 提取分页 + ORDER BY
    let pagination = extract_pagination(&query);
    let order_by = extract_order_by(&query);

    Ok(DsqpRequest {
        operation: DsqpOperation::Select,
        table: table_name,
        filters,
        fields,
        pagination,
        order_by,
        ..Default::default()
    })
}

/// 转译 INSERT（支持单行和多行 VALUES）
fn translate_insert(
    table_name: String,
    columns: Vec<String>,
    source: Query,
    schema_columns: &dyn Fn(&str) -> Option<Vec<String>>,
) -> Result<DsqpRequest, String> {
    // 从 source 中提取所有行 VALUES
    let all_rows = extract_values_from_query(source)?;

    // 🔴 无显式列清单的 INSERT（`INSERT INTO t VALUES (...)`）：原实现 columns
    // 为空 → 下方循环零次 → data 空对象 → 插入"成功"但零字段（静默丢整行数据，
    // sqllogictest 骨架接入时实锤）。修复：列序取表 schema 用户列（`_pks_` 前缀
    // 系统列不参与对位——nullable，data 缺失时内核默认处理）；用户列数与
    // VALUES 列数不符时报错而非静默吞数据。
    let columns = if columns.is_empty() {
        let row_width = all_rows.first().map(Vec::len).unwrap_or(0);
        let user_cols: Option<Vec<String>> = schema_columns(&table_name).map(|cols| {
            cols.into_iter()
                .filter(|c| !c.starts_with("_pks_"))
                .collect()
        });
        match user_cols {
            Some(user_cols) if user_cols.len() == row_width => user_cols,
            _ => {
                return Err(format!(
                    "INSERT INTO {table_name} 无列清单且无法确定列序（schema 用户列数与 VALUES 不匹配，VALUES {row_width} 列）"
                ));
            }
        }
    } else {
        columns
    };

    if all_rows.len() == 1 {
        // 单行：保持向后兼容，用 Value::Object
        let mut data = HashMap::new();
        let values = &all_rows[0];
        for (i, col) in columns.iter().enumerate() {
            if let Some(value) = values.get(i) {
                data.insert(col.clone(), value.clone());
            }
        }
        Ok(DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table_name,
            data: serde_json::json!(data),
            ..Default::default()
        })
    } else {
        // 多行：构造 Value::Array 批量数据
        let rows: Vec<HashMap<String, serde_json::Value>> = all_rows
            .iter()
            .map(|row_values| {
                let mut row_map = HashMap::new();
                for (i, col) in columns.iter().enumerate() {
                    if let Some(value) = row_values.get(i) {
                        row_map.insert(col.clone(), value.clone());
                    }
                }
                row_map
            })
            .collect();

        Ok(DsqpRequest {
            operation: DsqpOperation::BulkInsert, // 多行用 BulkInsert
            table: table_name,
            data: serde_json::json!(rows),
            ..Default::default()
        })
    }
}

/// 转译 UPDATE
fn translate_update(
    table: sqlparser::ast::TableWithJoins,
    assignment_list: Vec<sqlparser::ast::Assignment>,
    selection: Option<Expr>,
) -> Result<DsqpRequest, String> {
    let table_name = extract_table_from_table_with_joins(&table)?;

    let mut data = HashMap::new();
    for assignment in assignment_list {
        let key = extract_target_column(&assignment.target)?;
        let value = extract_expr_value(&assignment.value)?;
        if let Some(val) = value {
            data.insert(key, val);
        }
    }

    let filters = if let Some(sel) = selection {
        extract_filters_from_expr(&sel)?
    } else {
        return Err("UPDATE must include a WHERE clause (to prevent full-table update)".into());
    };

    Ok(DsqpRequest {
        operation: DsqpOperation::Update,
        table: table_name,
        data: serde_json::json!(data),
        filters,
        ..Default::default()
    })
}

/// 转译 DELETE
fn translate_delete(table_name: String, selection: Option<Expr>) -> Result<DsqpRequest, String> {
    let filters = if let Some(sel) = selection {
        extract_filters_from_expr(&sel)?
    } else {
        return Err("DELETE must include a WHERE clause (to prevent full-table deletion)".into());
    };

    Ok(DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table_name,
        filters,
        ..Default::default()
    })
}

// ===== 辅助函数 =====

/// 从 TableWithJoins 提取表名
fn extract_table_from_table_with_joins(
    twj: &sqlparser::ast::TableWithJoins,
) -> Result<String, String> {
    extract_table_from_table_factor(&twj.relation)
}

/// 从 TableFactor 提取表名
fn extract_table_from_table_factor(table: &sqlparser::ast::TableFactor) -> Result<String, String> {
    match table {
        sqlparser::ast::TableFactor::Table { name, .. } => Ok(extract_object_name(name)),
        _ => Err("unsupported table reference format".into()),
    }
}

/// 提取字段列表
///
/// 执行器按 `req.fields.get(&req.table)` 取投影列（见 executor/select.rs fetch_rows），
/// 故投影必须以**表名**为 key，而非字面量 "select"（否则执行器把 "select" 当成关联表名，
/// 触发「找不到关联路径」错误）。
fn extract_projection(
    body: &SetExpr,
    table_name: &str,
) -> Result<HashMap<String, Vec<String>>, String> {
    match body {
        SetExpr::Select(select) => {
            let mut fields = HashMap::new();
            let field_names: Vec<String> = select
                .projection
                .iter()
                .map(|item| match item {
                    sqlparser::ast::SelectItem::UnnamedExpr(expr) => extract_column_name(expr),
                    sqlparser::ast::SelectItem::ExprWithAlias { expr: _, alias } => {
                        alias.value.clone()
                    }
                    sqlparser::ast::SelectItem::ExprWithAliases { .. } => {
                        // 多个别名的情况，暂时返回空字符串
                        "".to_string()
                    }
                    sqlparser::ast::SelectItem::QualifiedWildcard(_, _) => "*".to_string(),
                    sqlparser::ast::SelectItem::Wildcard(_) => "*".to_string(),
                })
                .collect();

            // 仅当含具体列名时下推投影；纯 `SELECT *`（只含通配符）留空 fields →
            // 执行器走全表扫（execute_filtered_scan），避免 scan_projected 把 "*" 当列名查不到而返回空。
            let has_real_cols = field_names.iter().any(|f| f != "*");
            if has_real_cols {
                let cols: Vec<String> = field_names.into_iter().filter(|f| f != "*").collect();
                fields.insert(table_name.to_string(), cols);
            }

            Ok(fields)
        }
        _ => {
            let mut fields = HashMap::new();
            fields.insert(table_name.to_string(), vec!["*".to_string()]);
            Ok(fields)
        }
    }
}

/// 提取目标列名
fn extract_target_column(target: &sqlparser::ast::AssignmentTarget) -> Result<String, String> {
    match target {
        sqlparser::ast::AssignmentTarget::ColumnName(obj_name) => Ok(extract_object_name(obj_name)),
        _ => Err("unsupported assignment target".into()),
    }
}

/// 提取分页信息（LIMIT / OFFSET）
fn extract_pagination(query: &Query) -> Option<Pagination> {
    let lc = query.limit_clause.as_ref()?;
    let sqlparser::ast::LimitClause::LimitOffset { limit, offset, .. } = lc else {
        return None;
    };
    let has_limit = limit.is_some();
    let has_offset = offset.is_some();
    if !has_limit && !has_offset {
        return None;
    }
    let limit_val = limit
        .as_ref()
        .and_then(expr_to_u64)
        .unwrap_or(MAX_LIMIT) // 仅 OFFSET 时默认上限
        .min(MAX_LIMIT);
    let offset_val = offset
        .as_ref()
        .and_then(|o| expr_to_u64(&o.value))
        .unwrap_or(0);
    Some(Pagination {
        limit: limit_val,
        offset: offset_val,
    })
}

/// 提取 ORDER BY 列表
fn extract_order_by(query: &Query) -> Vec<OrderBy> {
    let Some(ob) = &query.order_by else {
        return Vec::new();
    };
    let sqlparser::ast::OrderByKind::Expressions(exprs) = &ob.kind else {
        return Vec::new(); // ORDER BY ALL 不支持
    };
    exprs
        .iter()
        .filter_map(|obe| {
            let field = extract_column_name(&obe.expr);
            if field.is_empty() || field == "*" {
                return None;
            }
            let direction = match obe.options.asc {
                Some(false) => SortDirection::Desc,
                _ => SortDirection::Asc, // Some(true) 或 None（默认）→ Asc
            };
            Some(OrderBy { field, direction })
        })
        .collect()
}

/// Expr → u64（仅字面量数字；其它返回 None）
fn expr_to_u64(expr: &Expr) -> Option<u64> {
    if let Expr::Value(v) = expr
        && let Value::Number(n, _) = &v.value
    {
        return n.parse::<u64>().ok();
    }
    None
}

/// 提取 VALUES 中的值
fn extract_values_from_query(query: Query) -> Result<Vec<Vec<serde_json::Value>>, String> {
    match *query.body {
        SetExpr::Values(values) => {
            // 修复：提取所有行 VALUES，而非只取 first()
            // sqlparser 0.62 使用 rows 字段
            let rows: Vec<Vec<serde_json::Value>> = values
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|expr| {
                            extract_expr_value(expr).map(|v| v.unwrap_or(serde_json::json!(null)))
                        })
                        .collect::<Result<_, _>>()
                })
                .collect::<Result<_, _>>()?;
            if rows.len() > MAX_INSERT_ROWS {
                return Err(format!(
                    "INSERT row count exceeds limit ({}), current: {}",
                    MAX_INSERT_ROWS,
                    rows.len()
                ));
            }
            Ok(rows)
        }
        _ => Err("INSERT-SELECT not yet supported".into()),
    }
}

const MAX_INSERT_ROWS: usize = 65536;
const MAX_LIMIT: u64 = 1_000_000;
