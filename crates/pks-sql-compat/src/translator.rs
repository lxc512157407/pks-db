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
        // 其余未覆盖 → 显式报错（注释撒谎清扫 2026-09-09：原注释称"兜底 String"，
        // 但实现直接 return Err；错误消息也自相矛盾。行为本身合理，但注释误导维护者）。
        _ => {
            return Err(format!(
                "SQL 类型 '{dt}' 暂未映射到 PKS-DB FieldType，请通过 DSQP schema API 指定类型"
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

/// 带 schema 查询回调的转译：无列清单 INSERT 按表 schema 用户列对位 VALUES；
/// **部分列 INSERT 缺列时按 schema DEFAULT 填充**（2026-09-08 实锤修复：
/// 此前缺列一律不填 → DSQP 路径插 Null，`v INTEGER DEFAULT 42` 列 INSERT
/// 指定列后读出 NULL 而非 42——test_default_not_null 语料实锤）。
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
            // 裸标识符折叠小写（对齐 DF enable_ident_normalization 与 DSQP
            // create_table 的 normalize_ident——双侧同折叠才互相找得到）；
            // 带引号保留原样 = SQL 标准大小写敏感语义
            sqlparser::ast::ObjectNamePart::Identifier(ident) => {
                if ident.quote_style.is_some() {
                    ident.value.clone()
                } else {
                    ident.value.to_ascii_lowercase()
                }
            }
            _ => String::new(),
        })
        .collect::<Vec<String>>()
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
#[allow(dead_code)] // sql-compat 演进保留的解析辅助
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

    // 🔴 SLT random/aggregates 实锤（2026-09-11）：DSQP 行模型是
    // HashMap<String, Value>——键天然去重，`SELECT col1, col1` 的第二个
    // col1 在出口被吞（期望 2 列只出 1 列）。重复列投影必须交 DataFusion。
    if let Some(cols) = fields.get(&table_name) {
        let uniq = cols.iter().collect::<std::collections::HashSet<_>>();
        if cols.len() != uniq.len() {
            return Err("投影含重复列名，DSQP 行模型（键去重）无法表达，交 DataFusion 处理".into());
        }
    }

    // 转译 WHERE 条件为 filters
    let filters = extract_filters_from_query(&query)?;

    // 提取分页 + ORDER BY
    let pagination = extract_pagination(&query);
    let order_by = extract_order_by(&query);
    // 🔴 SLT orderby_nosort 实锤：ORDER BY 项解析不了（序号映射失败/表达式键）时
    // extract_order_by 返回空 Vec——但原 SQL 带排序，空 order_by 会被当"无排序"
    // 执行（静默错序）。此处必须拒绝 DSQP 交 DataFusion（排序语义保真）。
    let has_order_by = query
        .order_by
        .as_ref()
        .is_some_and(|ob| matches!(&ob.kind, sqlparser::ast::OrderByKind::Expressions(e) if !e.is_empty()));
    if has_order_by && order_by.is_empty() {
        return Err("ORDER BY 键无法转译（序号/表达式形态），交 DataFusion 处理".into());
    }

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

    // P2x 修复（静默丢值/补空）：显式列清单下，每行 VALUES 表达式数必须与列数
    // 严格一致——原实现 values.get(i) 逐位取，多了静默丢、少了静默让列走空，
    // 且照常报成功（PG 两者均报 "INSERT has more/fewer expressions than target
    // columns"）。无列清单路径已有同款校验（schema 列序对位，见上方 user_cols）。
    for (row_no, values) in all_rows.iter().enumerate() {
        if values.len() != columns.len() {
            return Err(format!(
                "INSERT INTO {table_name}: row {} has {} expressions but {} target columns were given",
                row_no + 1,
                values.len(),
                columns.len()
            ));
        }
    }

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
        // P2x 修复（UPDATE SET x = NULL 静默丢赋值）：原实现 extract_expr_value 对
        // NULL 字面量返回 Ok(None)，`if let Some` 把整条赋值丢掉——`SET note = NULL`
        // 报成功但字段值不变（pgwire 直达无兜底）。NULL 字面量显式落 null；
        // 非常量表达式（列引用/运算）从"静默丢"改为显式报错（半更新比报错更危险）。
        let value = match &assignment.value {
            sqlparser::ast::Expr::Value(v)
                if matches!(v.value, sqlparser::ast::Value::Null) =>
            {
                serde_json::Value::Null
            }
            _ => match extract_expr_value(&assignment.value)? {
                Some(v) => v,
                None => {
                    return Err(format!(
                        "UPDATE SET {key}: only literal values (number/string/bool/NULL) are supported; got a non-constant expression"
                    ))
                }
            },
        };
        data.insert(key, value);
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
                    sqlparser::ast::SelectItem::UnnamedExpr(expr) => Ok(extract_column_name(expr)),
                    sqlparser::ast::SelectItem::ExprWithAlias { expr, alias } => {
                        // 🔴 2026-09-11 彻底修复：任何别名投影（显式 AS 或隐式 col col）
                        // 都无法在 DSQP 下推中正确处理。根因：
                        // - translator 下推送存储层原列名
                        // - runner 输出时按投影名找行键，别名键不存在
                        // - 即使 col==alias（隐式别名如 `col1 col1`），输出列名也是别名
                        //   而非原列名，导致值对不上（random/aggregates 17 条 mismatch）。
                        // 解决方案：所有 ExprWithAlias 一律拒绝 DSQP，整体交 DataFusion。
                        let col = extract_column_name(expr);
                        Err(format!(
                            "投影别名 {}{}，DSQP 行键无别名语义，交 DataFusion 处理",
                            alias.value,
                            if col.is_empty() { "".to_string() } else { format!(" (原列名 {col})") }
                        ))
                    }
                    sqlparser::ast::SelectItem::ExprWithAliases { .. } => {
                        // 多个别名的情况，暂时返回空字符串
                        Ok("".to_string())
                    }
                    sqlparser::ast::SelectItem::QualifiedWildcard(_, _) => Ok("*".to_string()),
                    sqlparser::ast::SelectItem::Wildcard(_) => Ok("*".to_string()),
                })
                .collect::<Result<Vec<_>, _>>()?;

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
        .unwrap_or(OFFSET_ONLY_LIMIT) // 仅 OFFSET：兜底对齐 executor 部署门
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
    // 🔴 SLT index/orderby_nosort 实锤（2026-09-05）：`ORDER BY 1 DESC`（投影序号
    // 形态）此前 `extract_column_name` 对序号返回空串 → `filter_map` **静默丢弃
    // 排序键** → DSQP 返回扫描序（错误顺序）。序号需映射回投影列名；映射不了
    // 的（星号投影/越界/表达式）保正确性优先：返回 None 让外层整条 SQL 拒绝
    // DSQP → 交 DataFusion（它能正确解析序号）。
    let proj_names: Option<Vec<String>> = match &*query.body {
        sqlparser::ast::SetExpr::Select(select) => {
            let names: Vec<Option<String>> = select
                .projection
                .iter()
                .map(|item| match item {
                    sqlparser::ast::SelectItem::UnnamedExpr(e) => {
                        let n = extract_column_name(e);
                        if n.is_empty() { None } else { Some(n) }
                    }
                    sqlparser::ast::SelectItem::ExprWithAlias { alias, .. } => {
                        Some(alias.value.clone())
                    }
                    // 星号/多别名 → 序号无法映射列名
                    _ => None,
                })
                .collect();
            if names.iter().all(Option::is_some) {
                Some(names.into_iter().map(Option::unwrap).collect())
            } else {
                None
            }
        }
        _ => None,
    };
    let mut out: Vec<OrderBy> = Vec::new();
    for obe in exprs {
        // 序号形态：ORDER BY 1 → 投影第 1 列
        let field = if let Some(n) = expr_to_u64(&obe.expr) {
            let Some(names) = &proj_names else {
                return Vec::new(); // 序号无法映射（星号/表达式投影）→ 放弃 DSQP
            };
            let Some(name) = names.get((n as usize).saturating_sub(1)) else {
                return Vec::new(); // 序号越界 → 放弃 DSQP
            };
            if (n as usize) < 1 || (n as usize) > names.len() {
                return Vec::new();
            }
            name.clone()
        } else {
            let f = extract_column_name(&obe.expr);
            if f.is_empty() || f == "*" {
                return Vec::new(); // 解析不了的 ORDER BY 项 → 放弃 DSQP（原静默丢弃会错序）
            }
            f
        };
        let direction = match obe.options.asc {
            Some(false) => SortDirection::Desc,
            _ => SortDirection::Asc, // Some(true) 或 None（默认）→ Asc
        };
        // 🔴 DuckDB topn 语料实锤（2026-09-08）：此前忽略 NULLS FIRST/LAST 子句
        // → DSQP 返回 nulls last（硬编码），与用户显式指定相悖。提取 nulls_first
        // 字段并传递到排序执行层。
        let nulls_first = obe.options.nulls_first;
        out.push(OrderBy { field, direction, nulls_first });
    }
    out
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
/// SQL 翻译层对显式 LIMIT 的钳位上限（与 protocol ABSOLUTE_MAX_LIMIT 一致）。
/// 真 bug #10：原值 1_000_000 与两层校验门不一致——仅 OFFSET 查询的 limit
/// 兜底值传入后被 protocol（10 万）拒绝；显式 LIMIT 大值被钳到 100 万再被
/// executor 门（1 万）拒绝，报错口径混乱。
const MAX_LIMIT: u64 = pks_protocol::validate::ABSOLUTE_MAX_LIMIT;
/// 仅 OFFSET（无 LIMIT）时 limit 的兜底值：语义=返回 OFFSET 后全部剩余行，
/// 取 executor 部署默认门（state.max_limit=10_000，dispatch.rs:124 校验用）
/// 一致值——超过此门的无界查询本就该显式写 LIMIT。OFFSET-only 大结果集
/// 场景走 DF 路径（无此门）不受影响。
const OFFSET_ONLY_LIMIT: u64 = 10_000;

// ══ plan41 #19 第 12 轮 mutants 热区补测（translator.rs 105 missed）══
// 口径：全走 SQL 字符串 → sqlparser 解析 → translate 断言（真实 AST，非手工构造）；
// FieldType 无 PartialEq，统一用 Debug 字符串断言（可杀 precision/scale 数值变异）。

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::GenericDialect;
    use sqlparser::parser::Parser;

    fn first_stmt(sql: &str) -> Statement {
        Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    fn translate_ok(sql: &str) -> DsqpRequest {
        translate_statement_to_dsqp(first_stmt(sql)).unwrap()
    }

    fn translate_err(sql: &str) -> String {
        translate_statement_to_dsqp(first_stmt(sql)).unwrap_err()
    }

    fn dbg_ft(ft: &crate::entity::field::FieldType) -> String {
        format!("{ft:?}")
    }

    /// CAST(1 AS <ty>) → 取真实 DataType 走映射（避免手工构造带参变体）
    fn cast_ft(ty_sql: &str) -> Result<crate::entity::field::FieldType, String> {
        let Statement::Query(q) = first_stmt(&format!("SELECT CAST(1 AS {ty_sql})")) else {
            panic!("expected query");
        };
        let SetExpr::Select(sel) = &*q.body else {
            panic!("expected select");
        };
        let expr = match &sel.projection[0] {
            sqlparser::ast::SelectItem::UnnamedExpr(e) => e,
            _ => panic!("expected unnamed expr"),
        };
        let Expr::Cast { data_type, .. } = expr else {
            panic!("expected cast expr");
        };
        sql_data_type_to_field_type(data_type)
    }

    /// MySQL 方言 CREATE TABLE 首列类型（ENUM/UNSIGNED/BLOB 等 MySQL 系类型）
    fn mysql_ddl_ft(sql: &str) -> crate::entity::field::FieldType {
        match Parser::parse_sql(&sqlparser::dialect::MySqlDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
        {
            Statement::CreateTable(ct) => {
                sql_data_type_to_field_type(&ct.columns[0].data_type).unwrap()
            }
            _ => panic!("expected create table"),
        }
    }

    #[test]
    fn test_type_map_int_family() {
        for sql in ["INT", "INTEGER", "BIGINT", "SMALLINT"] {
            assert_eq!(dbg_ft(&cast_ft(sql).unwrap()), "I64", "ty={sql}");
        }
        // 无参单变体直接构造；带参变体 Int2/Int4/Int8 传 None
        use sqlparser::ast::DataType as Dt;
        for dt in [
            Dt::Int2(None),
            Dt::Int4(None),
            Dt::Int8(None),
            Dt::Int16,
            Dt::Int32,
            Dt::Int64,
        ] {
            assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), "I64");
        }
    }

    #[test]
    fn test_type_map_float_family() {
        for sql in ["DOUBLE", "REAL", "FLOAT", "DOUBLE PRECISION"] {
            assert_eq!(dbg_ft(&cast_ft(sql).unwrap()), "F64", "ty={sql}");
        }
        use sqlparser::ast::DataType as Dt;
        for dt in [Dt::Float4, Dt::Float8, Dt::Float64, Dt::DoublePrecision] {
            assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), "F64");
        }
    }

    #[test]
    fn test_type_map_scalar_kinds() {
        use sqlparser::ast::DataType as Dt;
        // BOOLEAN 走 CAST；Bool 单变体直接构造
        assert_eq!(dbg_ft(&cast_ft("BOOLEAN").unwrap()), "Bool");
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Bool).unwrap()), "Bool");
        assert_eq!(dbg_ft(&cast_ft("DATE").unwrap()), "Date");
        assert_eq!(dbg_ft(&cast_ft("TIMESTAMP").unwrap()), "Timestamp");
        assert_eq!(dbg_ft(&cast_ft("VARCHAR(50)").unwrap()), "String");
        assert_eq!(dbg_ft(&cast_ft("CHAR(2)").unwrap()), "String");
        assert_eq!(dbg_ft(&cast_ft("TEXT").unwrap()), "String");
        // 单变体：Text 族 / 二进制 Bytea / JSON→String / JSONB / Uuid
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Text).unwrap()), "String");
        assert_eq!(
            dbg_ft(&sql_data_type_to_field_type(&Dt::TinyText).unwrap()),
            "String"
        );
        assert_eq!(
            dbg_ft(&sql_data_type_to_field_type(&Dt::Bytea).unwrap()),
            "Bytes"
        );
        assert_eq!(
            dbg_ft(&sql_data_type_to_field_type(&Dt::JSON).unwrap()),
            "String"
        );
        assert_eq!(
            dbg_ft(&sql_data_type_to_field_type(&Dt::JSONB).unwrap()),
            "String"
        );
        assert_eq!(dbg_ft(&sql_data_type_to_field_type(&Dt::Uuid).unwrap()), "Uuid");
    }

    #[test]
    fn test_type_map_decimal_variants() {
        use sqlparser::ast::DataType as Dt;
        // 无精度 → 默认 38/0；Precision(p) → p/0；PrecisionAndScale → 保留；负 scale 钳 0
        let cases: [(Dt, &str); 5] = [
            (Dt::Decimal(ExactNumberInfo::None), "Decimal { precision: 38, scale: 0 }"),
            (Dt::Numeric(ExactNumberInfo::Precision(12)), "Decimal { precision: 12, scale: 0 }"),
            (
                Dt::Decimal(ExactNumberInfo::PrecisionAndScale(10, 2)),
                "Decimal { precision: 10, scale: 2 }",
            ),
            (
                Dt::Dec(ExactNumberInfo::PrecisionAndScale(10, -1)),
                "Decimal { precision: 10, scale: 0 }",
            ),
            (Dt::BigDecimal(ExactNumberInfo::None), "Decimal { precision: 38, scale: 0 }"),
        ];
        for (dt, want) in cases {
            assert_eq!(dbg_ft(&sql_data_type_to_field_type(&dt).unwrap()), want);
        }
    }

    #[test]
    fn test_type_map_enum_and_unsigned_mysql() {
        // ENUM('a','b') → Enum{values:[a,b]}
        let ft = mysql_ddl_ft("CREATE TABLE t (c ENUM('a','b'))");
        assert_eq!(dbg_ft(&ft), "Enum { values: [\"a\", \"b\"] }");
        // 无符号整族 → 仍 I64
        let ft = mysql_ddl_ft("CREATE TABLE t (c BIGINT UNSIGNED)");
        assert_eq!(dbg_ft(&ft), "I64");
        // MySQL BLOB / VARBINARY → Bytes
        assert_eq!(dbg_ft(&mysql_ddl_ft("CREATE TABLE t (c BLOB)")), "Bytes");
        assert_eq!(dbg_ft(&mysql_ddl_ft("CREATE TABLE t (c VARBINARY(10))")), "Bytes");
    }

    #[test]
    fn test_type_map_unmapped_err() {
        // INTERVAL 与 TINYINT 均未映射 → Err（注意：兜底注释说 String，实际是 Err——按实际行为断言）
        assert!(cast_ft("INTERVAL").is_err());
        assert!(cast_ft("TINYINT").is_err());
        let err = cast_ft("TINYINT").unwrap_err();
        assert!(err.contains("暂未映射"), "actual: {err}");
    }

    #[test]
    fn test_select_full_pipeline() {
        let req = translate_ok(
            "SELECT name, age FROM users WHERE age > 18 ORDER BY age DESC, id LIMIT 5 OFFSET 3",
        );
        assert!(matches!(req.operation, DsqpOperation::Select));
        assert_eq!(req.table, "users");
        assert_eq!(req.filters.get("age"), Some(&serde_json::json!({"$gt": 18})));
        assert_eq!(
            req.fields.get("users"),
            Some(&vec!["name".to_string(), "age".to_string()])
        );
        let p = req.pagination.expect("pagination");
        assert_eq!((p.limit, p.offset), (5, 3));
        assert_eq!(req.order_by.len(), 2);
        assert_eq!(req.order_by[0].field, "age");
        assert!(matches!(req.order_by[0].direction, SortDirection::Desc));
        assert_eq!(req.order_by[1].field, "id");
        assert!(matches!(req.order_by[1].direction, SortDirection::Asc));
    }

    #[test]
    fn test_select_star_and_mixed_projection() {
        // 纯 *：fields 留空（走全表扫）
        let req = translate_ok("SELECT * FROM t");
        assert!(req.fields.is_empty());
        assert!(req.pagination.is_none());
        assert!(req.order_by.is_empty());
        // * 混具体列：只下推具体列
        let req = translate_ok("SELECT *, age FROM t");
        assert_eq!(req.fields.get("t"), Some(&vec!["age".to_string()]));
    }

    #[test]
    fn test_select_alias_and_qualified() {
        // 别名投影现行契约：带 AS 别名的投影**整条 Err 交 DataFusion**
        //（"DSQP 行键无别名语义"——与表达式投影路由修复同族：静默丢弃别名/
        // 下推原始列曾致 SLT 反噬，现显式拒绝由 DF 保证投影序与命名）
        let err = translate_err("SELECT t.age AS a, t.name FROM t");
        assert!(err.contains("别名") && err.contains("DataFusion"), "别名投影显式拒绝：{err}");
        // 无别名限定列仍走 DSQP 下推
        let req = translate_ok("SELECT t.age, t.name FROM t");
        assert_eq!(
            req.fields.get("t"),
            Some(&vec!["t.age".to_string(), "t.name".to_string()])
        );
    }

    #[test]
    fn test_insert_single_row() {
        let req = translate_ok("INSERT INTO users (name, age) VALUES ('bob', 30)");
        assert!(matches!(req.operation, DsqpOperation::Insert));
        assert_eq!(req.table, "users");
        assert_eq!(
            req.data,
            serde_json::json!({"name": "bob", "age": 30})
        );
    }

    #[test]
    fn test_insert_multi_row_bulk() {
        let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y')");
        assert!(matches!(req.operation, DsqpOperation::BulkInsert));
        assert_eq!(
            req.data,
            serde_json::json!([{"a": 1, "b": "x"}, {"a": 2, "b": "y"}])
        );
    }

    #[test]
    fn test_insert_qualified_table_takes_leaf() {
        // insert_table_name 取末段（db.users → users）
        let req = translate_ok("INSERT INTO db.users (a) VALUES (1)");
        assert_eq!(req.table, "users");
    }

    #[test]
    fn test_insert_no_columns_schema_alignment() {
        // 无列清单 + schema 回调：用户列对位（_pks_ 前缀系统列被过滤）
        let seen = std::cell::RefCell::new(Vec::new());
        let schema = |t: &str| -> Option<Vec<String>> {
            seen.borrow_mut().push(t.to_string());
            Some(vec!["_pks_id".to_string(), "a".to_string(), "b".to_string()])
        };
        let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
        let req = translate_statement_to_dsqp_with_schema(stmt, &schema).unwrap();
        assert_eq!(seen.borrow().as_slice(), ["t"]);
        assert_eq!(req.data, serde_json::json!({"a": 1, "b": "x"}));
    }

    #[test]
    fn test_insert_no_columns_mismatch_or_absent_schema() {
        // schema 列数与 VALUES 不匹配 → Err（不静默吞数据）
        let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
        let err = translate_statement_to_dsqp_with_schema(stmt, &|_| {
            Some(vec!["a".to_string()])
        })
        .unwrap_err();
        assert!(err.contains("无列清单"), "actual: {err}");
        // 无 schema → Err
        let stmt = first_stmt("INSERT INTO t VALUES (1, 'x')");
        assert!(translate_statement_to_dsqp_with_schema(stmt, &|_| None).is_err());
    }

    #[test]
    fn test_insert_select_source_unsupported() {
        let err = translate_err("INSERT INTO t (a) SELECT 1");
        assert_eq!(err, "INSERT-SELECT not yet supported");
    }

    #[test]
    fn test_insert_row_limit_boundary() {
        let values = |n: usize| {
            format!(
                "INSERT INTO t (a) VALUES {}",
                (0..n).map(|_| "(1)").collect::<Vec<_>>().join(",")
            )
        };
        // 恰好 65536 行放行（杀 >= 变异）；65537 行拒绝
        assert!(translate_statement_to_dsqp(first_stmt(&values(65536))).is_ok());
        let err = translate_statement_to_dsqp(first_stmt(&values(65537))).unwrap_err();
        assert!(err.contains("exceeds limit"), "actual: {err}");
    }

    #[test]
    fn test_update_basic_and_qualified_table() {
        let req = translate_ok("UPDATE users SET name = 'x', age = 5 WHERE id = 1");
        assert!(matches!(req.operation, DsqpOperation::Update));
        assert_eq!(req.table, "users");
        assert_eq!(req.data, serde_json::json!({"name": "x", "age": 5}));
        assert_eq!(req.filters.get("id"), Some(&serde_json::json!(1)));
        // UPDATE 的表名保留全限定（与 INSERT 取末段不同——按实际行为断言）
        let req = translate_ok("UPDATE db.users SET a = 1 WHERE b = 2");
        assert_eq!(req.table, "db.users");
    }

    #[test]
    fn test_update_delete_without_where_rejected() {
        // 无 WHERE 的 UPDATE/DELETE 一律拒绝（防全表误伤）
        assert!(translate_err("UPDATE t SET a = 1").contains("WHERE"));
        assert!(translate_err("DELETE FROM t").contains("WHERE"));
    }

    #[test]
    fn test_delete_basic() {
        let req = translate_ok("DELETE FROM users WHERE id = 1");
        assert!(matches!(req.operation, DsqpOperation::Delete));
        assert_eq!(req.table, "users");
        assert_eq!(req.filters.get("id"), Some(&serde_json::json!(1)));
    }

    #[test]
    fn test_update_set_null_is_preserved() {
        // P2x 回归（UPDATE SET x = NULL 静默丢赋值）：原实现 extract_expr_value
        // 对 NULL 返回 Ok(None) 被 `if let Some` 丢弃——SET note = NULL 报成功
        // 但字段不变。修复后 NULL 字面量必须显式落到 data。
        let req = translate_ok("UPDATE users SET note = NULL WHERE id = 1");
        assert_eq!(req.data.get("note"), Some(&serde_json::Value::Null));

        // 混合赋值：NULL 与常量共存，各自落位
        let req = translate_ok("UPDATE users SET note = NULL, age = 5 WHERE id = 1");
        assert_eq!(req.data.get("note"), Some(&serde_json::Value::Null));
        assert_eq!(req.data.get("age"), Some(&serde_json::json!(5)));
    }

    #[test]
    fn test_update_set_non_constant_expression_errors() {
        // P2x 回归（半更新比报错更危险）：非常量表达式（列引用/运算）从静默
        // 丢赋值改为显式报错。
        let err = translate_err("UPDATE users SET a = b WHERE id = 1");
        assert!(
            err.contains("only literal values") || err.contains("non-constant"),
            "unexpected error: {err}"
        );
        let err = translate_err("UPDATE users SET a = 1 + 2 WHERE id = 1");
        assert!(
            err.contains("only literal values") || err.contains("non-constant"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_insert_column_count_mismatch_rejected() {
        // P2x 回归（静默丢值/补空）：显式列清单下表达式数≠列数必须报错
        // （PG："INSERT has more/fewer expressions than target columns"）。
        let err = translate_err("INSERT INTO t (a, b, c) VALUES (1, 2)");
        assert!(
            err.contains("expressions") && err.contains("target columns"),
            "unexpected error: {err}"
        );
        let err = translate_err("INSERT INTO t (a, b) VALUES (1, 2, 3)");
        assert!(
            err.contains("expressions") && err.contains("target columns"),
            "unexpected error: {err}"
        );
        // 恰好相等照常通过
        let req = translate_ok("INSERT INTO t (a, b) VALUES (1, 2)");
        assert!(matches!(req.operation, DsqpOperation::Insert));
    }

    #[test]
    fn test_ddl_marker_strings() {
        // 五类 DDL 返回标记串，交由 lib.rs handle_ddl_statement 分派
        let cases = [
            ("CREATE TABLE t (a INT)", "DDL_STATEMENT:CREATE_TABLE"),
            ("CREATE INDEX i ON t (a)", "DDL_STATEMENT:CREATE_INDEX"),
            ("ALTER TABLE t ADD COLUMN c INT", "DDL_STATEMENT:ALTER_TABLE"),
            ("DROP TABLE t", "DDL_STATEMENT:DROP"),
            ("TRUNCATE TABLE t", "DDL_STATEMENT:TRUNCATE"),
        ];
        for (sql, marker) in cases {
            assert_eq!(translate_err(sql), marker, "sql={sql}");
        }
        // 非 DDL 的不支持语句走通用错误
        assert!(translate_err("BEGIN").contains("unsupported SQL type"));
    }

    #[test]
    fn test_pagination_offset_only_and_limit_clamp() {
        // 仅 OFFSET：limit 兜底 OFFSET_ONLY_LIMIT（真 bug #10：原 1_000_000
        // 被 protocol 10 万门拒；现对齐 executor 部署门 1 万，OFFSET-only
        // 查询直达分页语义，大结果集走 DF 路径）
        let req = translate_ok("SELECT * FROM t OFFSET 3");
        let p = req.pagination.expect("pagination");
        assert_eq!((p.limit, p.offset), (10_000, 3));
        // LIMIT 超上限钳位（与 protocol ABSOLUTE_MAX_LIMIT 一致）
        let req = translate_ok("SELECT * FROM t LIMIT 2000000");
        assert_eq!(req.pagination.unwrap().limit, 100_000);
        // 正常 LIMIT 单独
        let req = translate_ok("SELECT * FROM t LIMIT 7");
        assert_eq!(req.pagination.unwrap().limit, 7);
    }

    #[test]
    fn test_order_by_unextractable_rejects() {
        // 🔴 2026-09-05 修订（SLT orderby_nosort 1810 条 mismatch 实锤）：
        // 原"解析不了的 ORDER BY 项静默过滤"会静默错序（丢首键只按次键排，
        // 输出顺序与 SQL 语义不符）。改为整条拒绝 DSQP 交 DataFusion。
        let err = translate_err("SELECT * FROM t ORDER BY COUNT(*)");
        assert!(err.contains("ORDER BY"), "实际: {err}");
        // 未知键 + 已知键混合：任一键解析不了 → 整条拒绝（不能部分排序）
        let err = translate_err("SELECT * FROM t ORDER BY COUNT(*), id DESC");
        assert!(err.contains("ORDER BY"), "实际: {err}");
    }
}
