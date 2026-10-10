//! JSON 操作符改写：PG JSON 操作符 → UDF 调用（handoff ②，2026-10-06）。
//!
//! 路由分发前（与 `df_compat` / `df_decorrelate` 同款 AST 改写纪律）把
//! `Expr::BinaryOp` 上的 PG JSON 操作符改写为对应 UDF 调用：
//!
//! | 操作符 | UDF |
//! |---|---|
//! | `->`  | `json_get` |
//! | `->>` | `json_get_text` |
//! | `#>`  | `json_path_get` |
//! | `#>>` | `json_path_get_text` |
//! | `@>`  | `json_contains`（左 @> 右） |
//! | `<@`  | `json_contains`（右 @> 左，因 `a <@ b` ≡ `b @> a`） |
//!
//! 改写后 `stmt.to_string()` 重生成文本——DSQP 直译路径消费 AST、DF 兜底消费
//! 文本，只改其一 = 两条路径看到不同的语句（同 G-19 PIVOT 纪律）。
//!
//! 解析可达性（已查 sqlparser 0.62 源码确认）：`PksDialect` 以 `PostgreSqlDialect`
//! 为基座，六个操作符在 `parse_operator` 中无条件映射为对应 `BinaryOperator`
//! （`parser/mod.rs:3805-3810`），故均可在 PKS 解析。

use sqlparser::ast::{
    BinaryOperator, Expr, Function, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, Ident, ObjectName, ObjectNamePart, Statement, Value, Visit, Visitor,
    VisitorMut,
};
use std::cell::Cell;
use std::ops::ControlFlow;

/// 是否为需改写的 JSON 操作符。
fn is_json_op(op: &BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Arrow
            | BinaryOperator::LongArrow
            | BinaryOperator::HashArrow
            | BinaryOperator::HashLongArrow
            | BinaryOperator::AtArrow
            | BinaryOperator::ArrowAt
    )
}

/// 是否为 JSON 家族 cast 目标类型（plan62 F-01：`::jsonb`/`::json`/
/// `::jsonpath`/`::tsvector` 等 Custom 类型在 DF convert_data_type 炸
/// "Unsupported SQL type"——373 条 pgregress 指纹面。JSON 文本即本引擎存储
/// 终态，cast 剥除为恒等语义；jsonpath/tsvector 无存储映射，cast 后仍会被
/// 函数面诚实拒绝（jsonpath 族维持拒绝面，仅消除类型炸点噪音）。
fn is_json_family_cast(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "json" | "jsonb" | "jsonpath" | "tsvector" | "tsquery"
    )
}

/// Cast 目标是否为 JSON 家族类型（真实变体 JSON/JSONB + Custom 形态
/// jsonpath/tsvector）。
fn json_family_cast(expr: &Expr) -> bool {
    match expr {
        Expr::Cast { data_type, .. } => match data_type {
            // sqlparser 0.62 JSON/JSONB 是真实 DataType 变体（data_type.rs:393/395）
            sqlparser::ast::DataType::JSON
            | sqlparser::ast::DataType::JSONB => true,
            sqlparser::ast::DataType::Custom(ObjectName(parts), _) => {
                matches!(parts.as_slice(), [ObjectNamePart::Identifier(id)] if is_json_family_cast(&id.value))
            }
            _ => false,
        },
        _ => false,
    }
}

/// 是否含需改写的 JSON 操作符/cast（便宜前置检查，无命中零开销）。
pub(crate) fn needs_jsonop_rewrite(stmt: &Statement) -> bool {
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::BinaryOp { op, .. } = expr {
                if is_json_op(op) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            if json_family_cast(expr) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = stmt.visit(&mut v);
    v.0.get()
}

/// 占位 Value（`std::mem::replace` 的临时占位，随即被改写后的函数调用覆盖）。
fn ast_value_placeholder() -> Expr {
    Expr::Value(Value::Number("0".to_string(), false).into())
}

/// 构造无修饰的函数调用 `name(arg0, arg1, ...)`。
fn json_call(name: &str, args: Vec<Expr>) -> Expr {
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

/// 就地改写：把 JSON 操作符 BinaryOp 替换为对应 UDF 调用；
/// JSON 家族 cast（`::jsonb`/`::json`/`::jsonpath`/`::tsvector`）剥除内层
/// 表达式（JSON 文本即存储终态，DF Custom 类型必炸）。返回是否发生改动。
pub(crate) fn rewrite_jsonop(stmt: &mut Statement) -> bool {
    struct Rw {
        changed: bool,
    }
    impl VisitorMut for Rw {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            // 取出当前节点（用占位临时替换），以便把子表达式移入函数调用。
            let replaced = std::mem::replace(expr, ast_value_placeholder());
            if let Expr::BinaryOp { left, op, right } = replaced {
                let new = match op {
                    BinaryOperator::Arrow => json_call("json_get", vec![*left, *right]),
                    BinaryOperator::LongArrow => json_call("json_get_text", vec![*left, *right]),
                    BinaryOperator::HashArrow => json_call("json_path_get", vec![*left, *right]),
                    BinaryOperator::HashLongArrow => {
                        json_call("json_path_get_text", vec![*left, *right])
                    }
                    BinaryOperator::AtArrow => json_call("json_contains", vec![*left, *right]),
                    // `a <@ b` ≡ `b @> a`：交换操作数。
                    BinaryOperator::ArrowAt => json_call("json_contains", vec![*right, *left]),
                    other => {
                        // 非 JSON 操作符：原样放回，不改动。
                        *expr = Expr::BinaryOp {
                            left,
                            op: other,
                            right,
                        };
                        return ControlFlow::Continue(());
                    }
                };
                *expr = new;
                self.changed = true;
                // 注意：visitor 随后会下降进入新函数调用的参数（即原 left/right），
                // 若其中还含 JSON 操作符会被继续改写（自底向上嵌套正确）。
            } else if json_family_cast(&replaced) {
                // JSON 家族 cast 剥除：x::jsonb → x（文本终态恒等；
                // plan62 F-01 373 条 Unsupported SQL type 指纹面）。
                let inner = match replaced {
                    Expr::Cast { expr: inner, .. } => *inner,
                    _ => unreachable!("json_family_cast 已判定"),
                };
                *expr = inner;
                self.changed = true;
                // visitor 下降进入内层继续处理嵌套 JSON 操作符。
            } else {
                *expr = replaced;
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Rw { changed: false };
    // VisitorMut 入口方法是 `VisitMut::visit`（区别于 Visitor 的 `visit`，见 df_compat.rs）。
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
    v.changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    /// 解析 + 改写 + 重渲染，返回改写后的 SQL 文本（AST 与文本同源纪律）。
    fn rewrite_text(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        let stmt = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&stmt), "前置检查应命中: {sql}");
        let mut s2 = stmt;
        assert!(rewrite_jsonop(&mut s2), "改写应发生: {sql}");
        s2.to_string()
    }

    #[test]
    fn arrow_rewrites_to_json_get() {
        let out = rewrite_text("SELECT data -> 'a' FROM t");
        assert!(out.contains("json_get(data, 'a')"), "got: {out}");
    }

    #[test]
    fn long_arrow_rewrites_to_json_get_text() {
        let out = rewrite_text("SELECT data ->> 'a' FROM t");
        assert!(out.contains("json_get_text(data, 'a')"), "got: {out}");
    }

    #[test]
    fn hash_arrow_rewrites_to_json_path_get() {
        let out = rewrite_text("SELECT data #> '{a,b}' FROM t");
        assert!(out.contains("json_path_get(data, '{a,b}')"), "got: {out}");
    }

    #[test]
    fn hash_long_arrow_rewrites_to_json_path_get_text() {
        let out = rewrite_text("SELECT data #>> '{a,b}' FROM t");
        assert!(
            out.contains("json_path_get_text(data, '{a,b}')"),
            "got: {out}"
        );
    }

    #[test]
    fn at_arrow_rewrites_to_json_contains() {
        let out = rewrite_text("SELECT data @> '{\"a\":1}' FROM t");
        assert!(out.contains("json_contains(data, '{\"a\":1}')"), "got: {out}");
    }

    #[test]
    fn arrow_at_swaps_operands() {
        let out = rewrite_text("SELECT data <@ '{\"a\":1}' FROM t");
        // `data <@ x` ≡ `x @> data` → json_contains(x, data)
        assert!(
            out.contains("json_contains('{\"a\":1}', data)"),
            "got: {out}"
        );
    }

    #[test]
    fn nested_json_ops_rewrite_bottom_up() {
        // a->'b'->'c'：内层先改写，外层再改写，最终 json_get(json_get(a,'b'),'c')
        let out = rewrite_text("SELECT a -> 'b' -> 'c' FROM t");
        assert!(
            out.contains("json_get(json_get(a, 'b'), 'c')"),
            "got: {out}"
        );
    }

    #[test]
    fn array_index_form_rewrites_with_int_literal() {
        let out = rewrite_text("SELECT arr -> 2 FROM t");
        assert!(out.contains("json_get(arr, 2)"), "got: {out}");
    }

    #[test]
    fn non_json_ops_unchanged() {
        let sql = "SELECT a + b FROM t";
        let stmts = parse_sql(sql).unwrap();
        assert!(
            !needs_jsonop_rewrite(&stmts[0]),
            "纯算术不应触发 JSON 改写"
        );
    }
}

#[cfg(test)]
mod cast_strip_tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    /// plan62 F-01：JSON/JSONB/jsonpath cast 剥除（Unsupported SQL type 373 条面）。
    #[test]
    fn jsonb_cast_stripped() {
        let mut stmts = parse_sql("SELECT j::jsonb FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&s), "cast 应触发改写");
        assert!(rewrite_jsonop(&mut s), "cast 应被剥除");
        let out = s.to_string();
        assert!(!out.contains("JSONB"), "cast 应剥除: {out}");
        assert!(out.contains("j"), "内层表达式保留: {out}");
    }

    #[test]
    fn json_cast_and_nested_op() {
        // `j::jsonb -> 'a'`：cast 剥除 + 操作符改写并行（剥除后渲染残余括号
        // `(j)`——语义等价，断言按"含 json_get + j + 无 JSONB"锚定）。
        let mut stmts = parse_sql("SELECT (j::jsonb) -> 'a' FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(rewrite_jsonop(&mut s));
        let out = s.to_string();
        assert!(out.contains("json_get("), "got: {out}");
        assert!(out.contains("j"), "got: {out}");
        assert!(!out.to_ascii_uppercase().contains("JSONB"), "got: {out}");
    }

    #[test]
    fn jsonpath_cast_stripped() {
        let mut stmts = parse_sql("SELECT p::jsonpath FROM t").expect("parse");
        let mut s = stmts.remove(0);
        assert!(needs_jsonop_rewrite(&s));
        assert!(rewrite_jsonop(&mut s));
        let out = s.to_string();
        assert!(!out.to_ascii_lowercase().contains("jsonpath"), "got: {out}");
    }

    #[test]
    fn plain_cast_untouched() {
        let stmts = parse_sql("SELECT a::bigint FROM t").expect("parse");
        assert!(!needs_jsonop_rewrite(&stmts[0]), "bigint cast 不触发");
    }
}
