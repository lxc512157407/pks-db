//! DF 兼容形态改写：重复投影输出名 + SQLite 一元 `+`（B 轨速赢，2026-10-04）。
//!
//! ## 背景（SLT 全量台账实锤）
//! - **重复投影输出名**（~1.1 万条失败）：SQLite/MySQL/PG 均允许 SELECT 输出列
//!   同名（`SELECT -0 col0, col2*60 AS col0`），SLT 比对**值不比列名**；DF 55
//!   规划器拒绝 "Projections require unique expression names"。探针实测边界：
//!   非 DISTINCT 的同表达式裸列（`SELECT col1, col1`）与聚合同参（`SUM(x),SUM(x)`）
//!   DF 内部自动去重**通过**；撞名的形态（同别名 / 表达式隐式名撞显式别名 /
//!   DISTINCT 裸列重复）报错。
//! - **SQLite 一元 `+`**（~7 千条失败）：SQLite 语义里 `+x` 是**全类型 no-op**
//!   （数值恒等、文本原样），语料大量用于文本列（`WHERE + name IS NOT NULL`）；
//!   DF 的 `+` 仅数值/interval/timestamp。
//!
//! ## 改写（AST 级，进入路由分发前）
//! - 重复输出名：从第 2 个撞名项起改别名 `__pks_dup<N>`（下标后缀，幂等——
//!   重放时名字已唯一不再触发）。仅 SELECT 投影层；子查询内层输出名对外层
//!   是位置语义，DF 自行处理。
//! - 一元 `+`：递归剥除 `Expr::UnaryOp{op: Plus}`（SQLite 全类型恒等语义）。
//!   `+ + 36` 嵌套形态一并剥净。**只剥 Plus**——一元 `-` 是数值取反有真语义。
//!
//! ## AST 与 SQL 文本同源
//! 与 G-19 PIVOT 同款纪律：改写后 `stmt.to_string()` 重生成文本——DSQP 直译
//! 路径消费 AST、DF 兜底消费文本，只改其一 = 两条路径看到不同的语句。

use sqlparser::ast::{
    Expr, SelectItem, SetExpr, Statement, UnaryOperator, Visit, Visitor, VisitorMut,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::ops::ControlFlow;

/// 是否含需要本模块改写的形态（便宜前置检查，无命中零开销）。
pub(crate) fn needs_df_compat_rewrite(stmt: &Statement) -> bool {
    if has_unary_plus(stmt) {
        return true;
    }
    if let Statement::Query(q) = stmt {
        if let SetExpr::Select(sel) = &*q.body {
            let mut seen: HashSet<String> = HashSet::new();
            for item in &sel.projection {
                if let Some(name) = output_name(item) {
                    if !seen.insert(name) {
                        return true;
                    }
                }
            }
            // 🔴 无名标量子查询投影的自动名撞车（select1.test 实锤，2026-10-04）：
            // DF 54.1 对投影位 ScalarSubquery 的自动名 = 子查询 schema 首字段名
            //（expr.rs:3096）——两个不同文本的 `count(*)` 子查询自动名都是
            // "count(*)" → 规划期 unique-names 拒绝（同文本的会被去重）。
            // 静态近似判定：无名**子查询**投影 ≥2（不同文本）即需改写。普通
            // 无名表达式（算术/CASE/函数）自动名含表达式文本不撞，不触发
            //（首版"任何无名复杂表达式 ≥2"过度改写，information_schema/
            // pivot 两个既有测试实锤后收窄至此）。
            let mut subq_autonames: std::collections::HashMap<String, u32> =
                std::collections::HashMap::new();
            for item in &sel.projection {
                if let SelectItem::UnnamedExpr(
                    expr @ Expr::Subquery(_),
                ) = item
                {
                    // 近似 DF 自动名：子查询首个投影的输出名（裸列名/聚合函数
                    // 文本/别名）。无投影信息时用 "*" 兜底（必与其他 "*" 撞，
                    // 保守触发改写）。
                    let name = subquery_first_field_name(expr);
                    *subq_autonames.entry(name).or_insert(0) += 1;
                }
            }
            if subq_autonames.values().any(|c| *c >= 2) {
                return true;
            }
        }
    }
    false
}

/// 表达式树里是否含一元 `+`（不可变遍历）。
fn has_unary_plus(stmt: &Statement) -> bool {
    struct HasPlus(Cell<bool>);
    impl Visitor for HasPlus {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(
                expr,
                Expr::UnaryOp {
                    op: UnaryOperator::Plus,
                    ..
                }
            ) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = HasPlus(Cell::new(false));
    let _ = stmt.visit(&mut v);
    v.0.get()
}

/// 单个投影项的输出名（显式别名 > 隐式列名 > None）。
fn output_name(item: &SelectItem) -> Option<String> {
    match item {
        SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.clone()),
        SelectItem::UnnamedExpr(Expr::Identifier(id)) => Some(id.value.clone()),
        _ => None,
    }
}

/// 近似 DF 54.1 对标量子查询的自动名（schema 首字段名，expr.rs:3096）：
/// 取子查询首个投影的输出描述——裸列名 / 函数文本 / 别名；取不到时 "*"
//（保守视为与其他 "*" 撞名，触发改写）。
fn subquery_first_field_name(expr: &Expr) -> String {
    let Expr::Subquery(q) = expr else { return "*".into() };
    let SetExpr::Select(sel) = &*q.body else { return "*".into() };
    match sel.projection.first() {
        Some(SelectItem::ExprWithAlias { alias, .. }) => alias.value.clone(),
        Some(SelectItem::UnnamedExpr(e)) => e.to_string(),
        _ => "*".into(),
    }
}

/// 就地改写：剥一元 `+` + 撞名投影加唯一后缀。返回是否发生改动。
pub(crate) fn rewrite_df_compat(stmt: &mut Statement) -> bool {
    let mut changed = false;
    strip_unary_plus(stmt, &mut changed);
    dedup_projection_names(stmt, &mut changed);
    changed
}

/// AST 重渲染文本的粘连防护：sqlparser 0.62 的 UnaryOp Display 无空格
/// （`write!("{op}{expr}")`），嵌套负号 `- - col0` 渲染成 `--col0`——被 SQL
/// 词法器当**行注释**吞到行尾（b44 P7 形态实锤：改写正确但回放 EOF）。
/// 对字符串/标识符引号外的 `--` 与相邻 token 粘连插入空格（`- -`）。
/// 仅在确含粘连时重写整串；纯净文本零开销原样返回。
pub(crate) fn sanitize_rendered_sql(sql: &str) -> String {
    if !sql.contains("--") {
        return sql.to_string();
    }
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len() + 8);
    let mut i = 0;
    let mut in_str: Option<u8> = None; // 当前所在的引号字节（' 或 "）
    while i < bytes.len() {
        let b = bytes[i];
        match in_str {
            Some(q) => {
                out.push(b as char);
                if b == b'\\' && q == b'\'' {
                    // 转义序列：保留下一个字节
                    if i + 1 < bytes.len() {
                        out.push(bytes[i + 1] as char);
                        i += 2;
                        continue;
                    }
                }
                if b == q {
                    in_str = None;
                }
                i += 1;
            }
            None => {
                if b == b'\'' || b == b'"' {
                    in_str = Some(b);
                    out.push(b as char);
                    i += 1;
                } else if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
                    // `--` 判定：本函数处理的是**纯 AST 渲染文本**——AST 无注释
                    // 节点，渲染产物里不可能出现真行注释。`--` 后跟操作数字符
                    //（字母/数字/`(`）即双负号粘连（`AND --col0`：原文
                    // `AND - - col0`，sqlparser UnaryOp Display 无空格所致），
                    // 拆成 `- -`；`--` 后是空白/行尾的防御形态按注释保留。
                    let next2 = bytes.get(i + 2).copied();
                    let next_is_operand = next2.is_some_and(|c2| {
                        c2.is_ascii_alphanumeric() || matches!(c2, b'(' | b'_' | b'-')
                    });
                    if next_is_operand {
                        out.push_str("- -");
                        i += 2;
                    } else {
                        out.push_str("--");
                        i += 2;
                    }
                } else {
                    // 多字节安全：按 char 边界推进
                    let ch_len = utf8_len(b);
                    out.push_str(&sql[i..i + ch_len]);
                    i += ch_len;
                }
            }
        }
    }
    out
}

/// UTF-8 首字节 → 字符长度。
fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// 递归剥除全部一元 `+`（含嵌套 `+ + 36`）。
fn strip_unary_plus(stmt: &mut Statement, changed: &mut bool) {
    struct Strip<'a> {
        changed: &'a mut bool,
    }
    impl VisitorMut for Strip<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::UnaryOp {
                op: UnaryOperator::Plus,
                ..
            } = expr
            {
                if let Expr::UnaryOp { expr: inner, .. } =
                    std::mem::replace(expr, Expr::Value(ast_value_placeholder()))
                {
                    // inner 上位后 visitor 会继续遍历其子节点——嵌套一元 +
                    //（`+ + 36`）由后续 pre_visit 命中，无需手动递归。
                    *expr = *inner;
                    *self.changed = true;
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Strip { changed };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
}

/// 占位 Value（std::mem::replace 的临时占位，随即被 inner 覆盖）。
fn ast_value_placeholder() -> sqlparser::ast::ValueWithSpan {
    sqlparser::ast::Value::Number("0".to_string(), false).into()
}

/// 撞名投影从第 2 个起改 `__pks_dup<N>` 后缀。
fn dedup_projection_names(stmt: &mut Statement, changed: &mut bool) {
    // 仅处理顶层 SELECT（Query body 直接是 Select）；子查询/UNION 分支的投影
    // 由 DF 位置语义处理（探针口径），不越界改写。
    let Statement::Query(q) = stmt else { return };
    let SetExpr::Select(sel) = &mut *q.body else { return };
    let mut seen: HashSet<String> = HashSet::new();
    let mut dup_idx = 0u32;
    // 🔴 无名子查询投影按近似自动名分组，重复组第 2 个起加 __pks_dupN
    //（select1.test 次族；判定依据见 needs_df_compat_rewrite 内注释）。
    let mut subq_autonames: HashSet<String> = HashSet::new();
    for item in sel.projection.iter_mut() {
        if let SelectItem::UnnamedExpr(expr @ Expr::Subquery(_)) = item {
            let name = subquery_first_field_name(expr);
            if !subq_autonames.insert(name) {
                let new_alias = format!("__pks_dup{dup_idx}");
                dup_idx += 1;
                *item = SelectItem::ExprWithAlias {
                    expr: std::mem::replace(expr, Expr::Value(ast_value_placeholder())),
                    alias: sqlparser::ast::Ident::new(new_alias),
                };
                *changed = true;
                // 已改写为带别名项，跳过下方通用撞名判定
                continue;
            }
        }
        let Some(name) = output_name(item) else { continue };
        if seen.insert(name) {
            continue;
        }
        // 撞名：本项加唯一后缀
        let new_alias = format!("__pks_dup{dup_idx}");
        dup_idx += 1;
        match item {
            SelectItem::ExprWithAlias { expr, alias, .. } => {
                *alias = sqlparser::ast::Ident::new(new_alias);
                // 表达式本身保持不动
                let _ = expr;
            }
            SelectItem::UnnamedExpr(expr) => {
                *item = SelectItem::ExprWithAlias {
                    expr: std::mem::replace(expr, Expr::Value(ast_value_placeholder())),
                    alias: sqlparser::ast::Ident::new(new_alias),
                };
            }
            _ => {}
        }
        *changed = true;
    }
}
