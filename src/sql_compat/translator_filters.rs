//! SQL 过滤器提取模块
//!
//! 提供从SQL表达式中提取过滤条件的功能，
//! 将WHERE条件转换为DSQP兼容的过滤器格式。

use serde_json::json;
use sqlparser::ast::{BinaryOperator, Expr};
use std::collections::HashMap;

/// 从查询中提取过滤器
pub fn extract_filters_from_query(
    query: &sqlparser::ast::Query,
) -> Result<HashMap<String, serde_json::Value>, String> {
    match &*query.body {
        sqlparser::ast::SetExpr::Select(select) => {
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
pub fn extract_filters_from_expr(
    expr: &Expr,
) -> Result<HashMap<String, serde_json::Value>, String> {
    const MAX_EXPR_DEPTH: usize = 100;
    if expr_depth(expr) > MAX_EXPR_DEPTH {
        return Err(format!(
            "WHERE 表达式嵌套过深 (>{})，交 DataFusion 处理",
            MAX_EXPR_DEPTH
        ));
    }
    let mut filters = HashMap::new();
    translate_expr_to_filters(expr, &mut filters)?;
    Ok(filters)
}

/// 计算表达式递归深度
fn expr_depth(expr: &Expr) -> usize {
    match expr {
        Expr::BinaryOp { left, right, .. } => {
            1 + std::cmp::max(expr_depth(left), expr_depth(right))
        }
        Expr::UnaryOp { expr, .. } => 1 + expr_depth(expr),
        Expr::Nested(e) => 1 + expr_depth(e),
        _ => 1,
    }
}

/// 递归转译表达式为 filters
pub fn translate_expr_to_filters(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    match expr {
        // 逻辑运算 AND：必须先于通用 BinaryOp 层匹配，否则会被下面的比较臂吞掉。
        Expr::BinaryOp {
            op: BinaryOperator::And,
            left,
            right,
        } => {
            translate_expr_to_filters(left, filters)?;
            translate_expr_to_filters(right, filters)?;
        }

        // v5.0: PostGIS 空间表达式（ST_* 函数 && <@ 操作符）优先识别
        _ => {
            // 先尝试空间转译，成功则跳过后续分支
            let handled = super::spatial_functions::try_translate_spatial_expr(expr, filters)?;
            if handled {
                return Ok(());
            }
            // 非空间表达式，走原有逻辑
            translate_plain_expr(expr, filters)?;
        }
    }
    Ok(())
}

/// 处理普通（非空间）二元比较表达式。
fn translate_plain_expr(
    expr: &Expr,
    filters: &mut HashMap<String, serde_json::Value>,
) -> Result<(), String> {
    match expr {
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
                let entry = filters.entry(field).or_insert_with(|| json!({}));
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
pub fn extract_binary_op_filter(
    op: &BinaryOperator,
    right: &Expr,
) -> Result<(String, serde_json::Value), String> {
    let op_str = match op {
        BinaryOperator::Eq => "$eq",
        BinaryOperator::NotEq => "$ne",
        BinaryOperator::Lt => "$lt",
        BinaryOperator::Gt => "$gt",
        BinaryOperator::LtEq => "$lte",
        BinaryOperator::GtEq => "$gte",
        _ => return Err(format!("operator not yet supported: {:?}", op)),
    };

    let value = extract_expr_value(right)?
        .ok_or_else(|| "WHERE 条件含 NULL 或非常量值，交 DataFusion 处理".to_string())?;
    Ok((op_str.to_string(), value))
}

/// 提取表达式值
pub fn extract_expr_value(expr: &Expr) -> Result<Option<serde_json::Value>, String> {
    match expr {
        Expr::Value(val) => {
            let json_val = match &val.value {
                sqlparser::ast::Value::Number(n, _) => {
                    // 尝试解析为整数或浮点数
                    if n.contains('.') {
                        json!(n.parse::<f64>().unwrap_or(0.0))
                    } else {
                        json!(n.parse::<i64>().unwrap_or(0))
                    }
                }
                sqlparser::ast::Value::SingleQuotedString(s) => json!(s),
                sqlparser::ast::Value::DoubleQuotedString(s) => json!(s),
                _ => return Ok(None),
            };
            Ok(Some(json_val))
        }
        _ => Ok(None),
    }
}

/// 提取列名
pub fn extract_column_name(expr: &Expr) -> String {
    match expr {
        Expr::Identifier(ident) => ident.value.clone(),
        Expr::CompoundIdentifier(idents) => idents
            .iter()
            .map(|id| id.value.as_str())
            .collect::<Vec<&str>>()
            .join("."),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::GenericDialect;
    use sqlparser::parser::Parser;

    #[test]
    fn test_extract_simple_filter() {
        let sql = "SELECT * FROM users WHERE age > 18";
        let dialect = GenericDialect {};
        let mut statement = Parser::parse_sql(&dialect, sql).unwrap().into_iter();
        let query = match statement.next().unwrap() {
            sqlparser::ast::Statement::Query(q) => q,
            _ => panic!("Expected query"),
        };

        let filters = extract_filters_from_query(&query).unwrap();
        assert!(filters.contains_key("age"));
    }

    #[test]
    fn test_extract_and_filter() {
        let sql = "SELECT * FROM users WHERE age > 18 AND status = 'active'";
        let dialect = GenericDialect {};
        let mut statement = Parser::parse_sql(&dialect, sql).unwrap().into_iter();
        let query = match statement.next().unwrap() {
            sqlparser::ast::Statement::Query(q) => q,
            _ => panic!("Expected query"),
        };

        let filters = extract_filters_from_query(&query).unwrap();
        assert!(filters.contains_key("age"));
        assert!(filters.contains_key("status"));
    }

    #[test]
    fn test_extract_expr_value() {
        // 通过解析 SQL 获取 Expr，避免手工构造带 span 的 Value
        let dialect = GenericDialect {};
        let sql = "SELECT 42";
        let stmts = Parser::parse_sql(&dialect, sql).unwrap();
        let query = match stmts.into_iter().next().unwrap() {
            sqlparser::ast::Statement::Query(q) => q,
            _ => panic!("Expected query"),
        };
        // 从 SELECT 42 提取投影里的 Expr::Value(42)
        let expr = match &*query.body {
            sqlparser::ast::SetExpr::Select(s) => s.projection.first().and_then(|p| match p {
                sqlparser::ast::SelectItem::UnnamedExpr(e) => Some(e.clone()),
                _ => None,
            }),
            _ => None,
        }
        .expect("should have a projection expr");
        let result = extract_expr_value(&expr).unwrap();
        assert!(result.is_some());
    }
}
