//! SQL → DsqpRequest 转译器
//!
//! 将 sqlparser-rs 的 Statement 转换为 PKS-DB 的 DsqpRequest。
//! 支持简单 CRUD 操作，复杂查询暂不支持。

use crate::protocol::{DsqpOperation, DsqpRequest, Pagination};
use sqlparser::ast::{Expr, Query, SetExpr, Statement, Value};
use std::collections::HashMap;

/// 转译 SQL Statement 为 DsqpRequest
pub fn translate_statement_to_dsqp(statement: Statement) -> Result<DsqpRequest, String> {
    match statement {
        // SELECT 查询
        Statement::Query(query) => translate_select(*query),

        // INSERT - sqlparser 0.62 使用不同的结构
        Statement::Insert { 0: insert } => {
            // 在 sqlparser 0.62 中，Insert 结构可能完全改变
            // 让我们先处理结构不匹配的问题
            return Err("INSERT 语句支持待完善（sqlparser 0.62 API 变化）".into());
        }

        // UPDATE - sqlparser 0.62 结构
        Statement::Update { 0: update } => {
            let table = update.table;
            let assignments = update.assignments;
            let selection = update.selection;

            translate_update(table, assignments, selection)
        }

        // DELETE - sqlparser 0.62 使用 from 字段 (FromTable 类型)
        Statement::Delete { 0: delete } => {
            // 暂时简化处理，DELETE 支持待完善
            return Err("DELETE 语句支持待完善（sqlparser 0.62 API 变化）".into());
        }

        // 其他语句暂不支持
        _ => Err("暂不支持的 SQL 类型（仅支持 SELECT/INSERT/UPDATE/DELETE）".into()),
    }
}

/// 从 ObjectName 提取字符串表名/列名
fn extract_object_name(obj_name: &sqlparser::ast::ObjectName) -> String {
    obj_name.0.iter().map(|part| match part {
        sqlparser::ast::ObjectNamePart::Identifier(ident) => ident.value.as_str(),
        _ => "",
    }).collect::<Vec<&str>>().join(".")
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

    // 提取分页信息
    let pagination = extract_pagination(&query);

    Ok(DsqpRequest {
        operation: DsqpOperation::Select,
        table: table_name,
        filters,
        fields,
        pagination,
        ..Default::default()
    })
}

/// 转译 INSERT
fn translate_insert(
    table_name: String,
    columns: Vec<sqlparser::ast::Ident>,
    source: Query,
) -> Result<DsqpRequest, String> {
    let mut data = HashMap::new();

    // 从 source 中提取 VALUES
    let values = extract_values_from_query(source)?;

    for (i, col) in columns.iter().enumerate() {
        if let Some(value) = values.get(i) {
            data.insert(col.value.clone(), value.clone());
        }
    }

    Ok(DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table_name,
        data: serde_json::json!(data),
        ..Default::default()
    })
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
fn translate_delete(
    table_name: String,
    selection: Option<Expr>,
) -> Result<DsqpRequest, String> {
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
fn extract_table_from_table_with_joins(twj: &sqlparser::ast::TableWithJoins) -> Result<String, String> {
    extract_table_from_table_factor(&twj.relation)
}

/// 从 TableFactor 提取表名
fn extract_table_from_table_factor(table: &sqlparser::ast::TableFactor) -> Result<String, String> {
    match table {
        sqlparser::ast::TableFactor::Table { name, .. } => {
            Ok(extract_object_name(name))
        }
        _ => Err("不支持的表引用格式".into()),
    }
}

/// 提取字段列表
///
/// 执行器按 `req.fields.get(&req.table)` 取投影列（见 executor/select.rs fetch_rows），
/// 故投影必须以**表名**为 key，而非字面量 "select"（否则执行器把 "select" 当成关联表名，
/// 触发「找不到关联路径」错误）。
fn extract_projection(body: &SetExpr, table_name: &str) -> Result<HashMap<String, Vec<String>>, String> {
    match body {
        SetExpr::Select(select) => {
            let mut fields = HashMap::new();
            let field_names: Vec<String> = select
                .projection
                .iter()
                .map(|item| match item {
                    sqlparser::ast::SelectItem::UnnamedExpr(expr) => extract_column_name(expr),
                    sqlparser::ast::SelectItem::ExprWithAlias { expr, alias } => {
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

            if !field_names.is_empty() {
                fields.insert(table_name.to_string(), field_names);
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
        Expr::CompoundIdentifier(idents) => {
            idents.iter().map(|id| id.value.as_str()).collect::<Vec<&str>>().join(".")
        }
        _ => "*".to_string(),
    }
}

/// 提取目标列名
fn extract_target_column(target: &sqlparser::ast::AssignmentTarget) -> Result<String, String> {
    match target {
        sqlparser::ast::AssignmentTarget::ColumnName(obj_name) => {
            Ok(extract_object_name(obj_name))
        }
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
fn translate_expr_to_filters(expr: &Expr, filters: &mut HashMap<String, serde_json::Value>) -> Result<(), String> {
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

            // 执行器期望 {field: {"$op": value}}（见 round6_p0_core_tests.rs:975
            // filters: HashMap::from([("age", json!({"$gt": 5}))])）。
            // 同字段多次条件（如 age>10 AND age<20）合并进同一对象。
            if let Some(val) = value {
                let entry = filters.entry(field).or_insert_with(|| serde_json::json!({}));
                if let Some(obj) = entry.as_object_mut() {
                    obj.insert(op_str, val);
                }
            }
        }

        Expr::Nested(e) => {
            translate_expr_to_filters(e, filters)?;
        }

        _ => {} // 忽略不支持的表达式
    }
    Ok(())
}

/// 提取二元操作的过滤器
fn extract_binary_op_filter(
    op: &sqlparser::ast::BinaryOperator,
    right: &Expr,
) -> Result<(String, Option<serde_json::Value>), String> {
    let op_str = match op {
        sqlparser::ast::BinaryOperator::Eq => "$eq",
        sqlparser::ast::BinaryOperator::NotEq => "$ne",
        sqlparser::ast::BinaryOperator::Lt => "$lt",
        sqlparser::ast::BinaryOperator::Gt => "$gt",
        // sqlparser 0.62 不再有 Le/Ge，使用 LtEq/GtEq
        sqlparser::ast::BinaryOperator::LtEq => "$lte",
        sqlparser::ast::BinaryOperator::GtEq => "$gte",
        _ => return Err(format!("暂不支持运算符: {:?}", op)),
    };

    let value = extract_expr_value(right)?;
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

/// 提取分页信息
fn extract_pagination(query: &Query) -> Option<Pagination> {
    // 检查 LIMIT - sqlparser 0.62 使用 limit_clause (LimitClause 类型)
    if let Some(limit_clause) = &query.limit_clause {
        // LimitClause 可能包含 Expr 或其他结构
        // 这里暂时返回 None，待完善
        None
    } else {
        None
    }
}

/// 提取 VALUES 中的值
fn extract_values_from_query(query: Query) -> Result<Vec<serde_json::Value>, String> {
    match *query.body {
        SetExpr::Values(values) => {
            // 提取第一行 VALUES - sqlparser 0.62 使用 rows 字段
            if let Some(first_row) = values.rows.first() {
                first_row
                    .iter()
                    .map(|expr| extract_expr_value(expr).map(|v| v.unwrap_or(serde_json::json!(null))))
                    .collect()
            } else {
                Ok(vec![])
            }
        }
        _ => Err("INSERT-SELECT 暂不支持".into()),
    }
}
