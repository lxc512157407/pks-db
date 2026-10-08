//! pgvector 操作符/类型改写：`::vector` cast 与距离操作符 → UDF 调用
//! （plan60 §9.3.7 → §9.3.8，2026-10-08）。
//!
//! DataFusion 54 的 `convert_data_type` 对 `SQLDataType::Custom` 统一落
//! "Unsupported SQL type" 兜底（planner.rs:893），无法承载 PG 向量类型面；
//! 距离操作符 `<=>`（sqlparser `BinaryOperator::Spaceship`）在 DF 语法面同样
//! 无对应语义。故仿 `df_jsonop` 同款纪律在路由分发前改写 AST：
//!
//! | 语法 | 改写为 |
//! |---|---|
//! | `'[...]'::vector`         | `to_vector('[..]')` |
//! | `'[...]'::vector(dim)`    | `to_vector_dim('[..]', dim)` |
//! | `'[...]'::halfvec` / `(d)`| `to_halfvec` / `to_vector_dim`（维度门同 vector） |
//! | `'{i:v}/d'::sparsevec`    | `to_sparsevec` |
//! | `'01'::bit`               | `to_bit` |
//! | `a <=> b`                 | `cosine_distance(a, b)` |
//! | `a <-> b`                 | `l2_distance(a, b)` |
//! | `v + w` / `-`（两侧均为向量形态）| `vector_add` / `vector_sub` |
//! | `v * s` / `v / s`（一侧向量形态、一侧标量）| `vector_mul` / `vector_div` |
//!
//! 数组 cast（`::vector[]`，AST `Cast.array=true`）**不改写**（语义是数组不是
//! 向量，留给后续 Tier 2）；`CAST(x AS vector)` 显式语法（CastKind::Cast/
//! TryCast/SafeCast）同样不改写，只处理 `::` 短语法（CastKind::Cast）。
//!
//! 算术改写只在一侧操作数**直接是**向量 cast 形态时触发（语料形态
//! `'[..]'::vector + '[..]'::vector`），不探测列类型——纯字面向量算术之外的
//! `+`（如普通列加法）一律不动。

use sqlparser::ast::{
    ArrayElemTypeDef,
    BinaryOperator, CastKind, DataType, Expr, Function, FunctionArg, FunctionArgExpr,
    FunctionArgumentList, FunctionArguments, Ident, ObjectName, ObjectNamePart, Statement, Value,
    Visit, Visitor, VisitorMut,
};
use std::cell::Cell;
use std::ops::ControlFlow;

/// 向量类型名（PG 三种 + bit）。
fn vector_type_name(name: &str) -> Option<&'static str> {
    if name.eq_ignore_ascii_case("vector") {
        Some("vector")
    } else if name.eq_ignore_ascii_case("halfvec") {
        Some("halfvec")
    } else if name.eq_ignore_ascii_case("sparsevec") {
        Some("sparsevec")
    } else if name.eq_ignore_ascii_case("bit") {
        Some("bit")
    } else {
        None
    }
}

/// 该 Cast 是否为可改写的 `::vector` 家族（`::` 短语法（DoubleColon）、
/// 非数组、类型名命中）。显式 `CAST(x AS vector)` 语法（CastKind::Cast）与
/// TRY_CAST/SAFE_CAST 不改写（语义不同）。`bit` 是 sqlparser 具名变体
/// （`DataType::Bit`，非 Custom），单独一条分支。
fn vector_cast(expr: &Expr) -> Option<&'static str> {
    if let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Bit(_),
        array: false,
        format: None,
        ..
    } = expr
    {
        return Some("bit");
    }
    // PG 数组文本 cast（`'{1,2,3}'::real[]`）：DF 不支持 string→list cast
    // （"Cannot cast string ... to value of Float32"），改写为 to_vector
    // （parse_vector_text 已支持 {} 数组文本形态）。
    if let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Array(elem),
        array: false,
        format: None,
        ..
    } = expr
    {
        // `INT[]` 落 SquareBracket(Box<DataType>, None)；AngleBracket 形态
        // （ARRAY<REAL>）同样接受。
        let inner: &DataType = match elem {
            ArrayElemTypeDef::SquareBracket(t, _) | ArrayElemTypeDef::AngleBracket(t) => t,
            _ => return None,
        };
        if matches!(
            inner,
            DataType::Real | DataType::DoublePrecision | DataType::Float(_)
        ) {
            return Some("vec_array");
        }
    }
    let Expr::Cast {
        kind: CastKind::DoubleColon,
        data_type: DataType::Custom(name, modifiers),
        array: false,
        format: None,
        ..
    } = expr
    else {
        return None;
    };
    let ObjectName(parts) = name;
    let [ObjectNamePart::Identifier(ident)] = parts.as_slice() else {
        return None;
    };
    let _ = modifiers; // 维度修饰在改写分支单独消费
    vector_type_name(&ident.value)
}

/// 是否为距离操作符。
fn is_distance_op(op: &BinaryOperator) -> bool {
    matches!(op, BinaryOperator::Spaceship | BinaryOperator::LtDashGt)
}

/// 是否为需改写的算术操作符（至少一侧是向量 cast 形态才命中）。
fn is_vector_arith(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Plus | BinaryOperator::Minus | BinaryOperator::Multiply | BinaryOperator::Divide
    )
}

///是否含需改写节点（便宜前置检查，无命中零开销）。
pub(crate) fn needs_vectorop_rewrite(stmt: &Statement) -> bool {
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if vector_cast(expr).is_some() {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            if let Expr::BinaryOp { op, left, right } = expr {
                if is_distance_op(op) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
                if is_vector_arith(op) && (vector_cast(left).is_some() || vector_cast(right).is_some())
                {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = stmt.visit(&mut v);
    v.0.get()
}

/// 占位 Value（`std::mem::replace` 临时占位，随即被改写覆盖）。
fn ast_value_placeholder() -> Expr {
    Expr::Value(Value::Number("0".to_string(), false).into())
}

/// 整数字面量（维度修饰）→ i64；非整数字面量 → None（改写为 dim=0 触发运
/// 行期报错，语料 `::vector('a')` 期望 statement error）。
fn modifier_dim(modifiers: &[String]) -> Option<i64> {
    match modifiers {
        [m] => m.parse::<i64>().ok(),
        _ => None,
    }
}

/// 构造无修饰函数调用 `name(arg0, arg1, ...)`（与 df_jsonop json_call 同款）。
fn vcall(name: &str, args: Vec<Expr>) -> Expr {
    Expr::Function(Function {
        name: ObjectName(vec![ObjectNamePart::Identifier(Ident::new(name))]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            duplicate_treatment: None,
            args: args
                .into_iter()
                .map(|e| FunctionArg::Unnamed(FunctionArgExpr::Expr(e)))
                .collect(),
            clauses: vec![],
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

/// 整数字面量表达式。
fn int_lit(v: i64) -> Expr {
    Expr::Value(Value::Number(v.to_string(), false).into())
}

/// 就地改写：cast / 距离操作符 / 向量算术 → UDF 调用。返回是否发生改动。
pub(crate) fn rewrite_vectorop(stmt: &mut Statement) -> bool {
    struct Rw {
        changed: bool,
    }
    impl VisitorMut for Rw {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            // ---- cast 改写（含维度修饰）----
            if let Some(tname) = vector_cast(expr) {
                // 取出 inner 与修饰列表（bit 是具名 DataType::Bit 变体，修饰恒空）。
                let (inner, modifiers) = match std::mem::replace(expr, ast_value_placeholder()) {
                    Expr::Cast {
                        expr: inner,
                        data_type: DataType::Custom(_, modifiers),
                        ..
                    } => (*inner, modifiers),
                    Expr::Cast {
                        expr: inner,
                        data_type: DataType::Bit(_),
                        ..
                    } => (*inner, Vec::new()),
                    Expr::Cast {
                        expr: inner,
                        data_type: DataType::Array(_),
                        ..
                    } => (*inner, Vec::new()),
                    _ => unreachable!("vector_cast 已判定为向量 cast"),
                };
                let new = match tname {
                    "vector" => match modifier_dim(&modifiers) {
                        Some(dim) => vcall("to_vector_dim", vec![inner, int_lit(dim)]),
                        None => {
                            if modifiers.is_empty() {
                                vcall("to_vector", vec![inner])
                            } else {
                                // 非法修饰（'a' / 多参）→ dim=0 触发运行期报错。
                                vcall("to_vector_dim", vec![inner, int_lit(0)])
                            }
                        }
                    },
                    "halfvec" => match modifier_dim(&modifiers) {
                        Some(dim) => vcall("to_vector_dim", vec![inner, int_lit(dim)]),
                        None => vcall("to_halfvec", vec![inner]),
                    },
                    "sparsevec" => vcall("to_sparsevec", vec![inner]),
                    "bit" => vcall("to_bit", vec![inner]),
                    // '{1,2,3}'::real[] → to_vector（数组文本 → 向量文本，
                    // 外层 ::vector cast 的 to_vector(_dim) 再吃 Utf8/List）。
                    "vec_array" => vcall("to_vector", vec![inner]),
                    _ => unreachable!(),
                };
                *expr = new;
                self.changed = true;
                return ControlFlow::Continue(());
            }
            // ---- 距离操作符 / 向量算术 ----
            let replaced = std::mem::replace(expr, ast_value_placeholder());
            if let Expr::BinaryOp { left, op, right } = replaced {
                // 先判定改写目标（不 move 操作数），避免 match 分支与回退路径
                // 双重占用 left/right。
                let has_vec_side = vector_cast(&left).is_some() || vector_cast(&right).is_some();
                let target: Option<&str> = match op {
                    BinaryOperator::Spaceship => Some("cosine_distance"),
                    BinaryOperator::LtDashGt => Some("l2_distance"),
                    BinaryOperator::Plus if has_vec_side => Some("vector_add"),
                    BinaryOperator::Minus if has_vec_side => Some("vector_sub"),
                    BinaryOperator::Multiply if has_vec_side => Some("vector_mul"),
                    BinaryOperator::Divide if has_vec_side => Some("vector_div"),
                    _ => None,
                };
                match target {
                    Some(name) => {
                        *expr = vcall(name, vec![*left, *right]);
                        self.changed = true;
                    }
                    None => {
                        *expr = Expr::BinaryOp { left, op, right };
                    }
                }
            } else {
                *expr = replaced;
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Rw { changed: false };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
    v.changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    fn rewrite_text(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        let stmt = stmts.remove(0);
        assert!(needs_vectorop_rewrite(&stmt), "前置检查应命中: {sql}");
        let mut s2 = stmt;
        assert!(rewrite_vectorop(&mut s2), "改写应发生: {sql}");
        s2.to_string()
    }

    #[test]
    fn cast_rewrites_to_to_vector() {
        let out = rewrite_text("SELECT '[1,2,3]'::vector");
        assert!(out.contains("to_vector('[1,2,3]')"), "got: {out}");
    }

    #[test]
    fn cast_with_dim_rewrites_to_dim_variant() {
        let out = rewrite_text("SELECT '[1,2,3]'::vector(3)");
        assert!(out.contains("to_vector_dim('[1,2,3]', 3)"), "got: {out}");
    }

    #[test]
    fn halfvec_and_sparsevec_and_bit() {
        assert!(rewrite_text("SELECT '[1,2]'::halfvec").contains("to_halfvec('[1,2]')"));
        assert!(rewrite_text("SELECT '{1:2}/3'::sparsevec").contains("to_sparsevec('{1:2}/3')"));
        assert!(rewrite_text("SELECT '101'::bit").contains("to_bit('101')"));
    }

    #[test]
    fn distance_operators_rewrite() {
        assert!(rewrite_text("SELECT a <=> b FROM t").contains("cosine_distance(a, b)"));
        assert!(rewrite_text("SELECT a <-> b FROM t").contains("l2_distance(a, b)"));
    }

    #[test]
    fn vector_arithmetic_rewrites() {
        assert!(rewrite_text("SELECT '[1,2]'::vector + '[3,4]'").contains("vector_add("));
        assert!(rewrite_text("SELECT '[1,2]'::vector - '[3,4]'").contains("vector_sub("));
        assert!(rewrite_text("SELECT '[1,2]'::vector * 2").contains("vector_mul("));
        assert!(rewrite_text("SELECT '[1,2]'::vector / 2").contains("vector_div("));
    }

    #[test]
    fn non_vector_syntax_unchanged() {
        let stmts = parse_sql("SELECT a + b FROM t").unwrap();
        assert!(!needs_vectorop_rewrite(&stmts[0]), "普通加法不应触发");
        let stmts = parse_sql("SELECT CAST(a AS int) FROM t").unwrap();
        assert!(!needs_vectorop_rewrite(&stmts[0]), "普通 cast 不应触发");
        // 数组 cast 不改写（语义不同）
        let stmts = parse_sql("SELECT '{}'::vector[]").unwrap();
        assert!(!needs_vectorop_rewrite(&stmts[0]), "数组 cast 不应触发");
    }

    #[test]
    fn knn_order_by_rewrite() {
        let out = rewrite_text("SELECT * FROM t ORDER BY val <-> '[3,3,3]' LIMIT 5");
        assert!(
            out.contains("ORDER BY l2_distance(val, '[3,3,3]') LIMIT 5"),
            "got: {out}"
        );
    }
}
