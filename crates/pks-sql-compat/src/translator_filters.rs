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
            // 非列表达式（常量/一元包裹）返回空串 → 空字段过滤器会被 DSQP 忽略 → 返回全表。
            // 交 DataFusion 处理（正确处理 WHERE 子句）。
            if field.is_empty() {
                return Err("WHERE 条件左值非列引用，交 DataFusion 处理".into());
            }
            let (op_str, value) = extract_binary_op_filter(op, right)?;

            // 注意：DSQP filter 解析器（protocol::parse_filter / PaxBackend）**不识别 `$eq`**——
            // 等值必须用**裸值** `{field: val}`；范围算子（$gt/$gte/$lt/$lte/$ne）用对象形式。
            // value 在 extract_binary_op_filter 中保证为 Some（NULL/非常量 → Err → DataFusion）。
            //
            // 同字段多条件合并规则（SLT between/1 实锤的正确性 bug 修复）：
            // - 范围∩范围：对象内按键合并（`{col: {"$gte": 0, "$lte": 7}}`）——DSQP 原生支持；
            // - 涉及 `$eq`（裸值）与任何其他条件的组合：**交 DataFusion**（裸值与对象无法
            //   在 DSQP filter 语法里并存；此前 `$eq` insert 会静默覆盖已有范围条件、
            //   或被后续范围条件覆盖，`col3 = 9 AND col3 <= 7` 只剩单边 → 错误返回行）。
            let existing = filters.get(&field);
            match (op_str == "$eq", existing) {
                // 字段无条件：$eq 用裸值，其余开对象
                (true, None) => {
                    filters.insert(field, value);
                }
                (false, None) => {
                    filters.insert(field, json!({ op_str.clone(): value }));
                }
                // 已有裸值（$eq）再叠加任何条件，或已有对象再叠加 $eq → 交 DataFusion
                (true, Some(_)) => {
                    return Err(format!(
                        "字段 {field} 重复出现 $eq 或 $eq 叠加范围条件，DSQP filter 语法无法合并，交 DataFusion 处理"
                    ));
                }
                (false, Some(serde_json::Value::Object(obj))) if obj.contains_key(&op_str) => {
                    return Err(format!(
                        "字段 {field} 重复出现算子 {op_str}，语义依赖求值顺序，交 DataFusion 处理"
                    ));
                }
                (false, Some(serde_json::Value::Object(_))) => {
                    let entry = filters.get_mut(&field).expect("刚查过");
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert(op_str, value);
                    }
                }
                // 已有裸值（$eq）+ 范围条件 → 交 DataFusion（裸值与对象无法并存）
                (false, Some(_)) => {
                    return Err(format!(
                        "字段 {field} 同时出现 $eq 裸值与范围条件，DSQP filter 语法无法合并，交 DataFusion 处理"
                    ));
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
    use sqlparser::ast::UnaryOperator;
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
                // 布尔字面量（pgwire v1.1 DML 面：INSERT ... VALUES (..., true) 的
                // BOOLEAN 列——此前落入 _ => Ok(None) 值被丢、列存 null）
                sqlparser::ast::Value::Boolean(b) => json!(b),
                _ => return Ok(None),
            };
            Ok(Some(json_val))
        }
        // 一元负号数字字面量（plan41 §9.7 修复回归，2026-09-06 重落地）：
        // `-116.4` 被 sqlparser 解析为 UnaryOp{Minus} 而非裸 Value，落入 `_ => Ok(None)`
        // 被误判"非常量" → PostGIS 西经/南纬负坐标 bbox 转译被拒。
        // 首修 2026-09-03，plan34 S5-批B 迁移（11151ee1）时分支丢失，本处按原修法恢复：
        // 仅数字字面量 int/float 双路径取负；列引用等其他形态仍交 DataFusion。
        Expr::UnaryOp {
            op: UnaryOperator::Minus,
            expr: inner,
        } => match inner.as_ref() {
            Expr::Value(val) => match &val.value {
                sqlparser::ast::Value::Number(n, _) if n.contains('.') => {
                    let v = n.parse::<f64>().unwrap_or(0.0);
                    Ok(Some(json!(-v)))
                }
                sqlparser::ast::Value::Number(n, _) => {
                    let v = n.parse::<i64>().unwrap_or(0);
                    Ok(Some(json!(-v)))
                }
                _ => Ok(None),
            },
            _ => Ok(None),
        },
        _ => Ok(None),
    }
}

/// 提取列名
pub fn extract_column_name(expr: &Expr) -> String {
    // 裸标识符折叠小写（对齐 create_table/extract_object_name 的 normalize——
    // WHERE I=1 对建表列 i 才能命中；带引号保留）
    let norm = |id: &sqlparser::ast::Ident| {
        if id.quote_style.is_some() {
            id.value.clone()
        } else {
            id.value.to_ascii_lowercase()
        }
    };
    match expr {
        Expr::Identifier(ident) => norm(ident),
        Expr::CompoundIdentifier(idents) => idents
            .iter()
            .map(norm)
            .collect::<Vec<String>>()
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

    // ══ plan41 #19 第 12 轮 mutants 热区补测（expr_depth 9 + 六算子映射）══

    fn parse_query(sql: &str) -> sqlparser::ast::Query {
        let dialect = GenericDialect {};
        match Parser::parse_sql(&dialect, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
        {
            sqlparser::ast::Statement::Query(q) => *q,
            _ => panic!("expected query"),
        }
    }

    fn where_filters(sql_where: &str) -> Result<HashMap<String, serde_json::Value>, String> {
        let sql = format!("SELECT * FROM t WHERE {sql_where}");
        extract_filters_from_query(&parse_query(&sql))
    }

    #[test]
    fn test_filter_operator_mapping_all_six() {
        // $eq 裸值（DSQP 不识别 $eq，等值必须裸值）
        assert_eq!(where_filters("age = 18").unwrap().get("age"), Some(&json!(18)));
        // 其余五算子对象形式
        assert_eq!(
            where_filters("age != 18").unwrap().get("age"),
            Some(&json!({"$ne": 18}))
        );
        assert_eq!(
            where_filters("age < 5").unwrap().get("age"),
            Some(&json!({"$lt": 5}))
        );
        assert_eq!(
            where_filters("age > 5").unwrap().get("age"),
            Some(&json!({"$gt": 5}))
        );
        assert_eq!(
            where_filters("age <= 5").unwrap().get("age"),
            Some(&json!({"$lte": 5}))
        );
        assert_eq!(
            where_filters("age >= 5").unwrap().get("age"),
            Some(&json!({"$gte": 5}))
        );
        // 字符串 / 浮点值
        assert_eq!(where_filters("name = 'bob'").unwrap().get("name"), Some(&json!("bob")));
        assert_eq!(
            where_filters("score = 1.5").unwrap().get("score"),
            Some(&json!(1.5))
        );
    }

    #[test]
    fn test_filter_same_field_multi_op_merges() {
        let f = where_filters("age > 5 AND age < 20").unwrap();
        assert_eq!(f.get("age"), Some(&json!({"$gt": 5, "$lt": 20})));
    }

    // SLT between/1 实锤回归：矛盾区间 `col3 = 9 AND col3 <= 7` 此前被静默
    // 覆盖成单边条件错误返回行——现在 $eq 与范围条件组合必须 Err 交 DataFusion。
    #[test]
    fn test_filter_eq_plus_range_errs_to_datafusion() {
        assert!(where_filters("col3 = 9 AND col3 <= 7").is_err());
        assert!(where_filters("col3 <= 7 AND col3 = 9").is_err());
        assert!(where_filters("col3 = 9 AND col3 = 9").is_err());
    }

    #[test]
    fn test_filter_unsupported_exprs_err() {
        // IN / IS NULL / LIKE / NOT / 非比较算子 → Err 交 DataFusion
        assert!(where_filters("id IN (1,2)").is_err());
        assert!(where_filters("name IS NULL").is_err());
        assert!(where_filters("name LIKE 'a%'").is_err());
        assert!(where_filters("NOT (age > 5)").is_err());
        // 算术左侧：column 提取为空串 → 显式 Err 交 DataFusion（SLT 修复⑦同族：
        // 静默插入 "" 列曾致空列名全 NULL 行为，已废弃）
        let err = where_filters("age + 1 > 5").expect_err("非列引用左值应显式拒绝");
        assert!(err.contains("DataFusion") || err.contains("列引用"), "{err}");
        assert!(where_filters("name IS NOT NULL").is_err());
    }

    #[test]
    fn test_filter_expr_depth_boundaries() {
        // ── 解析路径：小规模括号（10 层）实证 Nested 臂提取语义（sqlparser
        //    解析器递归限制 ~50 层，深度边界走下面的程序构造路径）──
        let ok10 = format!("{}a = 1{}", "(".repeat(10), ")".repeat(10));
        let f = where_filters(&ok10).unwrap();
        assert_eq!(f.get("a"), Some(&json!(1)), "10 层括号应正常提取 a=1");

        // ── 程序构造路径：绕开 sqlparser 解析递归限制（~100 条 AND 链解析即
        //    RecursionLimitExceeded），手工构造 Expr 精确打深度边界 ──
        //    杀伤面：Nested/BinaryOp 臂的 +→- 与 max→min、检查的 > →>=
        let leaf = || Expr::Identifier(sqlparser::ast::Ident::new("a".to_string()));
        let nest = |n: usize| {
            let mut e = leaf();
            for _ in 0..n {
                e = Expr::Nested(Box::new(e));
            }
            e
        };
        // Nested 深度恰 100：过深度闸 → 落"不支持表达式"分支（按消息区分两道防线）
        let err = extract_filters_from_expr(&nest(99)).unwrap_err();
        assert!(err.contains("不支持"), "depth 100 应过闸: {err}");
        // Nested 深度 101：嵌套过深
        let err = extract_filters_from_expr(&nest(100)).unwrap_err();
        assert!(err.contains("嵌套过深"), "depth 101 应拒绝: {err}");

        // 左深 AND 链（BinaryOp max 臂）：底座 BinaryOp{leaf,leaf} 深 2，每包一层 +1
        // → chain(n) 深度恰为 n。100/101 双侧：100 恰过闸（杀 > → >= 变异），
        // 101 拒绝（max→min 变异下深度塌缩为 2 → 断言失败 → 变异被杀）
        let chain = |n: usize| {
            let mut e = Expr::BinaryOp {
                left: Box::new(leaf()),
                op: BinaryOperator::And,
                right: Box::new(leaf()),
            };
            for _ in 0..n.saturating_sub(2) {
                e = Expr::BinaryOp {
                    left: Box::new(e),
                    op: BinaryOperator::And,
                    right: Box::new(leaf()),
                };
            }
            e
        };
        // depth 100：恰过闸 → 叶子 Identifier 不支持（> 改 >= 时此处变"嵌套过深"→变异被杀）
        let err = extract_filters_from_expr(&chain(100)).unwrap_err();
        assert!(err.contains("不支持"), "depth 100 恰过闸: {err}");
        // depth 101：嵌套过深
        let err = extract_filters_from_expr(&chain(101)).unwrap_err();
        assert!(err.contains("嵌套过深"), "depth 101 应拒绝: {err}");
    }

    #[test]
    fn test_filter_nested_parens_distributed_and() {
        // 嵌套括号内分布式 AND（Nested 臂）
        let f = where_filters("((a = 1) AND (b = 2))").unwrap();
        assert_eq!(f.get("a"), Some(&json!(1)));
        assert_eq!(f.get("b"), Some(&json!(2)));
    }

    #[test]
    fn test_extract_filters_no_where_and_union() {
        let q = parse_query("SELECT * FROM t");
        assert!(extract_filters_from_query(&q).unwrap().is_empty());
        let q = parse_query("SELECT * FROM t UNION SELECT * FROM u");
        assert!(extract_filters_from_query(&q).unwrap().is_empty());
    }

    #[test]
    fn test_extract_expr_value_kinds() {
        let proj_expr = |sql: &str| -> Expr {
            let q = parse_query(sql);
            let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
                panic!("expected select");
            };
            match &s.projection[0] {
                sqlparser::ast::SelectItem::UnnamedExpr(e) => e.clone(),
                _ => panic!("expected unnamed expr"),
            }
        };
        // NULL → None
        assert_eq!(extract_expr_value(&proj_expr("SELECT NULL")).unwrap(), None);
        // 标识符 → None（非值表达式）
        assert_eq!(extract_expr_value(&proj_expr("SELECT a FROM t")).unwrap(), None);
        // 布尔字面量 → Some(true)（pgwire v1.1 DML 面补齐：INSERT ... VALUES
        // (..., true) 的 BOOLEAN 列值此前被丢）——2026-09-08 起覆盖该变体
        assert_eq!(
            extract_expr_value(&proj_expr("SELECT true")).unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            extract_expr_value(&proj_expr("SELECT false")).unwrap(),
            Some(json!(false))
        );
        // 负数字面量（一元负号修复回归，plan41 §9.7：PostGIS 负坐标误拒 bug）
        assert_eq!(
            extract_expr_value(&proj_expr("SELECT -5")).unwrap(),
            Some(json!(-5))
        );
        assert_eq!(
            extract_expr_value(&proj_expr("SELECT -5.5")).unwrap(),
            Some(json!(-5.5))
        );
        // 负号包非字面量（标识符）→ None（仅数字字面量取负，其余交 DataFusion）
        assert_eq!(extract_expr_value(&proj_expr("SELECT -x")).unwrap(), None);
    }

    #[test]
    fn test_extract_column_name_shapes() {
        let q = parse_query("SELECT t.age FROM t");
        let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
            panic!("expected select");
        };
        match &s.projection[0] {
            sqlparser::ast::SelectItem::UnnamedExpr(e) => {
                assert_eq!(extract_column_name(e), "t.age"); // CompoundIdentifier join "."
            }
            _ => panic!("expected unnamed"),
        }
        // 函数调用 → 空串（_ 兜底）
        let q = parse_query("SELECT COUNT(*) FROM t");
        let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
            panic!("expected select");
        };
        match &s.projection[0] {
            sqlparser::ast::SelectItem::UnnamedExpr(e) => {
                assert_eq!(extract_column_name(e), "");
            }
            _ => panic!("expected unnamed"),
        }
    }
}
