//! SQL → DsqpRequest 转译器
//!
//! 将 sqlparser-rs 的 Statement 转换为 PKS-DB 的 DsqpRequest。
//! 支持简单 CRUD 操作，复杂查询暂不支持。

use crate::protocol::{DsqpOperation, DsqpRequest, OrderBy, Pagination, SortDirection};
use sqlparser::ast::{Expr, Query, SetExpr, Statement, Value};
use std::collections::HashMap;

/// 转译 SQL Statement 为 DsqpRequest
pub fn translate_statement_to_dsqp(statement: Statement) -> Result<DsqpRequest, String> {
    match statement {
        // SELECT 查询
        Statement::Query(query) => translate_select(*query),

        // INSERT
        Statement::Insert { 0: insert } => {
            let table_name = insert_table_name(&insert.table)?;
            let columns: Vec<String> = insert.columns.iter().map(extract_object_name).collect();
            let source = insert
                .source
                .ok_or_else(|| "INSERT 缺少 VALUES 源".to_string())?;
            translate_insert(table_name, columns, *source)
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
        _ => Err("暂不支持的 SQL 类型（仅支持 SELECT/INSERT/UPDATE/DELETE + DDL）".into()),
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
        _ => Err("不支持的 INSERT 目标（仅支持表名）".into()),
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
        .ok_or_else(|| "DELETE 缺少 FROM 表".to_string())?;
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
        .ok_or("无法从 SELECT 中提取表名")?;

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
) -> Result<DsqpRequest, String> {
    // 从 source 中提取所有行 VALUES
    let all_rows = extract_values_from_query(source)?;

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
        return Err("UPDATE 必须包含 WHERE 条件（防止全表更新）".into());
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
        return Err("DELETE 必须包含 WHERE 条件（防止全表删除）".into());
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
        _ => Err("不支持的表引用格式".into()),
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

/// 提取列名
fn extract_column_name(expr: &Expr) -> String {
    match expr {
        Expr::Identifier(ident) => ident.value.clone(),
        Expr::CompoundIdentifier(idents) => idents
            .iter()
            .map(|id| id.value.as_str())
            .collect::<Vec<&str>>()
            .join("."),
        _ => "*".to_string(),
    }
}

/// 提取目标列名
fn extract_target_column(target: &sqlparser::ast::AssignmentTarget) -> Result<String, String> {
    match target {
        sqlparser::ast::AssignmentTarget::ColumnName(obj_name) => Ok(extract_object_name(obj_name)),
        _ => Err("不支持的赋值目标".into()),
    }
}

/// 从查询中提取过滤器
fn extract_filters_from_query(query: &Query) -> Result<HashMap<String, serde_json::Value>, String> {
    match &*query.body {
        SetExpr::Select(select) => {
            if let Some(selection) = &select.selection {
                extract_filters_from_expr(selection)
            } else {
                Ok(HashMap::new())
            }
        }
        _ => Ok(HashMap::new()),
    }
}

/// 从表达式中提取过滤器
fn extract_filters_from_expr(expr: &Expr) -> Result<HashMap<String, serde_json::Value>, String> {
    let mut filters = HashMap::new();
    translate_expr_to_filters(expr, &mut filters)?;
    Ok(filters)
}

/// 递归转译表达式为 filters
fn translate_expr_to_filters(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    match expr {
        // 逻辑运算 AND：必须先于通用 BinaryOp 臂匹配，否则会被下面的比较臂吞掉。
        Expr::BinaryOp {
            op: sqlparser::ast::BinaryOperator::And,
            left,
            right,
        } => {
            translate_expr_to_filters(left, filters)?;
            translate_expr_to_filters(right, filters)?;
        }

        // 二元比较：age > 18
        Expr::BinaryOp { left, op, right } => {
            let field = extract_column_name(left);
            let (op_str, value) = extract_binary_op_filter(op, right)?;

            // 注意：DSQP filter 解析器（protocol::parse_filter / PaxBackend）**不识别 `$eq`**——
            // 等值必须用**裸值** `{field: val}`；范围算子（$gt/$gte/$lt/$lte/$ne）用对象形式。
            // value 在 extract_binary_op_filter 中保证为 Some（NULL/非常量 → Err → DataFusion）。
            if op_str == "$eq" {
                filters.insert(field, value);
            } else {
                let entry = filters
                    .entry(field)
                    .or_insert_with(|| serde_json::json!({}));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(op_str, value);
                }
            }
        }

        Expr::Nested(e) => {
            translate_expr_to_filters(e, filters)?;
        }

        // 不支持的 WHERE 表达式（IN 列表 / IS NULL / LIKE / NOT / 函数 等）：返回 Err，
        // 让上层 translate 失败 → router 兜底到 DataFusion。
        // （此前是 `_ => {}` 静默丢弃，导致这些过滤被忽略、错误返回全表。）
        _ => {
            return Err(
                "不支持的 WHERE 表达式（IN/IS NULL/LIKE/函数等），交 DataFusion 处理".into(),
            );
        }
    }
    Ok(())
}

/// 提取二元操作的过滤器。
/// 右侧值无法提取（NULL/非常量）时返回 Err → 交 DataFusion 处理（正确处理 NULL 三值逻辑）。
fn extract_binary_op_filter(
    op: &sqlparser::ast::BinaryOperator,
    right: &Expr,
) -> Result<(String, serde_json::Value), String> {
    let op_str = match op {
        sqlparser::ast::BinaryOperator::Eq => "$eq",
        sqlparser::ast::BinaryOperator::NotEq => "$ne",
        sqlparser::ast::BinaryOperator::Lt => "$lt",
        sqlparser::ast::BinaryOperator::Gt => "$gt",
        sqlparser::ast::BinaryOperator::LtEq => "$lte",
        sqlparser::ast::BinaryOperator::GtEq => "$gte",
        _ => return Err(format!("暂不支持运算符: {:?}", op)),
    };

    let value = extract_expr_value(right)?
        .ok_or_else(|| "WHERE 条件含 NULL 或非常量值，交 DataFusion 处理".to_string())?;
    Ok((op_str.to_string(), value))
}

/// 提取表达式值
fn extract_expr_value(expr: &Expr) -> Result<Option<serde_json::Value>, String> {
    match expr {
        Expr::Value(val) => {
            let json_val = match &val.value {
                Value::Number(n, _) => {
                    // 尝试解析为整数或浮点数
                    if n.contains('.') {
                        serde_json::json!(n.parse::<f64>().unwrap_or(0.0))
                    } else {
                        serde_json::json!(n.parse::<i64>().unwrap_or(0))
                    }
                }
                Value::SingleQuotedString(s) => serde_json::json!(s),
                Value::DoubleQuotedString(s) => serde_json::json!(s),
                _ => return Ok(None),
            };
            Ok(Some(json_val))
        }
        _ => Ok(None),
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
    let limit_val = limit.as_ref().and_then(expr_to_u64).unwrap_or(u64::MAX); // 仅 OFFSET 时无上限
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
            values
                .rows
                .iter()
                .map(|row| {
                    row.iter()
                        .map(|expr| {
                            extract_expr_value(expr).map(|v| v.unwrap_or(serde_json::json!(null)))
                        })
                        .collect()
                })
                .collect()
        }
        _ => Err("INSERT-SELECT 暂不支持".into()),
    }
}
