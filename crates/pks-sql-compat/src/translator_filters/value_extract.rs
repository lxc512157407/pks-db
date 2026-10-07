use super::*;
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

/// 确定性时间函数默认值识别（plan60 G-07，2026-10-02）。
///
/// `DEFAULT NOW()` / `DEFAULT CURRENT_TIMESTAMP`（含 `CURRENT_TIMESTAMP(6)`
/// 带精度形态）等命中后返回**规范形**（`"CURRENT_TIMESTAMP"` 等，供
/// `ExtendedValue::eval_default_expr` 求值）；其余表达式（子查询/算术/未知
/// 函数）返回 None——调用方维持既有行为（CREATE 静默缺省 / ALTER 诚实报错）。
///
/// sqlparser 0.62 形态覆盖：`Expr::Function`（带括号调用）、`Expr::Identifier`
/// / `Expr::CompoundIdentifier`（PG 无括号 `DEFAULT CURRENT_TIMESTAMP`——
/// 部分 fallback 方言解析为标识符）。
pub fn deterministic_default_expr(expr: &Expr) -> Option<String> {
    let raw = match expr {
        Expr::Function(f) => f.name.to_string(),
        Expr::Identifier(id) => id.value.clone(),
        Expr::CompoundIdentifier(ids) => {
            // schema 限定名取末段（CURRENT_TIMESTAMP 不会带限定，防御性取尾）
            ids.last().map(|i| i.value.clone())?
        }
        _ => return None,
    };
    let upper = raw.to_ascii_uppercase();
    match upper.as_str() {
        "NOW" | "NOW()" | "CURRENT_TIMESTAMP" | "CURRENT_TIMESTAMP()" | "CURRENT_DATE"
        | "CURRENT_DATE()" | "CURRENT_TIME" | "CURRENT_TIME()" => {
            Some(upper.trim_end_matches("()").to_string())
        }
        _ => None,
    }
}
