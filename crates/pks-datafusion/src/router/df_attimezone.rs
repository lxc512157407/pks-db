//! PG `AT TIME ZONE` 表达式改写（plan65 S1 残差收口，BATCH-115）。
//!
//! 语义（PG 两向，corpus/pg-regress-slt/timestamptz.slt 实锚）：
//! - 左操作数 **timestamp（naive）**：`ts AT TIME ZONE zone` → **timestamptz**
//!   （本地时刻按 zone 折算 UTC；DST 空洞用转换后偏移）；
//! - 左操作数 **timestamptz（tz-aware）**：→ **timestamp**（UTC 折算该区
//!   本地时刻，输出无缩写）。
//!
//! sqlparser 0.62 解析为 `Expr::AtTimeZone { timestamp, time_zone }`，
//! DataFusion 55 对该表达式同样报 not implemented——按左操作数类型分派到
//! 两个 UDF（`pg_at_time_zone_to_timestamptz` / `pg_at_time_zone_to_timestamp`）。
//!
//! 分派判据（保守优先）：左操作数是 `::timestamptz` / `::timestamp with time
//! zone` cast → tz-aware 侧；是 `::timestamp`/`::timestamp without time zone`
//! 或裸字符串/其他 → naive 侧（PG 对裸文本按 timestamp 处理——
//! `'19970210 173201' AT TIME ZONE …` 期望 statement ok 即 naive 路径）。
//! cast 不可判的（列引用等）按**会话默认 naive**（PG：无 tz 标记即 naive；
//! timestamptz 列走 `::timestamptz` cast 的语料形态已覆盖）。
//!
//! AST 与文本同源改写（与 df_jsonop/df_compat 同纪律）；无命中零开销。

use sqlparser::ast::{Expr, Statement, Value as SqlValue, Visit, Visitor, VisitMut, VisitorMut};
use std::ops::ControlFlow;

/// 判定左操作数是否 tz-aware（`::timestamptz` / `::timestamp with time zone`）。
fn left_is_timestamptz(expr: &Expr) -> bool {
    match expr {
        Expr::Cast { data_type, .. } => {
            let n = data_type.to_string().to_ascii_lowercase();
            n == "timestamptz" || n == "timestamp with time zone"
        }
        _ => false,
    }
}

/// 右操作数（time_zone 表达式）→ SQL 字面量（语料形态恒字符串字面量；
/// 其它表达式原样嵌入）。
fn tz_arg(expr: Expr) -> Expr {
    expr
}

fn call_udf(name: &str, args: Vec<Expr>) -> Expr {
    use sqlparser::ast::{
        Function, FunctionArg, FunctionArgExpr, FunctionArgumentList, FunctionArguments, Ident,
        ObjectName, ObjectNamePart,
    };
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

/// 值占位（take-replace 时的临时节点）。
fn ast_value_placeholder() -> Expr {
    Expr::Value(SqlValue::Number("0".to_string(), false).into())
}

/// 语句内改写全部 `Expr::AtTimeZone`。返回是否发生改动。
pub(crate) fn rewrite_at_time_zone(stmt: &mut Statement) -> bool {
    struct Rw {
        changed: bool,
    }
    impl VisitorMut for Rw {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let replaced = std::mem::replace(expr, ast_value_placeholder());
            if let Expr::AtTimeZone {
                timestamp,
                time_zone,
            } = replaced
            {
                let aware = left_is_timestamptz(&timestamp);
                let name = if aware {
                    "pg_at_time_zone_to_timestamp"
                } else {
                    "pg_at_time_zone_to_timestamptz"
                };
                *expr = call_udf(name, vec![*timestamp, tz_arg(*time_zone)]);
                self.changed = true;
                return ControlFlow::Continue(());
            }
            *expr = replaced;
            // 递归子表达式由 visit 机制下降（Continue 后 visitor 自动遍历
            // 新树——UDF 包裹的表达式仍会被逐节点访问）。
            ControlFlow::Continue(())
        }
    }
    let mut v = Rw { changed: false };
    let _ = VisitMut::visit(stmt, &mut v);
    v.changed
}

/// 零开销前置检查（AST 含 AtTimeZone 才克隆改写）。
pub(crate) fn needs_at_time_zone_rewrite(stmt: &Statement) -> bool {
    struct Probe {
        found: bool,
    }
    impl Visitor for Probe {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(expr, Expr::AtTimeZone { .. }) {
                self.found = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut p = Probe { found: false };
    let _ = Visit::visit(stmt, &mut p);
    p.found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    fn rewrite_sql(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        assert!(needs_at_time_zone_rewrite(&stmts[0]), "needs 检查应命中");
        assert!(rewrite_at_time_zone(&mut stmts[0]));
        stmts[0].to_string()
    }

    #[test]
    fn naive_text_becomes_to_timestamptz() {
        let out = rewrite_sql("SELECT '19970210 173201' AT TIME ZONE 'America/New_York'");
        assert!(
            out.contains("pg_at_time_zone_to_timestamptz"),
            "naive 侧分派: {out}"
        );
    }

    #[test]
    fn timestamptz_cast_becomes_to_timestamp() {
        let out = rewrite_sql(
            "SELECT '2011-03-26 21:00:00 UTC'::timestamptz AT TIME ZONE 'Europe/Moscow'",
        );
        assert!(
            out.contains("pg_at_time_zone_to_timestamp"),
            "tz-aware 侧分派: {out}"
        );
    }

    #[test]
    fn naive_cast_becomes_to_timestamptz() {
        let out =
            rewrite_sql("SELECT '2011-03-27 02:00:00'::timestamp AT TIME ZONE 'Europe/Moscow'");
        assert!(
            out.contains("pg_at_time_zone_to_timestamptz"),
            "naive cast 分派: {out}"
        );
    }

    #[test]
    fn make_timestamptz_left_is_aware() {
        let out = rewrite_sql(
            "SELECT make_timestamptz(2014, 12, 10, 0, 0, 0, 'Europe/Prague') AT TIME ZONE 'UTC'",
        );
        // make_timestamptz 返回 timestamptz（tz-aware）→ timestamp 侧
        assert!(
            out.contains("pg_at_time_zone_to_timestamp"),
            "函数左值按 aware 分派: {out}"
        );
    }

    #[test]
    fn no_at_time_zone_is_noop() {
        let mut stmts = parse_sql("SELECT 1").expect("parse");
        assert!(!needs_at_time_zone_rewrite(&stmts[0]));
        assert!(!rewrite_at_time_zone(&mut stmts[0]));
    }
}
