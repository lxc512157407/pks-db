//! ENUM 类型/函数操作符改写（plan63 批 C，2026-10-15）。
//!
//! 矿位：`null::rainbow` / `'orange'::rainbow` 形态的 ENUM cast 到 DF planner
//! 落 "Unsupported SQL type rainbow"（convert_data_type 对 Custom 类型兜底，
//! 同 pgvector/jsonb 指纹面）。AST 与文本同源改写（df_vectorop 纪律）：
//! - `'v'::T` → `'v'`（值 cast 剥除——ENUM 即文本，值域 CHECK 在建表路径）；
//! - `null::T` → `enum_marker('T')`（UDF 哨兵调用，携带类型名过 planner，
//!   enum_range/first/last 侧由 UDF 读镜像解析）。
//!
//! enum_range_boundary('orange'::rainbow, 'green'::rainbow) 两参各自剥成
//! 纯文本后类型信息丢失——首版改写把**整个 enum_* 调用**替换为
//! `__enum_fn('fn名', 'T', a, b)` 内部 UDF（类型名由首个带 cast 参数提取）。
//!
//! 值锚（test_enum_range.test）：range(null::rainbow)=[red, …, purple]、
//! boundary('orange','green')=[orange, yellow, green]、逆序 []、NULL 端开放。

use sqlparser::ast::{DataType, Expr};
use sqlparser::ast::{Function, FunctionArg, FunctionArgExpr, Ident, ObjectName, ObjectNamePart};
use sqlparser::ast::{FunctionArgumentList, FunctionArguments};
use sqlparser::ast::{Visit, VisitMut, Visitor, VisitorMut};
use sqlparser::ast::Value;
use std::ops::ControlFlow;

/// enum 函数名全集（小写）。
const ENUM_FNS: [&str; 5] = [
    "enum_range",
    "enum_range_boundary",
    "enum_first",
    "enum_last",
    "enum_code",
];

/// 内部 UDF 名（改写目标；enum_functions.rs 侧注册同名单）。
pub(crate) const ENUM_FN_BRIDGE: &str = "__enum_fn";

fn is_enum_fn(name: &str) -> bool {
    ENUM_FNS.contains(&name.to_lowercase().as_str())
}

/// 语句是否含 enum 面（cast 或函数调用）。
pub(crate) fn needs_enumop_rewrite(stmt: &sqlparser::ast::Statement) -> bool {
    struct Has(std::cell::Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if enum_cast_type(expr).is_some() {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            if let Expr::Function(Function { name: ObjectName(parts), .. }) = expr {
                if let [ObjectNamePart::Identifier(id)] = parts.as_slice() {
                    if is_enum_fn(&id.value) {
                        self.0.set(true);
                        return ControlFlow::Break(());
                    }
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(std::cell::Cell::new(false));
    let _ = sqlparser::ast::Visit::visit(stmt, &mut v);
    v.0.get()
}

/// `x::Custom(T)` 的类型名（仅当 T 在 enum 镜像里才算——避免误伤 pgvector 等
/// 其他 Custom cast；enum_functions 镜像是进程级真相源）。
fn enum_cast_type(expr: &Expr) -> Option<String> {
    let Expr::Cast {
        data_type: DataType::Custom(name, _),
        ..
    } = expr
    else {
        return None;
    };
    let [ObjectNamePart::Identifier(id)] = name.0.as_slice() else {
        return None;
    };
    let t = id.value.to_lowercase();
    crate::sql_compat::math_functions::mirrored_enum_labels(&t).map(|_| t)
}

fn marker_call(tname: &str) -> Expr {
    text_fn_call(ENUM_FN_BRIDGE, vec![Expr::Value(Value::SingleQuotedString(tname.to_string()).into())])
}

fn text_fn_call(name: &str, args: Vec<Expr>) -> Expr {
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

/// 主改写：enum_* 调用整体替换为 `__enum_fn('fn', 'T', args...)`；
/// 独立 enum cast（非函数调用内）剥除为原值 / `null::T` → marker 调用。
pub(crate) fn rewrite_enumop(stmt: &mut sqlparser::ast::Statement) -> bool {
    struct Rw {
        changed: bool,
    }
    impl VisitorMut for Rw {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            // 1) enum_* 函数调用整体替换
            if let Expr::Function(f) = expr {
                if let [ObjectNamePart::Identifier(id)] = f.name.0.as_slice() {
                    let fname = id.value.to_lowercase();
                    if is_enum_fn(&fname) {
                        // 提取首个带 enum cast 参数的类型名（或 null::T）
                        let mut tname: Option<String> = None;
                        let args = match &f.args {
                            FunctionArguments::List(l) => l.args.clone(),
                            _ => vec![],
                        };
                        let mut plain_args: Vec<Expr> = Vec::with_capacity(args.len());
                        for a in &args {
                            let e = match a {
                                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => e.clone(),
                                _ => continue,
                            };
                            if let Some(t) = enum_cast_type(&e) {
                                tname.get_or_insert(t);
                                // cast 剥除：'v'::T → 'v'；null::T → NULL 字面
                                let inner = match e {
                                    Expr::Cast { expr: inner, .. } => *inner,
                                    other => other,
                                };
                                plain_args.push(inner);
                            } else {
                                plain_args.push(e);
                            }
                        }
                        let t = match tname {
                            Some(t) => t,
                            // 无 cast 参数（enum_code(x) 列引用面）——类型名空串，
                            // UDF 侧按值在全部镜像里搜唯一命中
                            None => String::new(),
                        };
                        let mut bridge_args = vec![
                            Expr::Value(Value::SingleQuotedString(fname.clone()).into()),
                            Expr::Value(Value::SingleQuotedString(t).into()),
                        ];
                        bridge_args.extend(plain_args);
                        *expr = text_fn_call(ENUM_FN_BRIDGE, bridge_args);
                        self.changed = true;
                        return ControlFlow::Continue(());
                    }
                }
            }
            // 2) 独立 enum cast：'v'::T → 'v'；null::T → marker（供 enum_* 外
            //    的纯类型面，如 INSERT 值 cast）
            if let Some(t) = enum_cast_type(expr) {
                let inner = match std::mem::replace(expr, Expr::Value(Value::Null.into())) {
                    Expr::Cast { expr: inner, .. } => *inner,
                    other => other,
                };
                let is_null = matches!(&inner, Expr::Value(sqlparser::ast::ValueWithSpan { value: Value::Null, .. }));
                *expr = if is_null { marker_call(&t) } else { inner };
                self.changed = true;
            }
            ControlFlow::Continue(())
        }
    }
    let mut rw = Rw { changed: false };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut rw);
    rw.changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_one(sql: &str) -> sqlparser::ast::Statement {
        let mut stmts = sqlparser::parser::Parser::parse_sql(
            &sqlparser::dialect::GenericDialect {},
            sql,
        )
        .expect("parse");
        stmts.remove(0)
    }

    #[test]
    fn enum_fn_call_becomes_bridge() {
        crate::sql_compat::math_functions::mirror_enum_labels(
            "__t_enumop_rw",
            &["a".to_string(), "b".to_string()],
        );
        let sql = format!("SELECT enum_first(null::__t_enumop_rw)");
        let mut stmt = parse_one(&sql);
        assert!(needs_enumop_rewrite(&stmt));
        assert!(rewrite_enumop(&mut stmt));
        let text = stmt.to_string();
        assert!(text.contains(ENUM_FN_BRIDGE), "bridge 调用应出现: {text}");
        assert!(text.contains("enum_first"), "函数名应作为首参: {text}");
        crate::sql_compat::math_functions::unmirror_enum_labels("__t_enumop_rw");
    }

    #[test]
    fn value_cast_stripped() {
        crate::sql_compat::math_functions::mirror_enum_labels(
            "__t_enumop_v",
            &["x".to_string()],
        );
        let sql = "SELECT 'x'::__t_enumop_v";
        let mut stmt = parse_one(sql);
        assert!(rewrite_enumop(&mut stmt));
        assert!(!stmt.to_string().contains("__t_enumop_v"), "cast 应剥除");
        crate::sql_compat::math_functions::unmirror_enum_labels("__t_enumop_v");
    }

    /// 编译期占位：DataType 引用（arrow）在本文件目前只用于文档对照，
    /// 防 unused import 误删后需要时的提示锚。
    /// （sqlparser 0.62：`Utf8` 变体已移除，字符串类型锚改用 `Text`——
    /// 一行编译错曾拦住整个 sql-compat 测试二进制。）
    #[test]
    fn arrow_datatype_ref_anchor() {
        let _ = DataType::Text;
    }
}
