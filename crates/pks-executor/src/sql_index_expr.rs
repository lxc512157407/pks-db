//! SQL 索引表达式求值器（#3 索引增强：表达式键 / 部分索引谓词）。
//!
//! 索引元数据（`IndexMeta`）中表达式键与部分索引 `WHERE` 谓词以**规范化 SQL 文本**
//! 持久化（见 `pks_common::entity::entity_def`）。本模块在构建 / 写入 / 查询时把文本
//! 解析回 `sqlparser::ast::Expr` 并对行求值：
//! - [`eval_key`]：表达式索引键 → `Option<Value>`（求不出 / NULL 返回 `None`，该行不入索引）。
//! - [`eval_predicate`]：部分索引谓词 → `bool`（求不出视为不匹配，保守）。
//!
//! 列值经 `resolve: &dyn Fn(&str) -> Option<Value>` 回调取得，解耦于具体 `Row` 类型，
//! 使同一求值器既能用于存储行，也能用于写路径的 `HashMap` 新值。
//!
//! 支持形态聚焦常见场景：列引用、字面量、算术（`+ - * / ||`）、常用函数
//! （`lower/upper/trim/length/abs/coalesce/substr`）、比较 / 逻辑 / `IS NULL` / `IN` /
//! `BETWEEN`。未覆盖形态安全降级（键返回 `None`、谓词返回 `false`）。

use serde_json::Value;
use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, FunctionArguments, ObjectNamePart,
    SelectItem, SetExpr, Statement,
};
use sqlparser::dialect::GenericDialect;

/// 列值解析回调：给定列名返回其 JSON 值（不存在返回 `None`）。
pub type ColumnResolver<'a> = dyn Fn(&str) -> Option<Value> + 'a;

/// 解析规范化 SQL 表达式为 AST（解析失败返回 `None`）。
///
/// sqlparser 0.62 无独立 parse_expr 静态方法，故包成 `SELECT <expr>` 再取首列投影。
fn parse_expr(sql: &str) -> Option<Expr> {
    let dialect = GenericDialect {};
    let wrapped = format!("SELECT {sql}");
    let stmts = sqlparser::parser::Parser::parse_sql(&dialect, &wrapped).ok()?;
    let stmt = stmts.into_iter().next()?;
    if let Statement::Query(q) = stmt {
        if let SetExpr::Select(sel) = q.body.as_ref() {
            if let Some(SelectItem::UnnamedExpr(e)) = sel.projection.first() {
                return Some(e.clone());
            }
        }
    }
    None
}

/// 表达式索引键求值 → `Option<Value>`。
///
/// 返回 `None` 表示该行对此键不可求值（含 NULL），按 SQL 语义不入索引（UNIQUE 也不计重复）。
pub fn eval_key(expr_str: &str, resolve: &ColumnResolver<'_>) -> Option<Value> {
    let expr = parse_expr(expr_str)?;
    eval_expr_value(&expr, resolve)
}

/// 部分索引谓词求值 → `bool`（不可求值 / 不匹配返回 `false`）。
pub fn eval_predicate(expr_str: &str, resolve: &ColumnResolver<'_>) -> bool {
    match parse_expr(expr_str) {
        Some(e) => eval_expr_bool(&e, resolve).unwrap_or(false),
        None => false,
    }
}

/// 求值为标量 JSON（键用）。
fn eval_expr_value(expr: &Expr, resolve: &ColumnResolver<'_>) -> Option<Value> {
    match expr {
        Expr::Identifier(id) => resolve(&id.value),
        Expr::CompoundIdentifier(ids) => {
            let last = ids.last()?;
            match last {
                sqlparser::ast::Ident { value, .. } => resolve(value),
                // 单变体枚举（sqlparser Ident），`_` 仅作防御占位——
                // unreachable-patterns deny 下的最小修（plan71 P1-① 触发暴露）
                #[allow(unreachable_patterns)]
                _ => None,
            }
        }
        Expr::Value(v) => scalar_to_json(v),
        Expr::Nested(inner) => eval_expr_value(inner, resolve),
        Expr::UnaryOp { op, expr: inner } => {
            let v = eval_expr_value(inner, resolve)?;
            match op {
                sqlparser::ast::UnaryOperator::Minus => match v.as_f64() {
                    Some(n) => Some(json_num(-n)),
                    None => None,
                },
                sqlparser::ast::UnaryOperator::Plus => Some(v),
                _ => None,
            }
        }
        Expr::BinaryOp { left, op, right } => {
            let l = eval_expr_value(left, resolve)?;
            let r = eval_expr_value(right, resolve)?;
            eval_arith(&l, op, &r)
        }
        Expr::Function(func) => eval_function(func, resolve),
        _ => None,
    }
}

/// 求值为布尔（谓词用）。
fn eval_expr_bool(expr: &Expr, resolve: &ColumnResolver<'_>) -> Option<bool> {
    match expr {
        Expr::Identifier(id) => resolve(&id.value).map(|v| !v.is_null()),
        Expr::IsNull(inner) => {
            Some(eval_expr_value(inner, resolve).map(|x| x.is_null()).unwrap_or(true))
        }
        Expr::IsNotNull(inner) => {
            Some(eval_expr_value(inner, resolve).map(|x| !x.is_null()).unwrap_or(false))
        }
        Expr::UnaryOp {
            op: sqlparser::ast::UnaryOperator::Not,
            expr: inner,
        } => Some(!eval_expr_bool(inner, resolve).unwrap_or(false)),
        Expr::Nested(inner) => eval_expr_bool(inner, resolve),
        Expr::BinaryOp { left, op, right } => match op {
            BinaryOperator::And => Some(
                eval_expr_bool(left, resolve).unwrap_or(false)
                    && eval_expr_bool(right, resolve).unwrap_or(false),
            ),
            BinaryOperator::Or => Some(
                eval_expr_bool(left, resolve).unwrap_or(false)
                    || eval_expr_bool(right, resolve).unwrap_or(false),
            ),
            BinaryOperator::Eq
            | BinaryOperator::NotEq
            | BinaryOperator::Lt
            | BinaryOperator::LtEq
            | BinaryOperator::Gt
            | BinaryOperator::GtEq => {
                let l = eval_expr_value(left, resolve);
                let r = eval_expr_value(right, resolve);
                match (l, r) {
                    (Some(a), Some(b)) => cmp_values(&a, op, &b),
                    _ => None,
                }
            }
            _ => None,
        },
        Expr::InList {
            expr,
            list,
            negated,
        } => match eval_expr_value(expr, resolve) {
            Some(val) => {
                let hit = list
                    .iter()
                    .any(|e| match eval_expr_value(e, resolve) {
                        Some(ev) => values_equal(&val, &ev),
                        None => false,
                    });
                Some(if *negated { !hit } else { hit })
            }
            None => Some(false),
        },
        Expr::Between {
            expr,
            low,
            high,
            negated,
        } => {
            let v = eval_expr_value(expr, resolve)?;
            let lo = eval_expr_value(low, resolve)?;
            let hi = eval_expr_value(high, resolve)?;
            let ge = cmp_values(&v, &BinaryOperator::GtEq, &lo)?;
            let le = cmp_values(&v, &BinaryOperator::LtEq, &hi)?;
            Some(if *negated { !(ge && le) } else { ge && le })
        }
        _ => None,
    }
}

/// 算术求值（数值优先，字符串 `||` 拼接）。
fn eval_arith(l: &Value, op: &BinaryOperator, r: &Value) -> Option<Value> {
    match op {
        BinaryOperator::Plus => {
            if let (Some(a), Some(b)) = (l.as_f64(), r.as_f64()) {
                return Some(json_num(a + b));
            }
            if let (Some(a), Some(b)) = (l.as_str(), r.as_str()) {
                return Some(serde_json::json!(format!("{a}{b}")));
            }
            None
        }
        BinaryOperator::Minus | BinaryOperator::Multiply | BinaryOperator::Divide => {
            let (a, b) = (l.as_f64()?, r.as_f64()?);
            let v = match op {
                BinaryOperator::Minus => a - b,
                BinaryOperator::Multiply => a * b,
                BinaryOperator::Divide => {
                    if b == 0.0 {
                        return Some(Value::Null);
                    }
                    a / b
                }
                _ => unreachable!(),
            };
            Some(json_num(v))
        }
        _ => None,
    }
}

/// 比较求值（数值优先，其次字符串，其次布尔）。
fn cmp_values(a: &Value, op: &BinaryOperator, b: &Value) -> Option<bool> {
    let ord = if let (Some(x), Some(y)) = (a.as_f64(), b.as_f64()) {
        x.partial_cmp(&y)
    } else if let (Some(x), Some(y)) = (a.as_str(), b.as_str()) {
        Some(x.cmp(y))
    } else if let (Some(x), Some(y)) = (a.as_bool(), b.as_bool()) {
        Some(x.cmp(&y))
    } else {
        None
    };
    let ord = ord?;
    Some(match op {
        BinaryOperator::Eq => ord == std::cmp::Ordering::Equal,
        BinaryOperator::NotEq => ord != std::cmp::Ordering::Equal,
        BinaryOperator::Lt => ord == std::cmp::Ordering::Less,
        BinaryOperator::LtEq => ord != std::cmp::Ordering::Greater,
        BinaryOperator::Gt => ord == std::cmp::Ordering::Greater,
        BinaryOperator::GtEq => ord != std::cmp::Ordering::Less,
        _ => return None,
    })
}

fn values_equal(a: &Value, b: &Value) -> bool {
    cmp_values(a, &BinaryOperator::Eq, b).unwrap_or(false)
}

fn json_num(n: f64) -> Value {
    if n.fract() == 0.0 && n.is_finite() {
        serde_json::json!(n as i64)
    } else {
        serde_json::json!(n)
    }
}

/// 常用函数求值（表达式索引键）。
fn eval_function(
    func: &sqlparser::ast::Function,
    resolve: &ColumnResolver<'_>,
) -> Option<Value> {
    let name = match func.name.0.last() {
        Some(ObjectNamePart::Identifier(id)) => id.value.to_lowercase(),
        _ => return None,
    };
    let mut args: Vec<Value> = Vec::new();
    if let FunctionArguments::List(list) = &func.args {
        for fa in &list.args {
            if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = fa {
                if let Some(v) = eval_expr_value(e, resolve) {
                    args.push(v);
                }
            }
        }
    }
    match name.as_str() {
        "lower" | "lcase" => args
            .first()
            .and_then(|v| v.as_str())
            .map(|s| serde_json::json!(s.to_lowercase())),
        "upper" | "ucase" => args
            .first()
            .and_then(|v| v.as_str())
            .map(|s| serde_json::json!(s.to_uppercase())),
        "trim" => args
            .first()
            .and_then(|v| v.as_str())
            .map(|s| serde_json::json!(s.trim())),
        "length" => args
            .first()
            .and_then(|v| v.as_str())
            .map(|s| serde_json::json!(s.len() as i64)),
        "abs" => args.first().and_then(|v| v.as_f64()).map(|n| json_num(n.abs())),
        "coalesce" => args.into_iter().find(|v| !v.is_null()),
        "substr" | "substring" => {
            let (s, start, len) = (
                args.get(0).and_then(|v| v.as_str()),
                args.get(1).and_then(|v| v.as_i64()),
                args.get(2).and_then(|v| v.as_i64()),
            );
            match (s, start) {
                (Some(s), Some(st)) => {
                    let st = (st - 1).max(0) as usize;
                    let end = if let Some(l) = len {
                        st + l.max(0) as usize
                    } else {
                        s.len()
                    };
                    Some(serde_json::json!(
                        s.get(st..end.min(s.len())).unwrap_or("").to_string()
                    ))
                }
                _ => None,
            }
        }
        _ => None,
    }
}

/// sqlparser 字面量 → JSON（键/谓词字面量用）。
fn scalar_to_json(v: &sqlparser::ast::Value) -> Option<Value> {
    use sqlparser::ast::Value as V;
    match v {
        V::Number(n, _) => n
            .parse::<i64>()
            .ok()
            .map(|i| serde_json::json!(i))
            .or_else(|| n.parse::<f64>().ok().map(json_num)),
        V::SingleQuotedString(s) | V::DoubleQuotedString(s) => Some(serde_json::json!(s.clone())),
        V::Boolean(b) => Some(serde_json::json!(*b)),
        V::Null => Some(Value::Null),
        _ => None,
    }
}
