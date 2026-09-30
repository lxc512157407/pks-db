//! PostGIS 风格 SQL 空间函数/操作符 → DSQP filter 转译
//!
//! 支持的 SQL 写法：
//!
//! ## 函数风格（推荐，明确清晰）
//! ```sql
//! -- bbox 相交
//! SELECT * FROM pois WHERE ST_Intersects(location, 116.3, 39.8, 116.5, 40.0);
//! -- bbox 包含（col 完全在 bbox 内）
//! SELECT * FROM pois WHERE ST_Within(location, 116.3, 39.8, 116.5, 40.0);
//! -- KNN 近邻（需索引支持）
//! SELECT * FROM pois WHERE ST_DWithin(location, 116.4, 39.9, 1000);
//! ```
//!
//! ## PostGIS 经典操作符风格
//! ```sql
//! -- && 操作符：bbox 相交
//! SELECT * FROM pois WHERE location && 'BOX(116.3 39.8,116.5 40.0)'::box2d;
//! -- <-> 操作符：KNN 距离（ORDER BY col <-> point 形式更常见）
//! SELECT * FROM pois ORDER BY location <-> 'POINT(116.4 39.9)' LIMIT 5;
//! ```
//!
//! ## BOX 字符串格式（PostGIS box2d 文本表示）
//! `BOX(xmin ymin, xmax ymax)` —— 逗号分隔两个角点，空格分隔 x/y。

use serde_json::{Value, json};
use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments,
};
use std::collections::HashMap;

use super::translator_filters::{extract_column_name, extract_expr_value};

/// 从 FunctionArg 提取 Expr（处理 Unnamed/Named 两种形式）
fn function_arg_expr(arg: &FunctionArg) -> Option<&Expr> {
    match arg {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
        FunctionArg::Named { arg, .. } | FunctionArg::ExprNamed { arg, .. } => match arg {
            FunctionArgExpr::Expr(e) => Some(e),
            _ => None,
        },
        _ => None,
    }
}

/// 尝试把表达式转译为空间过滤器。
///
/// 返回值：
/// - `Ok(true)`：是空间表达式且已成功插入 filters
/// - `Ok(false)`：不是空间表达式，调用方继续尝试其他分支
/// - `Err(msg)`：是空间表达式但参数格式错误
pub fn try_translate_spatial_expr(
    expr: &Expr,
    filters: &mut HashMap<String, Value>,
) -> Result<bool, String> {
    match expr {
        // 函数调用：ST_Intersects / ST_Within / ST_DWithin
        Expr::Function(func) => try_translate_st_function(func, filters),
        // 操作符：a && b（bbox 相交）、a <@ b（被包含）
        Expr::BinaryOp { left, op, right } => {
            try_translate_spatial_operator(left, op, right, filters)
        }
        // 括号包裹的子表达式
        Expr::Nested(inner) => try_translate_spatial_expr(inner, filters),
        _ => Ok(false),
    }
}

// ── ST_* 函数转译 ─────────────────────────────────────────────

/// 识别 ST_Intersects / ST_Within / ST_DWithin 函数调用。
fn try_translate_st_function(
    func: &Function,
    filters: &mut HashMap<String, Value>,
) -> Result<bool, String> {
    let name = func.name.to_string().to_lowercase();
    let st_name = name.strip_prefix("st_").unwrap_or("");

    match st_name {
        "intersects" | "within" => {
            let (col, bbox) = parse_col_bbox_args(&func.args, st_name)?;
            let op_key = if st_name == "intersects" {
                "$intersects"
            } else {
                "$within"
            };
            filters.insert(col, json!({ op_key: bbox }));
            Ok(true)
        }
        "dwithin" => {
            // ST_DWithin(col, x, y, radius) 转成范围查询
            // 简化处理：当作 intersects(bbox = point ± radius)
            let (col, x, y, radius) = parse_dwithin_args(&func.args)?;
            let bbox = [x - radius, y - radius, x + radius, y + radius];
            filters.insert(col, json!({ "$intersects": bbox }));
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// 从函数参数解析 (列名, [xmin, ymin, xmax, ymax])。
/// 支持 5 参数形式：ST_Xxx(col, xmin, ymin, xmax, ymax)
fn parse_col_bbox_args(
    args: &FunctionArguments,
    st_name: &str,
) -> Result<(String, [f64; 4]), String> {
    let arg_list = match args {
        FunctionArguments::List(list) => &list.args,
        _ => return Err(pks_common::i18n::msg("{0} argument format not supported (List form required)", &[&st_name.to_string()])),
    };
    if arg_list.len() != 5 {
        return Err(pks_common::i18n::msg(
            "{0} requires 5 arguments: (col, xmin, ymin, xmax, ymax), got {1}",
            &[&st_name.to_string(), &arg_list.len().to_string()],
        ));
    }
    // 第一个参数必须是列名
    let col = arg_list
        .first()
        .and_then(|a| function_arg_expr(a).map(extract_column_name))
        .ok_or_else(|| format!("ST_{} first argument must be a column name", st_name))?;
    if col.is_empty() {
        return Err(format!("ST_{} first argument column name is empty", st_name));
    }
    // 后 4 个参数必须是数字
    let mut coords = [0.0f64; 4];
    for (i, slot) in coords.iter_mut().enumerate() {
        let arg_expr = function_arg_expr(&arg_list[i + 1])
            .ok_or_else(|| format!("ST_{} argument {} must be a numeric expression", st_name, i + 2))?;
        let val = extract_expr_value(arg_expr)
            .map_err(|e| format!("ST_{} argument {} parsing failed: {}", st_name, i + 2, e))?
            .ok_or_else(|| format!("ST_{} argument {} must be a constant", st_name, i + 2))?;
        *slot = val
            .as_f64()
            .ok_or_else(|| format!("ST_{} argument {} must be a number", st_name, i + 2))?;
    }
    Ok((col, coords))
}

/// ST_DWithin(col, x, y, radius) 参数解析。
fn parse_dwithin_args(args: &FunctionArguments) -> Result<(String, f64, f64, f64), String> {
    let arg_list = match args {
        FunctionArguments::List(list) => &list.args,
        _ => return Err(pks_common::i18n::msg("ST_DWithin argument format not supported", &[])),
    };
    if arg_list.len() != 4 {
        return Err(pks_common::i18n::msg(
            "ST_DWithin requires 4 arguments: (col, x, y, radius), got {0}",
            &[&arg_list.len().to_string()],
        ));
    }
    let col = arg_list
        .first()
        .and_then(|a| function_arg_expr(a).map(extract_column_name))
        .ok_or("ST_DWithin 第一个参数必须是列名")?;
    let mut nums = [0.0f64; 3];
    for (i, slot) in nums.iter_mut().enumerate() {
        let arg_expr = function_arg_expr(&arg_list[i + 1])
            .ok_or_else(|| format!("ST_DWithin arg {} must be an expression", i + 2))?;
        let val = extract_expr_value(arg_expr)
            .map_err(|e| format!("ST_DWithin arg {} parse failed: {}", i + 2, e))?
            .ok_or_else(|| format!("ST_DWithin arg {} must be a constant", i + 2))?;
        *slot = val
            .as_f64()
            .ok_or_else(|| format!("ST_DWithin arg {} must be numeric", i + 2))?;
    }
    Ok((col, nums[0], nums[1], nums[2]))
}

// ── PostGIS 操作符转译 ────────────────────────────────────────

/// 识别 PostGIS 几何操作符（&& / <@ / @>）。
fn try_translate_spatial_operator(
    left: &Expr,
    op: &BinaryOperator,
    right: &Expr,
    filters: &mut HashMap<String, Value>,
) -> Result<bool, String> {
    let bbox_op = match op {
        // &&：bbox 相交
        BinaryOperator::PGOverlap => "$intersects",
        // <@：被包含（col 在 bbox 内）
        BinaryOperator::ArrowAt => "$within",
        // @>：包含（bbox 包含 col），PostGIS 中语义反向
        BinaryOperator::AtArrow => return Ok(false), // 少见，暂不支持
        _ => return Ok(false),
    };

    // 左侧必须是列名
    let col = extract_column_name(left);
    if col.is_empty() {
        return Ok(false);
    }

    // 右侧解析 bbox：支持 'BOX(...)' 字符串或裸数字数组
    let bbox = parse_bbox_from_expr(right)?;
    filters.insert(col, json!({ bbox_op: bbox }));
    Ok(true)
}

/// 从表达式解析 bbox 数组。
/// 支持：
///   - 'BOX(xmin ymin, xmax ymax)' 字符串字面量（PostGIS box2d 文本）
///   - 直接的 4 数字数组（罕见，sqlparser 较少出现）
fn parse_bbox_from_expr(expr: &Expr) -> Result<[f64; 4], String> {
    // 尝试作为字符串字面量
    if let Some(s) = extract_string_literal(expr) {
        return parse_box_string(&s);
    }
    // 尝试作为裸数字表达式
    let val = extract_expr_value(expr)?.ok_or("bbox argument must be a string literal or constant")?;
    // 单个数字？不支持
    if let Some(n) = val.as_f64() {
        return Err(pks_common::i18n::msg(
            "bbox cannot be a single number {0}, a 'BOX(xmin ymin,xmax ymax)' string is required",
            &[&n.to_string()],
        ));
    }
    Err("bbox argument format not supported".into())
}

/// 提取 SQL 字符串字面量（SingleQuotedString / DoubleQuotedString）。
fn extract_string_literal(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Value(v) => match &v.value {
            sqlparser::ast::Value::SingleQuotedString(s)
            | sqlparser::ast::Value::DoubleQuotedString(s) => Some(s.clone()),
            _ => None,
        },
        // 处理 'BOX(...)'::box2d 类型标注
        Expr::Cast { expr, .. } => extract_string_literal(expr),
        _ => None,
    }
}

/// 解析 PostGIS BOX 文本格式：`BOX(xmin ymin, xmax ymax)`
/// 也容忍 `BOX(xmin,ymin,xmax,ymax)` 逗号分隔。
fn parse_box_string(s: &str) -> Result<[f64; 4], String> {
    let trimmed = s.trim();
    // 提取 BOX(...) 内的内容
    let inner = if let Some(stripped) = trimmed
        .strip_prefix("BOX(")
        .and_then(|s| s.strip_suffix(')'))
    {
        stripped
    } else if let Some(stripped) = trimmed
        .strip_prefix("box(")
        .and_then(|s| s.strip_suffix(')'))
    {
        stripped
    } else {
        // 不是 BOX 格式，尝试当作 "xmin ymin xmax ymax" 裸数字
        trimmed
    };

    // 先按逗号分两个点
    let parts: Vec<&str> = inner.split(',').collect();
    let nums: Vec<f64> = if parts.len() == 2 {
        // 每部分按空格切
        let mut all = Vec::new();
        for p in &parts {
            for tok in p.split_whitespace() {
                let n: f64 = tok
                    .parse()
                    .map_err(|_| format!("BOX contains non-numeric value: {}", tok))?;
                all.push(n);
            }
        }
        all
    } else {
        // 4 个数字直接空格分隔
        let mut all = Vec::new();
        for tok in inner.split(|c: char| c.is_whitespace() || c == ',') {
            let t = tok.trim();
            if t.is_empty() {
                continue;
            }
            let n: f64 = t.parse().map_err(|_| format!("BOX contains non-numeric value: {}", t))?;
            all.push(n);
        }
        all
    };

    if nums.len() != 4 {
        return Err(pks_common::i18n::msg(
            "BOX requires 4 numbers (xmin ymin, xmax ymax), got {0}: {1}",
            &[&nums.len().to_string(), &format!("{:?}", nums)],
        ));
    }
    Ok([nums[0], nums[1], nums[2], nums[3]])
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlparser::dialect::PostgreSqlDialect;
    use sqlparser::parser::Parser;

    fn parse_where(sql: &str) -> Expr {
        let dialect = PostgreSqlDialect {};
        let stmts = Parser::parse_sql(&dialect, sql).unwrap();
        match stmts.into_iter().next().unwrap() {
            sqlparser::ast::Statement::Query(q) => match &*q.body {
                sqlparser::ast::SetExpr::Select(s) => s.selection.clone().unwrap(),
                _ => panic!("not a select"),
            },
            _ => panic!("not a query"),
        }
    }

    #[test]
    fn st_intersects_translates_to_intersects_filter() {
        let expr = parse_where("SELECT * FROM t WHERE ST_Intersects(loc, 1.0, 2.0, 3.0, 4.0)");
        let mut filters = HashMap::new();
        let handled = try_translate_spatial_expr(&expr, &mut filters).unwrap();
        assert!(handled);
        let f = filters.get("loc").unwrap();
        assert_eq!(f, &json!({"$intersects": [1.0, 2.0, 3.0, 4.0]}));
    }

    #[test]
    fn st_within_translates_to_within_filter() {
        let expr = parse_where("SELECT * FROM t WHERE ST_Within(loc, 0.0, 0.0, 10.0, 10.0)");
        let mut filters = HashMap::new();
        assert!(try_translate_spatial_expr(&expr, &mut filters).unwrap());
        assert_eq!(
            filters.get("loc").unwrap(),
            &json!({"$within": [0.0, 0.0, 10.0, 10.0]})
        );
    }

    #[test]
    fn st_dwithin_translates_to_intersects_bbox() {
        let expr = parse_where("SELECT * FROM t WHERE ST_DWithin(loc, 5.0, 5.0, 2.0)");
        let mut filters = HashMap::new();
        assert!(try_translate_spatial_expr(&expr, &mut filters).unwrap());
        // (5,5) 半径 2 → bbox (3,3,7,7)
        assert_eq!(
            filters.get("loc").unwrap(),
            &json!({"$intersects": [3.0, 3.0, 7.0, 7.0]})
        );
    }

    #[test]
    fn pg_overlap_operator_with_box_string() {
        let expr = parse_where("SELECT * FROM t WHERE loc && 'BOX(116.3 39.8,116.5 40.0)'::box2d");
        let mut filters = HashMap::new();
        assert!(try_translate_spatial_expr(&expr, &mut filters).unwrap());
        assert_eq!(
            filters.get("loc").unwrap(),
            &json!({"$intersects": [116.3, 39.8, 116.5, 40.0]})
        );
    }

    #[test]
    fn pg_arrow_at_operator() {
        // <@ 被包含
        let expr = parse_where("SELECT * FROM t WHERE loc <@ 'BOX(0 0,10 10)'");
        let mut filters = HashMap::new();
        assert!(try_translate_spatial_expr(&expr, &mut filters).unwrap());
        assert_eq!(
            filters.get("loc").unwrap(),
            &json!({"$within": [0.0, 0.0, 10.0, 10.0]})
        );
    }

    #[test]
    fn non_spatial_expr_returns_false() {
        let expr = parse_where("SELECT * FROM t WHERE age > 18");
        let mut filters = HashMap::new();
        let handled = try_translate_spatial_expr(&expr, &mut filters).unwrap();
        assert!(!handled);
        assert!(filters.is_empty());
    }

    #[test]
    fn st_intersects_wrong_arg_count_errors() {
        let expr = parse_where("SELECT * FROM t WHERE ST_Intersects(loc, 1.0, 2.0)");
        let mut filters = HashMap::new();
        let res = try_translate_spatial_expr(&expr, &mut filters);
        assert!(res.is_err());
    }

    #[test]
    fn box_string_comma_format() {
        let bbox = parse_box_string("BOX(1 2,3 4)").unwrap();
        assert_eq!(bbox, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn box_string_lowercase() {
        let bbox = parse_box_string("box(1.5 2.5,3.5 4.5)").unwrap();
        assert_eq!(bbox, [1.5, 2.5, 3.5, 4.5]);
    }

    #[test]
    fn box_string_comma_separated_all() {
        let bbox = parse_box_string("BOX(1,2,3,4)").unwrap();
        assert_eq!(bbox, [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn box_string_wrong_count_errors() {
        assert!(parse_box_string("BOX(1 2,3)").is_err());
    }

    #[test]
    fn nested_spatial_expr() {
        // 带括号的 ST_Intersects
        let expr = parse_where("SELECT * FROM t WHERE (ST_Intersects(loc, 1.0, 2.0, 3.0, 4.0))");
        let mut filters = HashMap::new();
        assert!(try_translate_spatial_expr(&expr, &mut filters).unwrap());
        assert!(filters.contains_key("loc"));
    }
}
