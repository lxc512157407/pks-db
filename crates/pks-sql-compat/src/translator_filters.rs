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
///
/// 🔴 BATCH-13 第十批：MySQL 二进制族字面量（hex `0x41`/`X'42'`、位串 `b'1'`、
/// 带类型字符串 `DATE'..'`）在 **WHERE 里必须继续交 DataFusion**，尽管
/// extract_expr_value 现在能取出值。理由：DSQP 的过滤器是 JSON `$eq`，无法表达
/// 二进制串相等语义（`0xA1A1` 的两字节 vs 解码/兜底文本两种形态在不同路径
/// 不一致），而 DataFusion 原生按 HexStringLiteral 二进制语义比较。实测：放行
/// 后 `update t1 set name=.. where ujis=0xA1A1` 从 DataFusion（0 行静默成功）
/// 改走 DSQP（"No records matched" 报错），ctype_ujis_ucs2.slt 一类文件
/// 净增约 950 条 err（ok -700）——纯粹的路径回归，不是能力提升。
/// INSERT 路径不受此门约束（那边要的就是"别静默写 NULL"）。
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

    if is_binary_family_literal(right) {
        return Err("WHERE 条件含 MySQL 二进制族字面量，交 DataFusion 处理".to_string());
    }

    let value = extract_expr_value(right)?
        .ok_or_else(|| "WHERE 条件含 NULL 或非常量值，交 DataFusion 处理".to_string())?;
    Ok((op_str.to_string(), value))
}

/// WHERE 右侧是否为 MySQL 二进制族字面量（BATCH-13 第十批）：hex / 位串 /
/// 带类型字符串。这些的相等语义只有 DataFusion 原生 parser 能给对，
/// DSQP 的 JSON 过滤器表达不了——见 extract_binary_op_filter 注释。
fn is_binary_family_literal(expr: &Expr) -> bool {
    match expr {
        Expr::Value(v) => matches!(
            v.value,
            sqlparser::ast::Value::HexStringLiteral(_)
                | sqlparser::ast::Value::SingleQuotedByteStringLiteral(_)
                | sqlparser::ast::Value::DoubleQuotedByteStringLiteral(_)
        ),
        Expr::TypedString(_) => true,
        _ => false,
    }
}

/// MySQL 十六进制字面量 `0x41` / `X'42'` 的hex 解码（BATCH-13 第十批）。
///
/// 正常路径：偶数位 hex → 字节串 → UTF-8 字符串（`0x41` → `"A"`）。
/// 兜底路径：奇数位 / 非 hex 字符 / 非 UTF-8 字节序列 → 原样返回hex 文本
/// （不猜二进制表示、不静默变 NULL——调用方拿到的永远是一个可存的值）。
fn decode_hex_literal(hex: &str) -> String {
    let cleaned: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.len() % 2 != 0 || cleaned.is_empty() {
        return cleaned;
    }
    let mut bytes = Vec::with_capacity(cleaned.len() / 2);
    let mut chars = cleaned.chars();
    while let (Some(h), Some(l)) = (chars.next(), chars.next()) {
        let byte = match (h.to_digit(16), l.to_digit(16)) {
            (Some(hi), Some(lo)) => (hi * 16 + lo) as u8,
            _ => return cleaned, // 非 hex 字符：兜底原文本
        };
        bytes.push(byte);
    }
    String::from_utf8(bytes).unwrap_or(cleaned)
}

/// 提取表达式值
///
/// 🔴 BATCH-13 第十批（2026-09-21）：补齐四类 MySQL 字面量变体。原实现只认
/// Number/SingleQuotedString/DoubleQuotedString/Boolean，其余落 `_ => Ok(None)`，
/// 而调用方 `extract_values_from_query`（translator.rs:691）把 None 映射成
/// `json!(null)`——**整列被静默写成 NULL**。探针实证（corpus/pks-native/probe）：
/// `insert into t2(a,b) values(0x41, X'42')` 两列均 NULL；
/// `values(DATE'2020-01-01', TIME'01:02:03')` 两列均 NULL。PK 列撞上就是
/// "Primary key 'x' cannot be NULL"（mysql-mtr-10pct 190 条的根因），普通列则
/// 静默丢值（比报错更恶劣）。MySQL 语义：这些字面量都非 NULL。
///
/// 口径对齐 `rewrite_mysql_dialect_expressions` 的 b'1' → '1' 文本改写
/// （BIT 列已映射 String 存储，translator 11-🟠-2）：位串取原字符串；
/// 十六进制取 hex 解码后的字节串（UTF-8 编码失败时回落原始十六进制文本，
/// 不猜二进制表示——DF 路径对同一字面量按二进制串处理，DSQP 路径存字符串
/// 是既有的双源口径，本处只修"静默 NULL"不扩语义）。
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
                // 注意：`Value::Null` **不**显式落 Some(Null)——原 `_ => Ok(None)`
                // 是既有契约（test_extract_expr_value_kinds 钉住）：extract_binary_op_filter
                // 对 None 走 Err 交 DataFusion（WHERE a = NULL 的三值逻辑），
                // default_expr_to_json 对 None 按"非字面量默认值"处理。显式化会
                // 把这两条路径改成 DSQP 侧 null 过滤/显式 null 默认值，是语义回归。
                // INSERT 路径由 extract_values_from_query 的 unwrap_or(json!(null))
                // 统一补 null，行为不变。
                //
                // 十六进制字面量 `0x41` / `X'42'`（sqlparser 统一成 HexStringLiteral）：
                // MySQL 语义 = 二进制字节串，非 NULL。hex 解码为字节串；解码失败
                // （奇数位/非 hex 字符）保留原始文本，绝不静默变 NULL。
                sqlparser::ast::Value::HexStringLiteral(hex) => {
                    json!(decode_hex_literal(hex))
                }
                // 位串字面量 `b'111'`（MySQL BIT 列）：口径同
                // rewrite_mysql_dialect_expressions 的 b'1' → '1' 文本改写
                // （BIT 列已映射 String 存储，translator 11-🟠-2）。
                sqlparser::ast::Value::SingleQuotedByteStringLiteral(s) => json!(s),
                sqlparser::ast::Value::DoubleQuotedByteStringLiteral(s) => json!(s),
                _ => return Ok(None),
            };
            Ok(Some(json_val))
        }
        // 带类型字符串字面量 `DATE'2020-01-01'` / `TIME'01:02:03'` /
        // `TIMESTAMP'...'`（sqlparser Expr::TypedString）：MySQL 语义 = 该类型的
        // 常量，非 NULL。取内层字符串值（类型转换交给列自身的 FieldType）。
        // mysql-mtr-10pct range_types.slt:49/124/199/280 四条 PK 列撞此形态，
        // 原实现静默 NULL → "Primary key 'pk' cannot be NULL"。
        Expr::TypedString(ts) => match ts.value.value {
            sqlparser::ast::Value::SingleQuotedString(ref s) => Ok(Some(json!(s))),
            sqlparser::ast::Value::Number(ref n, _) => Ok(Some(json!(n))),
            _ => Ok(None),
        },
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

    // ══ BATCH-13 第十批：MySQL 字面量变体补全（防"静默 NULL"回归）══
    // 根因：原 extract_expr_value 只认 Number/String/Boolean，其余落 Ok(None)，
    // 调用方 extract_values_from_query 把 None 映射成 json!(null) → INSERT 整列
    // 静默写 NULL。以下用例逐个钉住新增分支的真实取值。

    /// 从 `SELECT <expr>` 取第一个投影表达式（走真实 parser，非手工构造 AST）
    fn first_projection_expr(sql: &str) -> sqlparser::ast::Expr {
        let dialect = GenericDialect {};
        let stmts = Parser::parse_sql(&dialect, sql).unwrap();
        let query = match stmts.into_iter().next().unwrap() {
            sqlparser::ast::Statement::Query(q) => q,
            other => panic!("expected query, got {other:?}"),
        };
        match &*query.body {
            sqlparser::ast::SetExpr::Select(s) => match s.projection.first().unwrap() {
                sqlparser::ast::SelectItem::UnnamedExpr(e) => e.clone(),
                other => panic!("expected unnamed expr, got {other:?}"),
            },
            other => panic!("expected select, got {other:?}"),
        }
    }

    #[test]
    fn hex_literal_decodes_to_string() {
        // 0x41 → "A"（MySQL：十六进制字面量是二进制字节串，非 NULL）
        let e = first_projection_expr("SELECT 0x41");
        assert_eq!(
            extract_expr_value(&e).unwrap(),
            Some(serde_json::json!("A")),
            "0x41 应解码为 A，不得为 null"
        );
        // 0x00 → NUL 字节串（ctype_ujis_ucs2.slt:46 的 PK 列实锤形态）
        let e = first_projection_expr("SELECT 0x00");
        assert_eq!(
            extract_expr_value(&e).unwrap(),
            Some(serde_json::json!("\u{0}"))
        );
        // 多字节 UTF-8："中" = U+4E2D → UTF-8 字节 E4 B8 AD → hex "E4B8AD"
        let e = first_projection_expr("SELECT 0xE4B8AD");
        assert_eq!(extract_expr_value(&e).unwrap(), Some(serde_json::json!("中")));
        // 纯 ASCII 双字节：0x4E2D → 字节 4E 2D → "N-"（逐字节，非码位）
        let e = first_projection_expr("SELECT 0x4E2D");
        assert_eq!(extract_expr_value(&e).unwrap(), Some(serde_json::json!("N-")));
    }

    #[test]
    fn hex_literal_invalid_falls_back_to_text_not_null() {
        // 奇数位 / 非 hex：兜底保留原文本，绝不静默变 NULL
        assert_eq!(decode_hex_literal("4"), "4");
        assert_eq!(decode_hex_literal("zz"), "zz");
        assert_eq!(decode_hex_literal(""), "");
    }

    #[test]
    fn typed_string_literals_keep_inner_value() {
        // range_types.slt:49/124/199/280 的 PK 列形态
        for (sql, want) in [
            ("SELECT DATE'2020-01-01'", "2020-01-01"),
            ("SELECT TIME'01:02:03'", "01:02:03"),
            ("SELECT TIMESTAMP'2022-01-01 00:00:00'", "2022-01-01 00:00:00"),
        ] {
            let e = first_projection_expr(sql);
            assert_eq!(
                extract_expr_value(&e).unwrap(),
                Some(serde_json::json!(want)),
                "{sql} 应取内层字符串值，不得为 null"
            );
        }
    }

    #[test]
    fn bit_string_literal_keeps_digits() {
        // archive_bitfield.slt:7 的 b'111...' 形态（BIT 列已映射 String 存储）
        let e = first_projection_expr("SELECT b'101'");
        assert_eq!(
            extract_expr_value(&e).unwrap(),
            Some(serde_json::json!("101"))
        );
    }

    #[test]
    fn null_literal_stays_none_by_contract() {
        // 既有契约（test_extract_expr_value_kinds 同口径）：NULL 落 Ok(None)，
        // 由 extract_binary_op_filter 转 Err 交 DataFusion 处理三值逻辑。
        // 本次字面量补全**不**改这条路径。
        let e = first_projection_expr("SELECT NULL");
        assert_eq!(extract_expr_value(&e).unwrap(), None);
    }

    #[test]
    fn unsupported_expr_still_returns_none() {
        // 函数调用等非常量表达式仍走 Ok(None)（交 DataFusion），不被本次补全误吞
        let e = first_projection_expr("SELECT UUID()");
        assert_eq!(extract_expr_value(&e).unwrap(), None);
    }

    #[test]
    fn where_binary_family_literals_defer_to_datafusion() {
        // INSERT 路径要"别静默写 NULL"，但 WHERE 路径必须继续交 DataFusion：
        // DSQP 的 JSON $eq 过滤器表达不了二进制串相等语义，放行会把 UPDATE
        // 从"0 行静默成功"改成"No records matched"报错（ctype_ujis_ucs2.slt
        // 一类文件净增约 950 条 err 的实锤回归）。
        for sql in [
            "SELECT * FROM t WHERE a = 0xA1A1",
            "SELECT * FROM t WHERE a = X'42'",
            "SELECT * FROM t WHERE a = b'101'",
            "SELECT * FROM t WHERE a = DATE'2020-01-01'",
            "SELECT * FROM t WHERE a = TIME'01:02:03'",
        ] {
            let q = parse_query(sql);
            let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
                panic!("expected select");
            };
            let Some(sqlparser::ast::Expr::BinaryOp { op, right, .. }) = &s.selection else {
                panic!("expected binary op");
            };
            assert!(
                extract_binary_op_filter(op, right).is_err(),
                "{sql} 应被拒交 DataFusion，不得进 DSQP 过滤器"
            );
        }
        // 普通字符串/数字等值仍正常提取（不被本门误伤）
        let q = parse_query("SELECT * FROM t WHERE a = 'x'");
        let sqlparser::ast::SetExpr::Select(s) = &*q.body else {
            panic!("expected select")
        };
        let Some(sqlparser::ast::Expr::BinaryOp { op, right, .. }) = &s.selection else {
            panic!("expected binary op")
        };
        assert_eq!(
            extract_binary_op_filter(op, right).unwrap(),
            ("$eq".to_string(), serde_json::json!("x"))
        );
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
