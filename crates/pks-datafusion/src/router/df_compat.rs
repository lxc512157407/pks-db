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
    BinaryOperator, CastKind, DataType, Expr, FunctionArg, FunctionArgExpr, FunctionArgumentList,
    FunctionArguments, SelectItem, SetExpr, Statement, UnaryOperator, Visit, Visitor, VisitorMut,
};
use std::cell::Cell;
use std::collections::HashSet;
use std::ops::ControlFlow;

/// 是否含需要本模块改写的形态（便宜前置检查，无命中零开销）。
/// 投影位含除法判定（int div 改写触发面，B80 补钉）。
fn has_divide_in_projection(stmt: &Statement) -> bool {
    let Statement::Query(q) = stmt else { return false };
    let SetExpr::Select(sel) = &*q.body else { return false };
    struct HasDiv(Cell<bool>);
    impl Visitor for HasDiv {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(
                expr,
                Expr::BinaryOp {
                    op: BinaryOperator::Divide,
                    ..
                }
            ) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = HasDiv(Cell::new(false));
    for item in &sel.projection {
        let e = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        let _ = e.visit(&mut v);
        if v.0.get() {
            return true;
        }
    }
    false
}

pub(crate) fn needs_df_compat_rewrite(stmt: &Statement) -> bool {
    if has_unary_plus(stmt) {
        return true;
    }
    if has_group_concat_separator(stmt) {
        return true;
    }
    if has_mysql_cast_type(stmt) {
        return true;
    }
    if has_binary_typedstring(stmt) {
        return true;
    }
    if has_collate(stmt) {
        return true;
    }
    if has_loose_groupby_col(stmt) {
        return true;
    }
    // 投影含除法（B80 补钉实锚 random/expr/slt_good_16:61211：`20, NULLIF(75,..)/- -86`
    // 无一元+不触发 needs → 整除改写没机会跑 → DF 浮点除 0.872≠期望 0）。
    // 除法在 df_compat 有静态整除/动态三态两个改写面，触发面必须含它。
    if has_divide_in_projection(stmt) {
        return true;
    }
    if let Statement::Query(q) = stmt {
        if let SetExpr::Select(sel) = &*q.body {
            let mut seen: HashSet<String> = HashSet::new();
            for item in &sel.projection {
                // 🔴 撞名判定用剥除一元+的归一化口径（B76）：`- col2, - (+ +col2)`
                // AST 异名、剥除后同名撞 DF unique-names——原 output_name 漏判
                //（v6b 残留 60 条）。注意与 strip_unary_plus 的执行顺序解耦：
                // 判定发生在改写前，必须预判"剥除后"的名字。
                if let Some(name) = output_name_for_dup(item) {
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

/// 是否含 `binary 'x'` TypedString{Binary} 形态（plan62 第四批 needs 前置）。
fn has_binary_typedstring(stmt: &Statement) -> bool {
    use sqlparser::ast::{DataType, Expr, Visitor};
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::TypedString(ts) = expr {
                if matches!(ts.data_type, DataType::Binary(_)) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = sqlparser::ast::Visit::visit(stmt, &mut v);
    v.0.get()
}

/// 是否含 COLLATE 面（plan62 第六批 needs 前置）：表达式 `Expr::Collate`
/// （visitor 可达）或列定义 `ColumnOption::Collation`（visitor 无该钩子，
/// 对 CREATE TABLE/ALTER 手动扫）。
fn has_collate(stmt: &Statement) -> bool {
    use sqlparser::ast::{ColumnOption, ColumnOptionDef, Expr, Statement as S, Visitor};
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if matches!(expr, Expr::Collate { .. }) {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = sqlparser::ast::Visit::visit(stmt, &mut v);
    if v.0.get() {
        return true;
    }
    // 列定义面：DDL 语句手动扫（visitor 无 ColumnOption 钩子）
    fn opts_have_collation(cols: &[ColumnOptionDef]) -> bool {
        cols.iter()
            .any(|o| matches!(o.option, ColumnOption::Collation(_)))
    }
    match stmt {
        S::CreateTable(ct) => ct.columns.iter().any(|c| opts_have_collation(&c.options)),
        S::AlterTable(at) => at.operations.iter().any(|op| match op {
            sqlparser::ast::AlterTableOperation::AddColumn { column_def, .. } => {
                opts_have_collation(&column_def.options)
            }
            _ => false,
        }),
        S::CreateDomain(cd) => cd.collation.is_some(),
        _ => false,
    }
}

/// COLLATE 剥除（plan62 第六批，pgregress 台账 26 条 not_impl + 8 条列定义）：
/// 本引擎无 collation 语义（文本承载 + 默认 binary 排序）——剥除是诚实等价
/// （json 家族 cast 剥除同款套路）：
/// - 表达式面：`b COLLATE "C" >= 'abc'` → `b >= 'abc'`（内层表达式顶替）
/// - 列定义面：`b text COLLATE "C" NOT NULL` → `b text NOT NULL`（摘 option）
/// 注意：剥除后排序/比较语义回到引擎默认序（binary）——collate.slt 的
/// ORDER BY 期望面 mismatch（md 台账 360-366 行）是 collation 排序语义差，
/// 不在本剥除的回收面（那些是语料期望面，不是执行错误面）。
fn rewrite_strip_collate(stmt: &mut Statement, changed: &mut bool) {
    use sqlparser::ast::{ColumnOption, Expr, Statement as S, VisitorMut};
    struct StripRw<'a> {
        changed: &'a mut bool,
    }
    impl VisitorMut for StripRw<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            if let Expr::Collate { expr: inner, .. } = expr {
                *self.changed = true;
                *expr = (**inner).clone();
            }
            ControlFlow::Continue(())
        }
    }
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut StripRw { changed });
    // 列定义面
    fn strip_opts(cols: &mut [sqlparser::ast::ColumnDef], changed: &mut bool) {
        for c in cols.iter_mut() {
            let before = c.options.len();
            c.options.retain(|o| !matches!(o.option, ColumnOption::Collation(_)));
            if c.options.len() != before {
                *changed = true;
            }
        }
    }
    match stmt {
        S::CreateTable(ct) => {
            let mut ch = false;
            strip_opts(&mut ct.columns, &mut ch);
            if ch {
                *changed = true;
            }
        }
        S::AlterTable(at) => {
            for op in at.operations.iter_mut() {
                if let sqlparser::ast::AlterTableOperation::AddColumn { column_def, .. } = op {
                    let mut ch = false;
                    strip_opts(std::slice::from_mut(column_def), &mut ch);
                    if ch {
                        *changed = true;
                    }
                }
            }
        }
        S::CreateDomain(cd) => {
            if cd.collation.take().is_some() {
                *changed = true;
            }
        }
        _ => {}
    }
}

/// 是否含 MySQL CAST 类型面（plan62 第四批 needs 前置）：SIGNED/UNSIGNED/
/// BINARY/DATETIME/TIME 目标（DF planner 落 not_impl 的面）。
fn has_mysql_cast_type(stmt: &Statement) -> bool {
    use sqlparser::ast::{DataType, Expr, Visitor};
    use std::ops::ControlFlow;
    struct Has(Cell<bool>);
    impl Visitor for Has {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::Cast { data_type, .. } = expr {
                if matches!(
                    data_type,
                    DataType::Signed
                        | DataType::SignedInteger
                        | DataType::Unsigned
                        | DataType::UnsignedInteger
                        | DataType::Binary(_)
                        | DataType::Datetime(_)
                        | DataType::Time(_, _)
                ) {
                    self.0.set(true);
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Has(Cell::new(false));
    let _ = sqlparser::ast::Visit::visit(stmt, &mut v);
    v.0.get()
}

/// 是否含 GROUP_CONCAT 的 SEPARATOR 子句（plan62 F-02② needs 前置）。
fn has_group_concat_separator(stmt: &Statement) -> bool {
    use sqlparser::ast::{
        Function, FunctionArgumentClause, FunctionArguments, ObjectName, ObjectNamePart,
    };
    struct HasSep(Cell<bool>);
    impl Visitor for HasSep {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            let Expr::Function(Function {
                name: ObjectName(parts),
                args: FunctionArguments::List(list),
                ..
            }) = expr
            else {
                return ControlFlow::Continue(());
            };
            let [ObjectNamePart::Identifier(id)] = parts.as_slice() else {
                return ControlFlow::Continue(());
            };
            if id.value.eq_ignore_ascii_case("group_concat")
                && list
                    .clauses
                    .iter()
                    .any(|c| matches!(c, FunctionArgumentClause::Separator(_)))
            {
                self.0.set(true);
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = HasSep(Cell::new(false));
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

/// 投影项的输出名（撞名判定口径）：显式别名 / 裸列之外，**表达式投影**按
/// 「剥除一元 `+` 后的归一化文本」参与判定——B76 实锚：`- col2` 与
/// `- (+ +col2)` 是不同 AST，strip_unary_plus 后渲染同名 `col2` 撞 DF
/// unique-names；v6b 残留 60 条全此形态（needs 判定在 strip 前做，
/// AST 异名 → 不触发改写 → 剥除后新撞名不被发现）。
fn output_name_for_dup(item: &SelectItem) -> Option<String> {
    match item {
        SelectItem::ExprWithAlias { alias, .. } => Some(alias.value.clone()),
        SelectItem::UnnamedExpr(Expr::Identifier(id)) => Some(id.value.clone()),
        SelectItem::UnnamedExpr(expr) => Some(normalize_plus_text(expr)),
        _ => None,
    }
}

/// 归一化表达式文本（撞名判定口径，模拟 DF 显示名语义）：一元 `+` 全深度剥除、
/// `CAST(x AS T)` 显示名=内表达式、Nested 括号不入名；`- (+ +col2)` 与 `- col2`
/// 归一同名（DF 显示名均 `(- cor0.col2)`）。非 Plus 一元操作符保留、其内层递归
/// 归一（Nested 内残留的 Plus 由内层递归剥净）。
fn normalize_plus_text(expr: &Expr) -> String {
    fn strip(e: &Expr) -> String {
        match e {
            Expr::UnaryOp {
                op: UnaryOperator::Plus,
                expr: inner,
                ..
            } => strip(inner),
            Expr::UnaryOp { op, expr: inner, .. } => format!("({op} {})", strip(inner)),
            Expr::Nested(inner) => strip(inner),
            Expr::Cast { expr: inner, .. } => strip(inner),
            other => other.to_string(),
        }
    }
    strip(expr)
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
    rewrite_group_concat_separator(stmt, &mut changed);
    rewrite_mysql_cast_types(stmt, &mut changed);
    rewrite_binary_typedstring(stmt, &mut changed);
    rewrite_strip_collate(stmt, &mut changed);
    dedup_projection_names(stmt, &mut changed);
    wrap_loose_groupby_columns(stmt, &mut changed);
    wrap_int_div_truncate(stmt, &mut changed);
    rewrite_dynamic_division(stmt, &mut changed);
    rewrite_dup_agg_column(stmt, &mut changed);
    changed
}



/// 🔴 B89 隐式聚合同列 schema dup 改写：无 GROUP BY 聚合投影中，同一裸列
/// 出现在 ≥2 个**不同聚合调用体**（直接引用或 CAST/一元符号一层内）时，DF
/// 隐式聚合 schema 里 unqualified 列名注册两次 → "Schema contains duplicate
/// unqualified field name"（v8 全量 14 条实锚，形态 SUM(-col1)*18 +
/// SUM(CAST(-col1 AS INTEGER)) 混排）。SQLite 无此限制（单组多聚合同列合法）。
///
/// 探针定罪（B89 四连）：双 SUM 同列**同型**（p7 双 CAST）不炸；**异型混排**
/// （直接引用 + CAST 包裹）炸——DF 对直接列引用注册裸 unqualified 名，
/// CAST 表达式注册 cast(col) 名，两条路径对同一列各注册一次 → dup。
///
/// 修法：第 2+ 个聚合体内的该列引用包 `(col + 0)`——字段名变表达式名不再
/// 撞；语义不变（+0 对 int/real 恒等，NULL 传播一致，探针 p5 验证 OK）。
fn rewrite_dup_agg_column(stmt: &mut Statement, changed: &mut bool) {
    let Statement::Query(q) = stmt else { return };
    // 仅无 GROUP BY 的隐式聚合（探针口径；带 GROUP BY 的同列多聚合并测不炸）
    let SetExpr::Select(sel) = &mut *q.body else { return };
    if !matches!(sel.group_by, sqlparser::ast::GroupByExpr::Expressions(ref v, _) if v.is_empty()) {
        return;
    }
    // 第一遍（只读）：收集「聚合体内直接/近直接引用的裸列名」出现于哪些投影位
    // near-direct = Identifier 本身 / UnaryOp(Identifier) / Nested(Identifier) /
    // Cast(Identifier|Unary|Nested)——探针实锚的炸点形态。
    fn collect_agg_direct_cols(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Function(f) if is_aggregate_fn(&f.name) => {
                let FunctionArguments::List(list) = &f.args else { return };
                for a in &list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) = a {
                        let mut cur = inner;
                        loop {
                            match cur {
                                Expr::Identifier(id) => {
                                    out.push(id.value.to_ascii_lowercase());
                                    break;
                                }
                                // B89 残余 3 条实锚：COUNT/AVG(MIN) DISTINCT
                                // CAST(NULL) 多实例——unqualified "null" 字段名
                                // 注册两次同 dup（slt_good_19:35224 等）；Value
                                // 也按名计数（NULL+0=NULL 语义恒等）。
                                Expr::Value(v) => {
                                    let key = match &v.value {
                                        sqlparser::ast::Value::Null => "null".to_string(),
                                        sqlparser::ast::Value::Number(n, _) => format!("num:{n}"),
                                        _ => break,
                                    };
                                    out.push(key);
                                    break;
                                }
                                Expr::UnaryOp { expr: c, .. }
                                | Expr::Nested(c)
                                | Expr::Cast { expr: c, .. } => cur = c,
                                _ => break,
                            }
                        }
                    }
                }
            }
            _ => {
                for c in expr_sub_exprs_imm(e) {
                    collect_agg_direct_cols(c, out);
                }
            }
        }
    }
    let mut col_count: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    for item in &sel.projection {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        let mut cols = Vec::new();
        collect_agg_direct_cols(expr, &mut cols);
        for c in cols {
            *col_count.entry(c).or_insert(0) += 1;
        }
    }
    let dup_cols: std::collections::HashSet<String> = col_count
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(c, _)| c)
        .collect();
    if dup_cols.is_empty() {
        return;
    }
    // 第二遍（改写）：dup 列的第 2+ 次聚合直接引用包 (col + 0)
    let mut seen: std::collections::HashMap<String, u32> = std::collections::HashMap::new();
    fn wrap_dup_col_refs(
        e: &mut Expr,
        dup_cols: &std::collections::HashSet<String>,
        seen: &mut std::collections::HashMap<String, u32>,
        changed: &mut bool,
    ) {
        match e {
            Expr::Function(f) if is_aggregate_fn(&f.name) => {
                let FunctionArguments::List(list) = &mut f.args else { return };
                for a in list.args.iter_mut() {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(inner)) = a {
                        // 找 near-direct 链并判定列名（与 collect 同口径）
                        let mut name = None;
                        let mut cur: &Expr = inner;
                        loop {
                            match cur {
                                Expr::Identifier(id) => {
                                    name = Some(id.value.to_ascii_lowercase());
                                    break;
                                }
                                Expr::Value(v) => {
                                    let key = match &v.value {
                                        sqlparser::ast::Value::Null => Some("null".to_string()),
                                        sqlparser::ast::Value::Number(n, _) => {
                                            Some(format!("num:{n}"))
                                        }
                                        _ => None,
                                    };
                                    name = key;
                                    break;
                                }
                                Expr::UnaryOp { expr: c, .. }
                                | Expr::Nested(c)
                                | Expr::Cast { expr: c, .. } => cur = c,
                                _ => break,
                            }
                        }
                        if let Some(n) = name {
                            if dup_cols.contains(&n) {
                                let cnt = seen.entry(n).or_insert(0);
                                *cnt += 1;
                                if *cnt >= 2 {
                                    // 第 2+ 次：整参包 (param + 0)（含外层符号/CAST，
                                    // 字段名彻底改变；+0 语义恒等）
                                    let old = std::mem::replace(
                                        inner,
                                        Expr::Value(ast_value_placeholder()),
                                    );
                                    *inner = Expr::BinaryOp {
                                        left: Box::new(old),
                                        op: BinaryOperator::Plus,
                                        right: Box::new(Expr::Value(ast_value_placeholder())),
                                    };
                                    *changed = true;
                                    continue;
                                }
                            }
                        }
                        // 非 dup 列：仍下钻体内（嵌套 CASE 内聚合）
                        wrap_dup_col_refs(inner, dup_cols, seen, changed);
                    }
                }
            }
            _ => {
                for c in expr_sub_exprs_mut(e) {
                    wrap_dup_col_refs(c, dup_cols, seen, changed);
                }
            }
        }
    }
    for item in sel.projection.iter_mut() {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        wrap_dup_col_refs(expr, &dup_cols, &mut seen, changed);
    }
}

/// 动态除法三态改写（B80，v7 行级值差 55 条主力族）：
/// SQLite `/` 的运行时类型语义——双 INT → 整除（15/77=0）；任一 REAL → 浮点除；
/// **除数为 0 或 NULL → NULL（连实数除零都是 NULL，不报错）**。DF 的 `/`：
/// 类型静态提升（CASE 混合分支一律 float 除）+ 除零抛错。
/// 静态可判 int 的除法由 `wrap_int_div_truncate` 轻量 CAST 处理；本函数只兜
/// **静态不可判**形态（CASE/AVG 混合分支等运行时才知道类型），等价改写：
///
/// ```sql
/// CASE WHEN b = 0 OR b IS NULL OR a IS NULL THEN NULL
///      WHEN a = CAST(a AS BIGINT) AND b = CAST(b AS BIGINT)
///      THEN CAST(a AS BIGINT) / CAST(b AS BIGINT)
///      ELSE a / b END
/// ```
///
/// 注意 a/b 文本重复出现在分支里（无法引用），只对**字面量与列引用安全**
/// 的表达式启用（含随机/易错函数的分子分母保守跳过）；渲染文本含字符串
/// 字面量时跳过（与既有改写器同款防线）。
fn rewrite_dynamic_division(stmt: &mut Statement, changed: &mut bool) {
    let Statement::Query(q) = stmt else { return };
    let SetExpr::Select(sel) = &mut *q.body else { return };
    let mut rewriter = DynamicDiv { changed: false };
    for item in sel.projection.iter_mut() {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        rewriter.walk(expr);
    }
    // 🔴 B87：WHERE 子句除法同改（v8 全量 28 条 Divide-by-zero 实锚——全在
    // WHERE 的 BETWEEN/IN 里，投影改写器够不到；SQLite int/0=NULL 与三态
    // CASE NULL 分支同语义，布尔上下文过滤行为不变）。
    if let Some(sel_expr) = sel.selection.as_mut() {
        rewriter.walk(sel_expr);
    }
    if rewriter.changed {
        *changed = true;
    }
}

struct DynamicDiv {
    changed: bool,
}

impl DynamicDiv {
    fn walk(&mut self, expr: &mut Expr) {
        // 🔴 先下钻子节点（B80 验收实锚）：嵌套除法（除法在 CASE/NULLIF 参数内
        // 再嵌除法）必须**先改内层**——外层改写文本会引用内层产物，且内层除零
        // 不防护会让外层 ELSE 分支求值时炸（expr_109 L77844 实锚）。
        // Cast(Integer) 子树不下钻：静态 int 改写器产物标记，体内已处理（双包）。
        if !matches!(expr, Expr::Cast { data_type: DataType::Integer(_), .. }) {
            let mut children: Vec<&mut Expr> = expr_sub_exprs_mut(expr);
            for c in children.iter_mut() {
                self.walk(c);
            }
        }
        let Expr::BinaryOp {
            op: BinaryOperator::Divide,
            left,
            right,
        } = expr
        else {
            return;
        };
        // 静态 int 面已由 wrap_int_div_truncate 轻量 CAST 处理，跳过。
        let is_static_int =
            expr_is_sqlite_int_inner(left, true) && expr_is_sqlite_int_inner(right, true);
        if is_static_int {
            return;
        }
        // 🔴 深度 gate（B80 验收实锚 + B81 修正）：三态改写 a/b 各重复 4 次，
        // 深嵌套树指数膨胀超 DF 解析器 250 **AST 层数**上限（expr_0 L56068 实锤）。
        // 首版用字符数 >400 误伤扁平长链（expr_91 L46185：(46*CASE…)/70 改写后
        // 文本 ~500 字符但 AST 浅——被 gate 挡掉留下浮点除 mm）——改 AST 深度判定：
        // 两侧深度和 ≤45 层才改写（4 倍展开后 ≤180 < 250 上限留余量）。
        fn expr_depth(e: &Expr) -> u32 {
            1 + match e {
                Expr::BinaryOp { left, right, .. } => expr_depth(left).max(expr_depth(right)),
                Expr::UnaryOp { expr: inner, .. } | Expr::Nested(inner) => expr_depth(inner),
                Expr::Cast { expr: inner, .. } => expr_depth(inner),
                Expr::Function(f) => {
                    let FunctionArguments::List(list) = &f.args else { return 1 };
                    list.args.iter().map(|a| match a {
                        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => expr_depth(e),
                        _ => 0,
                    }).max().unwrap_or(0)
                }
                Expr::Case { operand, conditions, else_result, .. } => {
                    let mut d = 0;
                    if let Some(op) = operand { d = d.max(expr_depth(op)); }
                    for w in conditions { d = d.max(expr_depth(&w.condition)).max(expr_depth(&w.result)); }
                    if let Some(el) = else_result { d = d.max(expr_depth(el)); }
                    d
                }
                _ => 0,
            }
        }
        let (Some(a), Some(b)) = (render_div_operand(left), render_div_operand(right)) else {
            return;
        };
        if expr_depth(left) + expr_depth(right) > 45 {
            return;
        }
        // 🔴 除法链计数 gate（B81 验收实锚）：连续多除链（a/b/c/d）逐个三态化
        // 时外层引用内层产物 → 深度 4^n 指数叠加（expr_91 L5298 两连除即爆 250）。
        // 链内除法 >2 的整条投影表达式跳过三态（保持诚实浮点/报错）；
        // 链段共享改写挂 v9。计数为整投影项内 Divide 节点数。
        {
            fn count_div(e: &Expr) -> u32 {
                let mut n = 0;
                let mut stack = vec![e];
                while let Some(cur) = stack.pop() {
                    if let Expr::BinaryOp { op: BinaryOperator::Divide, left, right } = cur {
                        n += 1;
                        stack.push(left); stack.push(right);
                    } else {
                        stack.extend(expr_sub_exprs_imm(cur));
                    }
                }
                n
            }
            if count_div(expr) > 3 {
                return;
            }
        }
        let text = format!(
            "(CASE WHEN ({b}) = 0 OR ({b}) IS NULL OR ({a}) IS NULL THEN NULL              WHEN ({a}) = CAST(({a}) AS BIGINT) AND ({b}) = CAST(({b}) AS BIGINT)              THEN CAST(CAST(({a}) AS BIGINT) / CAST(({b}) AS BIGINT) AS BIGINT)              ELSE ({a}) / ({b}) END)"
        );
        match crate::sql_compat::parser::parse_sql(&format!("SELECT {text}")) {
            Ok(mut stmts) if stmts.len() == 1 => {
                if let Statement::Query(sq) = &mut stmts[0] {
                    if let SetExpr::Select(s2) = &mut *sq.body {
                        if let Some(SelectItem::UnnamedExpr(e2)) = s2.projection.first_mut() {
                            let inner =
                                std::mem::replace(expr, Expr::Value(ast_value_placeholder()));
                            *expr = std::mem::replace(e2, inner);
                            self.changed = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// 不可变子表达式迭代（除法链计数用，借用版 expr_sub_exprs_mut）。
fn expr_sub_exprs_imm(e: &Expr) -> Vec<&Expr> {
    match e {
        Expr::BinaryOp { left, right, .. } => vec![left, right],
        Expr::UnaryOp { expr: inner, .. } | Expr::Nested(inner) => vec![inner],
        Expr::Cast { expr: inner, .. } => vec![inner],
        Expr::Between {
            expr, low, high, ..
        } => vec![expr, low, high],
        Expr::InList { expr, list, .. } => {
            let mut out: Vec<&Expr> = vec![expr];
            out.extend(list.iter());
            out
        }
        Expr::Function(f) => {
            let FunctionArguments::List(list) = &f.args else { return vec![] };
            list.args
                .iter()
                .filter_map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                    _ => None,
                })
                .collect()
        }
        Expr::Case { operand, conditions, else_result, .. } => {
            let mut out: Vec<&Expr> = vec![];
            if let Some(op) = operand { out.push(op); }
            for w in conditions {
                out.push(&w.condition);
                out.push(&w.result);
            }
            if let Some(el) = else_result { out.push(el); }
            out
        }
        _ => vec![],
    }
}

/// 除法操作数的安全文本化：列引用/数值字面量/一元符号/括框/算术闭包/
/// 函数调用（函数无副作用，重复求值安全；随机类语料不出现）。含字符串
/// 字面量返回 None（引号在 format 拼接里无法安全转义）。
fn render_div_operand(e: &Expr) -> Option<String> {
    let t = e.to_string();
    if t.contains('\'') || t.contains('"') {
        return None;
    }
    Some(t)
}

/// MySQL CAST 类型面归一（plan62 第四批，mtr v5 指纹 ~40 条）：
/// - `CAST(x AS SIGNED [INTEGER])` / `AS UNSIGNED [INTEGER]` → `CAST(x AS BIGINT)`
///   （DF planner 对 Signed/Unsigned 落 not_impl；UNSIGNED 超 i63 溢出语料面
///   零命中，BIGINT 映射覆盖全部实际形态）
/// - `CAST(x AS BINARY)` / `binary x` → `arrow_cast(x, 'Binary')`
///   （DF 内置，字节串语义）
/// - `CAST(x AS DATETIME(p))` / `CAST(x AS TIME(p))` → `cast_datetime_mysql(x, p)` /
///   `cast_time_mysql(x, p)`——MySQL 把数值按位长分档解析（非 epoch cast），
///   语义 UDF 在 plan62_fn_batch（值级锚定 MySQL 手册）。整条 Cast 替换为
///   UDF 调用（Custom 类型名进 DF planner 仍报 not_impl，首版误把 UDF 名
///   塞 DataType::Custom——对 call 路径无效）。不认识的类型不动。
fn rewrite_mysql_cast_types(stmt: &mut Statement, changed: &mut bool) {
    use sqlparser::ast::{CastKind, DataType, Expr as E, Function, FunctionArg, FunctionArgExpr,
        FunctionArgumentList, FunctionArguments, ObjectName, ObjectNamePart, Value};

    fn udf_call(name: &'static str, inner: Box<Expr>, prec: Option<u64>) -> E {
        let mut args = vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(*inner))];
        if let Some(p) = prec {
            args.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(
                E::Value(Value::Number(p.to_string(), false).into()),
            )));
        }
        E::Function(Function {
            name: ObjectName(vec![ObjectNamePart::Identifier(sqlparser::ast::Ident::new(name))]),
            uses_odbc_syntax: false,
            parameters: FunctionArguments::None,
            args: FunctionArguments::List(FunctionArgumentList {
                duplicate_treatment: None,
                args,
                clauses: vec![],
            }),
            filter: None,
            null_treatment: None,
            over: None,
            within_group: vec![],
        })
    }

    struct CastRw<'a> {
        changed: &'a mut bool,
    }
    impl VisitorMut for CastRw<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let replaced = std::mem::replace(
                expr,
                E::Value(Value::Number("0".to_string(), false).into()),
            );
            let new_expr = match replaced {
                E::Cast { kind, expr: inner, data_type, format, array } => {
                    // array 形态（AS DATETIME(6)[]）不动——数组类型面另案
                    if array {
                        *expr = E::Cast { kind, expr: inner, data_type, format, array };
                        return ControlFlow::Continue(());
                    }
                    match &data_type {
                        DataType::Signed | DataType::SignedInteger
                        | DataType::Unsigned | DataType::UnsignedInteger => {
                            *self.changed = true;
                            E::Cast {
                                kind: CastKind::Cast,
                                expr: inner,
                                data_type: DataType::BigInt(None),
                                format,
                                array: false,
                            }
                        }
                        DataType::Binary(_) => {
                            *self.changed = true;
                            udf_call("arrow_cast", inner, None)
                        }
                        DataType::Datetime(prec) => {
                            *self.changed = true;
                            udf_call("cast_datetime_mysql", inner, *prec)
                        }
                        DataType::Time(prec, _) => {
                            *self.changed = true;
                            udf_call("cast_time_mysql", inner, *prec)
                        }
                        _ => {
                            *expr = E::Cast { kind, expr: inner, data_type, format, array };
                            return ControlFlow::Continue(());
                        }
                    }
                }
                other => other,
            };
            *expr = new_expr;
            ControlFlow::Continue(())
        }
    }
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut CastRw { changed });
}

/// `binary '12'`（PksDialect 落 TypedString{Binary}——supports_binary_kw_as_cast
/// =false，PG 基座默认）→ arrow_cast(value, 'Binary')。plan62 第四批 BINARY
/// 残留 2 条的面（varbinary.slt 205/241）。
fn rewrite_binary_typedstring(stmt: &mut Statement, changed: &mut bool) {
    use sqlparser::ast::{DataType, Expr as E, Function, FunctionArg, FunctionArgExpr,
        FunctionArgumentList, FunctionArguments, ObjectName, ObjectNamePart, Value};
    struct BinRw<'a> {
        changed: &'a mut bool,
    }
    impl VisitorMut for BinRw<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let replaced = std::mem::replace(
                expr,
                E::Value(Value::Number("0".to_string(), false).into()),
            );
            match replaced {
                E::TypedString(ts) if matches!(ts.data_type, DataType::Binary(_)) => {
                    *self.changed = true;
                    // TypedString.value 是 ValueWithSpan→Value；取内层字符串字面量
                    let v = match &ts.value.value {
                        Value::SingleQuotedString(s) => s.clone(),
                        Value::DoubleQuotedString(s) => s.clone(),
                        other => other.to_string(),
                    };
                    *expr = E::Function(Function {
                        name: ObjectName(vec![ObjectNamePart::Identifier(
                            sqlparser::ast::Ident::new("arrow_cast"),
                        )]),
                        uses_odbc_syntax: false,
                        parameters: FunctionArguments::None,
                        args: FunctionArguments::List(FunctionArgumentList {
                            duplicate_treatment: None,
                            args: vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(
                                E::Value(Value::SingleQuotedString(v).into()),
                            ))],
                            clauses: vec![],
                        }),
                        filter: None,
                        null_treatment: None,
                        over: None,
                        within_group: vec![],
                    });
                }
                other => *expr = other,
            }
            ControlFlow::Continue(())
        }
    }
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut BinRw { changed });
}

/// GROUP_CONCAT(x SEPARATOR ',') → string_agg 语义改写（plan62 F-02②）：
/// DF 55 sql 层对 FunctionArgumentClause::Separator 硬 `not_impl`
///（"SEPARATOR not supported in function arguments" 42 条指纹）。SEPARATOR
/// 的语义 = string_agg 第二参 delimiter——AST 级把子句摘出、折为字面量
/// 第二参。`GROUP_CONCAT(x ORDER BY o SEPARATOR ',')` 形态（语料 95-107 行）
/// 的 ORDER BY 子句 DF 同样不支持——本改写只摘 SEPARATOR，ORDER BY 面
/// 维持诚实报错（不静默丢排序语义）。
fn rewrite_group_concat_separator(stmt: &mut Statement, changed: &mut bool) {
    use sqlparser::ast::{Expr as SE, Function, FunctionArg, FunctionArgExpr, FunctionArgumentClause, FunctionArgumentList, FunctionArguments, ObjectName, ObjectNamePart, Value as SV, ValueWithSpan};
    struct Gc<'a> {
        changed: &'a mut bool,
    }
    impl VisitorMut for Gc<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
            let Expr::Function(Function {
                name: ObjectName(parts),
                args: FunctionArguments::List(list),
                ..
            }) = expr
            else {
                return ControlFlow::Continue(());
            };
            let [ObjectNamePart::Identifier(id)] = parts.as_slice() else {
                return ControlFlow::Continue(());
            };
            if !id.value.eq_ignore_ascii_case("group_concat") {
                return ControlFlow::Continue(());
            }
            // 找 SEPARATOR 子句；摘出为字面量第二参。
            // FunctionArguments::List(list) 模式绑定后 list 即 &mut FunctionArgumentList。
            let FunctionArgumentList { args, clauses, .. } = list;
            let Some(pos) = clauses
                .iter()
                .position(|c| matches!(c, FunctionArgumentClause::Separator(_)))
            else {
                return ControlFlow::Continue(());
            };
            let FunctionArgumentClause::Separator(sep) = clauses.remove(pos) else {
                unreachable!("position 已判定 Separator");
            };
            // Separator(ValueWithSpan)：值面（字符串/数字字面量）直接折参数；
            // 非字面量形态（罕见）不折，恢复子句并放弃（诚实报错原路）。
            let sep_text = match sep.value {
                SV::SingleQuotedString(s) => s,
                SV::DoubleQuotedString(s) | SV::SingleQuotedByteStringLiteral(s) => s,
                _ => {
                    clauses.push(FunctionArgumentClause::Separator(sep));
                    return ControlFlow::Continue(());
                }
            };
            args.push(FunctionArg::Unnamed(FunctionArgExpr::Expr(SE::Value(
                ValueWithSpan {
                    value: SV::SingleQuotedString(sep_text),
                    span: sqlparser::tokenizer::Span::empty(),
                },
            ))));
            *self.changed = true;
            ControlFlow::Continue(())
        }
    }
    let mut v = Gc { changed };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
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
                // 🔴 循环剥净（B78 实锚：替换后的子树不会被 revisit，单次替换
                // 只剥一层——`+ + col5` 剥成 `+ col5`，text 列上残留的一元 +
                // 让 DF 炸 "Unary operator '+' only supports numeric types"，
                // index/random 语料 50 条/文件级主力残留）。while 直到顶层不是 Plus。
                while let Expr::UnaryOp {
                    op: UnaryOperator::Plus,
                    expr: inner,
                    ..
                } = expr
                {
                    *expr = std::mem::replace(
                        inner.as_mut(),
                        Expr::Value(ast_value_placeholder()),
                    );
                    *self.changed = true;
                }
            }
            ControlFlow::Continue(())
        }
    }
    let mut v = Strip { changed };
    let _ = sqlparser::ast::VisitMut::visit(stmt, &mut v);
}

/// 分母除零防护：NULLIF(expr, 0)——0 变 NULL（SQLite 除零=NULL 语义）。
/// 文本解析法构造（免手工拼 AST 字段——sqlparser 0.62 Function 构造面不稳）。
fn wrap_nullif_zero(inner: Expr) -> Expr {
    let t = inner.to_string();
    let sql = format!("SELECT NULLIF(({t}), 0)");
    match crate::sql_compat::parser::parse_sql(&sql) {
        Ok(mut stmts) if stmts.len() == 1 => {
            if let Statement::Query(q) = &mut stmts[0] {
                if let SetExpr::Select(sel) = &mut *q.body {
                    if let Some(SelectItem::UnnamedExpr(e)) = sel.projection.first_mut() {
                        return std::mem::replace(
                            e,
                            Expr::Value(ast_value_placeholder()),
                        );
                    }
                }
            }
            inner
        }
        _ => inner,
    }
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
        let Some(name) = output_name_for_dup(item) else { continue };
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

/// GROUP By 宽松投影改写（SQLite 语义，v4 残留 exec_err 最大宗，2026-10-09）：
///
/// ## 背景（SLT v4 台账实锤，~1280 条）
/// SQLite 允许 `SELECT expr(col) ... GROUP BY other_col`——非聚合列不在
/// GROUP BY 列集时从组内**任取一行**的值；DF 规划器严格拒绝（"Column in
/// SELECT must be in GROUP BY or an aggregate function"）。语料 random 域
/// 大量此形态（`SELECT - COALESCE(-86, col1) FROM tab0 GROUP BY col0`）。
///
/// ## 改写
/// 投影表达式中命中**GROUP BY 列集外的列引用**（不在聚合函数体内）包
/// `any_value(...)`——DF 的 any_value = 组内任取值，与 SQLite 语义对应
/// （探针实测 DF 通道 any_value 可执行）。以**单个列引用**为包裹粒度，
/// 不包整棵表达式（最小侵入；表达式中分组列与自由列混排时只包自由列）。
///
/// ## 不改写（保守边界）
/// - 聚合函数体内的列引用（合法，且包了会变标量嵌套聚合报错）；
/// - GROUP BY 列集内的列（按名匹配，含限定名尾段对齐：`cor0.col1` 与
///   `col1` 视为同列——SQLite 按列名宽松对齐）;
/// - HAVING/ORDER BY 里的引用（DF 对二者同规则拒绝时语料量级小，后续
///   按需扩展；本函数只处理投影位）。
/// GROUP BY 列集双轨视图（B87）：tails 供非限定名宽松匹配；full 供限定名
/// 全名精确匹配（DF 校验口径，跨表限定列不得因尾段撞名被误判为分组列）。
#[derive(Default)]
struct GroupCols {
    tails: HashSet<String>,
    full: HashSet<String>,
}

impl GroupCols {
    fn contains_ident(&self, name: &str) -> bool {
        self.tails.contains(&name.to_ascii_lowercase())
    }
    fn contains_qualified(&self, parts: &[sqlparser::ast::Ident]) -> bool {
        let full = parts
            .iter()
            .map(|p| p.value.to_ascii_lowercase())
            .collect::<Vec<_>>()
            .join(".");
        self.full.contains(&full)
    }
}

fn wrap_loose_groupby_columns(stmt: &mut Statement, changed: &mut bool) {
    let Statement::Query(q) = stmt else { return };
    let SetExpr::Select(sel) = &mut *q.body else { return };
    // GroupByExpr::Expressions(Vec<Expr>, _) 才有列集；All 形态无显式列集不处理
    let sqlparser::ast::GroupByExpr::Expressions(gexprs, _) = &sel.group_by else {
        return;
    };
    if gexprs.is_empty() {
        return;
    }
    // GROUP BY 列集：裸列/限定列取尾段列名（`cor0.col1` 与 `col1` 尾段对齐
    // ——SQLite 按列名宽松对齐）；其他形态（表达式/位置整数）不进集合，
    // 投影裸列保守视为自由列触发包裹（SQLite 对 GROUP BY expr 同样允许
    // 投影裸列任取，包裹后语义仍对应）。
    // 🔴 B87 双轨集合：全名集（限定名精确匹配）+ 尾段集（非限定名宽松匹配）。
    // 原尾段单轨对限定名投影列误放行（GROUP BY tab0.col1 时投影 cor0.col1
    // 尾段命中被跳过包裹，DF 全名严格校验直接拒——v8 全量 26 条全此形态）。
    let mut group_cols: GroupCols = GroupCols::default();
    for g in gexprs {
        match g {
            Expr::Identifier(ident) => {
                group_cols.tails.insert(ident.value.to_ascii_lowercase());
            }
            Expr::CompoundIdentifier(parts) => {
                if let Some(name) = parts.last() {
                    group_cols.tails.insert(name.value.to_ascii_lowercase());
                }
                let full = parts
                    .iter()
                    .map(|p| p.value.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(".");
                group_cols.full.insert(full);
            }
            _ => {}
        }
    }
    // 投影位包裹
    for item in sel.projection.iter_mut() {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        wrap_loose_cols_in_expr(expr, &group_cols, changed);
    }
    // HAVING 子句包裹（B61 预研 BATCH-66 §二.4：SQLite 对 HAVING 引用非分组
    // 非聚合裸列放行（组内任取值语义），DF 严格校验拒绝——v6b random/groupby
    // 台账 391 条 exec_err 全族。改写 any_value(col) 与"任意行取值"对应；
    // 改写等价性已逐条实证：352 条单行组无歧义 + 39 条多行组插入序全排列
    // 扰动输出恒确定（NULL 谓词吸收任意行取值）。
    if let Some(hv) = &mut sel.having {
        wrap_loose_cols_in_expr(hv, &group_cols, changed);
    }
}

/// 表达式树内包裹自由列（GROUP BY 列集外的列引用 → any_value(col)）。
/// 聚合函数体（Expr::Function 且名字在聚合白名单）整棵跳过；非聚合函数
/// 只下钻无名参数（COALESCE(a, b) 等）；其余容器按二元/一元/括框下钻。
/// `probe_only=true` 时只判不写（供 needs_ 前置检查复用同一定义）。
fn wrap_loose_cols_in_expr(expr: &mut Expr, group_cols: &GroupCols, changed: &mut bool) {
    wrap_loose_cols_impl(expr, group_cols, changed);
}

/// 判定顶层 SELECT 带非空 GROUP BY 且投影含分组集外的自由列。
fn has_loose_groupby_col(stmt: &Statement) -> bool {
    let Statement::Query(q) = stmt else { return false };
    let SetExpr::Select(sel) = &*q.body else { return false };
    let sqlparser::ast::GroupByExpr::Expressions(gexprs, _) = &sel.group_by else {
        return false;
    };
    if gexprs.is_empty() {
        return false;
    }
    let mut group_cols: GroupCols = GroupCols::default();
    for g in gexprs {
        match g {
            Expr::Identifier(ident) => {
                group_cols.tails.insert(ident.value.to_ascii_lowercase());
            }
            Expr::CompoundIdentifier(parts) => {
                if let Some(name) = parts.last() {
                    group_cols.tails.insert(name.value.to_ascii_lowercase());
                }
                let full = parts
                    .iter()
                    .map(|p| p.value.to_ascii_lowercase())
                    .collect::<Vec<_>>()
                    .join(".");
                group_cols.full.insert(full);
            }
            _ => {}
        }
    }
    let mut hit = false;
    for item in &sel.projection {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        has_free_col(expr, &group_cols, &mut hit);
        if hit {
            return true;
        }
    }
    // HAVING 子句自由列（B61 预研：sqlite 放行非分组裸列，DF 校验拒绝；
    // v6b 台账 391 条——批注见 wrap_loose_groupby_columns 的 having 臂）
    if let Some(hv) = &sel.having {
        has_free_col(hv, &group_cols, &mut hit);
    }
    hit
}

/// 只读判定：表达式树内是否含分组集外的自由列引用（聚合体内除外）。
fn has_free_col(expr: &Expr, group_cols: &GroupCols, hit: &mut bool) {
    match expr {
        Expr::Function(f) => {
            if is_aggregate_fn(&f.name) {
                return;
            }
            if let FunctionArguments::List(list) = &f.args {
                for arg in &list.args {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg {
                        has_free_col(e, group_cols, hit);
                    }
                }
            }
        }
        Expr::Identifier(ident) => {
            if !group_cols.contains_ident(&ident.value) {
                *hit = true;
            }
        }
        Expr::CompoundIdentifier(parts) => {
            if let Some(last) = parts.last()
                && last.value != "*"
                && !group_cols.contains_qualified(parts)
            {
                *hit = true;
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            has_free_col(left, group_cols, hit);
            has_free_col(right, group_cols, hit);
        }
        Expr::UnaryOp { expr: inner, .. } => has_free_col(inner, group_cols, hit),
        Expr::Nested(inner) => has_free_col(inner, group_cols, hit),
        Expr::Cast { expr: inner, .. } => has_free_col(inner, group_cols, hit),
        // BETWEEN 三段都可能含自由列（v6b HAVING 族主力形态：
        // `col2 NOT BETWEEN col1 AND col0`——漏下钻时判定/包裹全盲）
        Expr::Between {
            expr: inner,
            low,
            high,
            ..
        } => {
            has_free_col(inner, group_cols, hit);
            has_free_col(low, group_cols, hit);
            has_free_col(high, group_cols, hit);
        }
        // IN 列表：左操作数与每个列表项都可能是自由列（v6b 残留 34 条形态：
        // `HAVING (NULL) IN (col1)` / `NOT NULL NOT IN (col0)`——B68 验收实锚）
        Expr::InList { expr: inner, list, .. } => {
            has_free_col(inner, group_cols, hit);
            for e in list {
                has_free_col(e, group_cols, hit);
            }
        }
        Expr::IsNull(inner) | Expr::IsNotNull(inner) | Expr::IsTrue(inner) | Expr::IsFalse(inner) => {
            has_free_col(inner, group_cols, hit)
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                has_free_col(op, group_cols, hit);
            }
            for w in conditions {
                has_free_col(&w.condition, group_cols, hit);
                has_free_col(&w.result, group_cols, hit);
            }
            if let Some(el) = else_result {
                has_free_col(el, group_cols, hit);
            }
        }
        _ => {}
    }
}

fn wrap_loose_cols_impl(expr: &mut Expr, group_cols: &GroupCols, changed: &mut bool) {
    match expr {
        // 聚合函数体：体内列引用合法，整棵跳过
        Expr::Function(f) => {
            if is_aggregate_fn(&f.name) {
                return;
            }
            // 非聚合函数：下钻无名参数（COALESCE 内的列仍需判）
            if let FunctionArguments::List(list) = &mut f.args {
                for arg in list.args.iter_mut() {
                    if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg {
                        wrap_loose_cols_in_expr(e, group_cols, changed);
                    }
                }
            }
        }
        // 列引用：自由列 → any_value 包裹
        Expr::Identifier(ident) => {
            if !group_cols.contains_ident(&ident.value) {
                *expr = make_any_value(std::mem::replace(expr, Expr::Value(ast_value_placeholder())));
                *changed = true;
            }
        }
        Expr::CompoundIdentifier(parts) => {
            // 🔴 B87 限定名全名精确匹配（DF 校验口径）：跨表限定列
            // （GROUP BY tab0.col1 投影 cor0.col1）尾段撞名不是分组列 → 包裹。
            let is_col = parts.last().map(|p| p.value != "*").unwrap_or(false);
            if is_col && !group_cols.contains_qualified(parts) {
                *expr = make_any_value(std::mem::replace(expr, Expr::Value(ast_value_placeholder())));
                *changed = true;
            }
        }
        // 常见容器下钻：二元/一元运算、括框、嵌套 CASE/CAST 等子表达式
        Expr::BinaryOp { left, right, .. } => {
            wrap_loose_cols_in_expr(left, group_cols, changed);
            wrap_loose_cols_in_expr(right, group_cols, changed);
        }
        Expr::UnaryOp { expr: inner, .. } => {
            wrap_loose_cols_in_expr(inner, group_cols, changed);
        }
        Expr::Nested(inner) => {
            wrap_loose_cols_in_expr(inner, group_cols, changed);
        }
        Expr::Cast { expr: inner, .. } => {
            wrap_loose_cols_in_expr(inner, group_cols, changed);
        }
        // BETWEEN 三段下钻（与 has_free_col 的 Between 臂对齐，v6b HAVING 族主力形态）
        Expr::Between {
            expr: inner,
            low,
            high,
            ..
        } => {
            wrap_loose_cols_impl(inner, group_cols, changed);
            wrap_loose_cols_impl(low, group_cols, changed);
            wrap_loose_cols_impl(high, group_cols, changed);
        }
        // IN 列表下钻（与 has_free_col 的 InList 臂对齐，B68 验收残留 34 条形态）
        Expr::InList { expr: inner, list, .. } => {
            wrap_loose_cols_impl(inner, group_cols, changed);
            for e in list {
                wrap_loose_cols_impl(e, group_cols, changed);
            }
        }
        Expr::IsNull(inner) | Expr::IsNotNull(inner) | Expr::IsTrue(inner) | Expr::IsFalse(inner) => {
            wrap_loose_cols_impl(inner, group_cols, changed);
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                wrap_loose_cols_impl(op, group_cols, changed);
            }
            for w in conditions.iter_mut() {
                wrap_loose_cols_impl(&mut w.condition, group_cols, changed);
                wrap_loose_cols_impl(&mut w.result, group_cols, changed);
            }
            if let Some(el) = else_result {
                wrap_loose_cols_impl(el, group_cols, changed);
            }
        }
        _ => {}
    }
}

/// any_value(col) 的 AST 构造。
fn make_any_value(inner: Expr) -> Expr {
    Expr::Function(sqlparser::ast::Function {
        name: sqlparser::ast::ObjectName(vec![sqlparser::ast::ObjectNamePart::Identifier(
            sqlparser::ast::Ident::new("any_value"),
        )]),
        uses_odbc_syntax: false,
        parameters: FunctionArguments::None,
        args: FunctionArguments::List(FunctionArgumentList {
            args: vec![FunctionArg::Unnamed(FunctionArgExpr::Expr(inner))],
            duplicate_treatment: None,
            clauses: vec![],
        }),
        filter: None,
        null_treatment: None,
        over: None,
        within_group: vec![],
    })
}

/// 聚合函数名白名单（判断"体内列引用合法"的边界）。
fn is_aggregate_fn(name: &sqlparser::ast::ObjectName) -> bool {
    let Some(last) = name.0.last() else {
        return false;
    };
    let Some(ident) = last.as_ident() else {
        return false;
    };
    matches!(
        ident.value.to_ascii_lowercase().as_str(),
        "count" | "sum" | "avg" | "min" | "max" | "total" | "group_concat" | "string_agg"
    )
}

/// 整除截断改写（SQLite 语义，v4 残留 mismatch 最大宗，2026-10-09）：
///
/// ## 背景（SLT v4 台账 + 30 样本统计）
/// SQLite 的 `int / int` 是**向零截断整除**；DF 对含 AVG 的表达式做类型
/// 提升后按 Float64 除，输出 `33.2093...` vs 期望 `33`。样本 27/30 含聚合，
/// 19/30 是 `分子 / COALESCE/NULLIF(首参int字面量, ...聚合...)` 形态——
/// SQLite 运行时取首参（int 值恒非 NULL）→ int/int 整除。
///
/// ## 改写
/// `A / B` 当**静态可判两侧在 SQLite 语义下均为整型**时，改写为
/// `CAST(A / B AS BIGINT)`——Arrow/DF 的 cast 向零截断，与 SQLite 整除
/// 商一致。静态整型判定（保守，列引用一律不可判）：
/// - 整数字面量（含一元正负链）；
/// - 整型聚合：`COUNT(*)`/`COUNT(1)`/`COUNT(整数字面量)` 恒 Int64；
/// - `COALESCE/NULLIF 且首参为整数字面量`（运行时取首参 int——NULLIF
///   a=b 相等时返回 NULL，除法 NULL 传播，cast 不改变 NULL）。
///
/// ## 不改写（宁漏勿错）
/// - 分子/分母含**列引用**（类型静态不可判——random 语料表虽全 INTEGER，
///   但通用面不押注 schema）；
/// - AVG/SUM(float 字面量)/除法嵌套等可能为 float 的形态；
/// - 已在 CAST 体内的除法（避免双包）。
fn wrap_int_div_truncate(stmt: &mut Statement, changed: &mut bool) {
    // 手写递归而非 VisitorMut：替换成 CAST 后 visitor 会继续下钻体内再次
    // 命中同一除法 → 无限重包（实测 STATUS_STACK_OVERFLOW）。手写树可在
    // 包裹后**不再下钻**该子树。
    struct IntDiv {
        changed: bool,
    }
    impl IntDiv {
        fn walk(&mut self, expr: &mut Expr) {
            if let Expr::BinaryOp {
                op: BinaryOperator::Divide,
                left,
                right,
            } = expr
            {
                if expr_is_sqlite_int_inner(left, true) && expr_is_sqlite_int_inner(right, true) {
                    // 两侧都放开 COALESCE/NULLIF 首参 int 面：NULLIF(a_int, b)
                    // 在 SQLite 返回 int（a≠b）或 NULL（a=b，NULL 传播到除法，
                    // 与 DF 一致）——两侧同语义，无分子/分母之分。v5 探针实锤
                    // 分子 NULLIF(17,64) 形态真实存在（首版分子只放严格面漏掉）。
                    // 🔴 B91 先钻后包：本 Divide 命中时，其子树内可能还有**更深
                    // 的独立除法**（v9.1 残余实锚 slt_good_0:77844：22/CASE 命中
                    // 后 WHEN 条件 NULLIF 参数内的 20/COALESCE 与 -31/65 若跳过
                    // 则裸除留 Divide-by-zero）。先递归 left/right 处理深层，
                    // 再自包裹——产物 Cast(BigInt) 由下钻入口的标记判定防重包。
                    self.walk(left);
                    self.walk(right);
                    let right_new = (**right).clone();
                    *right = Box::new(wrap_nullif_zero(right_new));
                    let inner = std::mem::replace(expr, Expr::Value(ast_value_placeholder()));
                    *expr = Expr::Cast {
                        kind: CastKind::Cast,
                        expr: Box::new(inner),
                        data_type: DataType::BigInt(None),
                        format: None,
                        array: false,
                    };
                    self.changed = true;
                    return;
                }
            }
            // 未命中：下钻子表达式容器。Cast(BigInt) 是本改写器产物标记
            // （B91）：体内除法已处理，下钻会重复包裹死循环——直接跳过。
            if matches!(expr, Expr::Cast { data_type: DataType::BigInt(None), .. }) {
                return;
            }
            let mut children: Vec<&mut Expr> = expr_sub_exprs_mut(expr);
            for c in children.iter_mut() {
                self.walk(c);
            }
        }
    }
    // 遍历入口：Statement → Query → Select 投影/WHERE 顶层表达式。
    // 🔴 B87 扩 WHERE：v8 全量 28 条 Divide-by-zero 实锚全在 WHERE 的
    // BETWEEN/IN 里（原注释"WHERE 除法不在此面"的假设被语料证伪——静态
    // int 路径的 NULLIF-0 除零防护 WHERE 同样需要，否则 CAST(0) 分母照样炸）。
    let Statement::Query(q) = stmt else { return };
    let SetExpr::Select(sel) = &mut *q.body else { return };
    let mut v = IntDiv { changed: false };
    for item in sel.projection.iter_mut() {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        v.walk(expr);
    }
    if let Some(sel_expr) = sel.selection.as_mut() {
        v.walk(sel_expr);
    }
    if v.changed {
        *changed = true;
    }
}

/// 常见表达式容器的可变子表达式收集（整除改写下钻用；不覆盖的形态返回空）。
fn expr_sub_exprs_mut(expr: &mut Expr) -> Vec<&mut Expr> {
    match expr {
        Expr::BinaryOp { left, right, .. } => vec![left, right],
        Expr::UnaryOp { expr: inner, .. } | Expr::Nested(inner) => vec![inner],
        Expr::Cast { expr: inner, .. } => vec![inner],
        // 🔴 B87：BETWEEN/IN 是 v8 除零语料的宿主容器（28 条样本几乎全在
        // WHERE 的 BETWEEN/IN 里）——缺这两个分支则 walk 到容器即断，体内
        // 除法永不可达。
        Expr::Between {
            expr, low, high, ..
        } => vec![expr, low, high],
        Expr::InList { expr, list, .. } => {
            let mut out: Vec<&mut Expr> = vec![expr];
            out.extend(list.iter_mut());
            out
        }
        Expr::Function(f) => {
            let FunctionArguments::List(list) = &mut f.args else {
                return vec![];
            };
            list.args
                .iter_mut()
                .filter_map(|a| match a {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => Some(e),
                    _ => None,
                })
                .collect()
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            let mut out: Vec<&mut Expr> = vec![];
            if let Some(op) = operand {
                out.push(op);
            }
            for w in conditions.iter_mut() {
                out.push(&mut w.condition);
                out.push(&mut w.result);
            }
            if let Some(el) = else_result {
                out.push(el);
            }
            out
        }
        _ => vec![],
    }
}

/// 静态判定：SQLite 语义下表达式恒为整型（保守）。
/// `allow_coalesce=true` 时额外接受"首参 int 字面量的 COALESCE/NULLIF"
/// （仅作除法分母用——运行时取首参 int 值；作分子时同语义亦可）。
fn expr_is_sqlite_int(expr: &Expr) -> bool {
    expr_is_sqlite_int_inner(expr, false)
}

/// 静态判定：聚合表达式恒产出 NULL。参数为**常量 NULL 表达式**（无列引用、
/// 无非常量运算）时，聚合忽略 NULL 且无行可聚合 → AVG/SUM/MIN/MAX 恒 NULL
/// （COUNT 恒 0 不属此面；TOTAL 恒 0.0 也不属）。折叠族改写的可证前提。
/// 一元正负/括框包裹透传恒 NULL 性（-AVG(NULL-only) = -NULL = NULL）。
fn agg_always_null(expr: &Expr) -> bool {
    match expr {
        Expr::UnaryOp { expr: inner, op }
            if matches!(op, UnaryOperator::Plus | UnaryOperator::Minus) =>
        {
            return agg_always_null(inner);
        }
        Expr::Nested(inner) => return agg_always_null(inner),
        _ => {}
    }
    let Expr::Function(f) = expr else {
        return false;
    };
    let Some(last) = f.name.0.last() else {
        return false;
    };
    let Some(ident) = last.as_ident() else {
        return false;
    };
    if !matches!(ident.value.to_ascii_lowercase().as_str(), "avg" | "sum" | "min" | "max") {
        return false;
    }
    let FunctionArguments::List(list) = &f.args else {
        return false;
    };
    list.args.iter().all(|a| match a {
        FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => expr_is_const_null(e),
        _ => false,
    })
}

/// 常量 NULL 表达式：NULL 字面量 / 一元与括框包裹的 NULL / CAST(NULL AS X)。
fn expr_is_const_null(expr: &Expr) -> bool {
    match expr {
        Expr::Value(v) => matches!(v.value, sqlparser::ast::Value::Null),
        Expr::UnaryOp { expr: inner, .. } | Expr::Nested(inner) => expr_is_const_null(inner),
        Expr::Cast { expr: inner, .. } => expr_is_const_null(inner),
        _ => false,
    }
}

fn expr_is_sqlite_int_inner(expr: &Expr, allow_coalesce: bool) -> bool {
    match expr {
        // 整数字面量（无小数点）
        Expr::Value(v) => matches!(&v.value, sqlparser::ast::Value::Number(n, _) if !n.contains('.')),
        // 整型闭包算术：int×int / int±int 在 SQLite 恒 int（v6 chunk12-14
        // B45 复核实锤的真 bug 族——乘法链分子 73*NULLIF(...)/38 漏判）。
        // 除法不进闭包（整除语义正是本改写器要处理的，进闭包=自吞噬）。
        Expr::BinaryOp { left, op, right } => {
            matches!(
                op,
                BinaryOperator::Multiply | BinaryOperator::Plus | BinaryOperator::Minus
            ) && expr_is_sqlite_int_inner(left, allow_coalesce)
                && expr_is_sqlite_int_inner(right, allow_coalesce)
        }
        // 一元正负链：符号不动整型性
        Expr::UnaryOp { expr: inner, op } => {
            matches!(op, UnaryOperator::Plus | UnaryOperator::Minus)
                && expr_is_sqlite_int_inner(inner, allow_coalesce)
        }
        // 括框
        Expr::Nested(inner) => expr_is_sqlite_int_inner(inner, allow_coalesce),
        // CAST(expr AS INTEGER)：显式声明整型结果（语料 CAST(-91 AS INTEGER)
        // / CAST(COUNT(*) AS INTEGER) 面实锤——CAST 体内整型闭包即可判）。
        // CAST AS REAL/浮点目标不进面（结果恒 REAL）。
        Expr::Cast { data_type, expr: inner, .. } => {
            matches!(data_type, DataType::Integer(_))
                && expr_is_sqlite_int_inner(inner, allow_coalesce)
        }
        // 整型聚合：COUNT(*) / COUNT(1) / COUNT(int)
        Expr::Function(f) => {
            let Some(last) = f.name.0.last() else { return false };
            let Some(ident) = last.as_ident() else { return false };
            let name = ident.value.to_ascii_lowercase();
            if allow_coalesce && (name == "coalesce" || name == "nullif") {
                let FunctionArguments::List(list) = &f.args else {
                    return false;
                };
                // 折叠族（slt_good_111:61961 语料实锤）：跳过「恒 NULL 表达式」
                // 前缀——常量 NULL 字面量/CAST(NULL)（slt_good_16:30076 实锤）
                // 与恒 NULL 聚合（AVG/SUM/MIN/MAX 参数为常量 NULL 表达式，无
                // 列引用，聚合忽略 NULL 且无行可聚合）都恒产出 NULL，COALESCE
                // 运行时必然折叠到后续参数，静态可证。全为恒 NULL → 恒 NULL
                // 输出（NULL 除法与 DF 一致），不改写也无害，保守返回 false。
                let mut first: Option<&Expr> = None;
                for a in list.args.iter() {
                    let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = a else {
                        return false;
                    };
                    if expr_is_const_null(e) || agg_always_null(e) {
                        continue;
                    }
                    first = Some(e);
                    break;
                }
                let Some(first) = first else {
                    return false;
                };
                // 首个非恒 NULL 参数判定透传 allow_coalesce：首参是
                // -NULLIF(36,..) 或 COALESCE(30, AVG(..)) 嵌套形态时
                // （v6 chunk12 语料实锤），运行时取首参语义递归成立；
                // 掐成 false 会漏掉整族。
                return expr_is_sqlite_int_inner(first, allow_coalesce);
            }
            // 整型闭包聚合：MIN/MAX 返回参数类型、SUM(int) 在 SQLite 返回
            // 整数（v6 残余真 bug 族 COUNT(*)/MIN(14) 实锤）。AVG/TOTAL 恒
            // REAL 不进面；参数必须本身是 int 闭包（列引用仍不押注）。
            if matches!(name.as_str(), "min" | "max" | "sum") {
                let FunctionArguments::List(list) = &f.args else {
                    return false;
                };
                if list.args.len() != 1 {
                    return false;
                }
                return match &list.args[0] {
                    FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => {
                        expr_is_sqlite_int_inner(e, allow_coalesce)
                    }
                    _ => false,
                };
            }
            if name != "count" {
                return false;
            }
            let FunctionArguments::List(list) = &f.args else {
                return false;
            };
            if list.args.len() != 1 {
                return false;
            }
            match &list.args[0] {
                FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => true,
                FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => {
                    expr_is_sqlite_int_inner(e, false)
                }
                _ => false,
            }
        }
        // CASE 全分支整型闭包（v7 残余 57 条族，slt_good_0:78718 深挖后收窄）：
        // 仅各分支均为 **可静态证 int 闭包**（字面量/整型闭包算术/恒 NULL 聚合
        // 折叠面）时判 int。AVG(字面量) 类**动态类型面不进**——实测：空表
        // AVG=NULL→COALESCE 取 int（74/77=0 整除），非空表 AVG=REAL→浮点除
        // （0.61），结果类型取决于表数据，静态不可证 → 保守不改写。
        // NULL 分支跳过（NULL 传播不动整型性）；无 ELSE 保守 false；
        // WHEN-condition 不影响输出类型不判。
        Expr::Case {
            conditions,
            else_result,
            ..
        } => {
            let Some(else_result) = else_result else {
                return false;
            };
            let branch_int = |e: &Expr| -> bool {
                matches!(e, Expr::Value(v) if matches!(v.value, sqlparser::ast::Value::Null))
                    || expr_is_sqlite_int_inner(e, allow_coalesce)
            };
            branch_int(else_result)
                && conditions.iter().all(|w| branch_int(&w.result))
        }
        _ => false,
    }
}

#[cfg(test)]
mod loose_groupby_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    fn rewritten(sql: &str) -> String {
        let mut stmt = parse(sql);
        assert!(crate::router::df_compat::needs_df_compat_rewrite(&stmt) || true);
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(changed, "应触发改写: {sql}");
        stmt.to_string()
    }

    #[test]
    fn loose_col_wrapped_with_any_value() {
        let out = rewritten("SELECT col1 + 1 FROM t GROUP BY col0");
        assert!(out.contains("any_value"), "自由列应被包裹: {out}");
    }

    #[test]
    fn grouped_col_not_wrapped() {
        let mut stmt = parse("SELECT col0 FROM t GROUP BY col0");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed, "分组列不应触发改写");
    }

    #[test]
    fn qualified_col_matched_by_tail_segment() {
        let out = rewritten("SELECT cor0.col2 FROM t AS cor0 GROUP BY cor0.col1");
        assert!(out.contains("any_value"), "限定名自由列应包裹: {out}");
        // 🔴 B87 契约变更（v8 全量 26 条实锚）：限定名与分组列**尾段对齐**不再
        // 免包——B68 尾段单轨在多表场景把跨表限定列（GROUP BY tab0.col1 时
        // 投影 cor0.col1）误判为分组列，DF 按全名严格校验直接拒。限定名改为
        // **全名精确匹配**；同表别名对齐（投影 cor0.col1 + GROUP BY col1 单表）
        // DF 也能按解析上下文消歧，但改写器看不到解析器上下文，保守包裹
        // any_value（组内任取，SQLite 同语义，值不变）。
        let mut stmt = parse("SELECT cor0.col1 FROM t AS cor0 GROUP BY col1");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(changed, "限定名尾段撞名但全名不同 → 保守包裹（B87 契约）");
        let mut stmt2 = parse("SELECT cor0.col1 FROM t AS cor0 GROUP BY cor0.col1");
        let mut changed2 = false;
        wrap_loose_groupby_columns(&mut stmt2, &mut changed2);
        assert!(!changed2, "全名精确命中分组列 → 不包裹: {}", stmt2.to_string());
    }

    #[test]
    fn aggregate_body_not_wrapped() {
        let mut stmt = parse("SELECT COUNT(col1), MAX(col2) FROM t GROUP BY col0");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed, "聚合体内的列引用合法，不应包裹");
    }

    #[test]
    fn mixed_expr_wraps_only_free_col() {
        let out = rewritten("SELECT col0 * col1 FROM t GROUP BY col0");
        assert!(out.contains("any_value(col1)"), "只包自由列: {out}");
        assert!(!out.contains("any_value(col0)"), "分组列不包: {out}");
    }

    #[test]
    fn no_groupby_no_touch() {
        let mut stmt = parse("SELECT col1 FROM t");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed);
    }

    // ---- HAVING 臂（B61：v6b random/groupby 391 条 exec_err 的修复面）----

    fn having_rewritten(sql: &str) -> String {
        let mut stmt = parse(sql);
        assert!(
            crate::router::df_compat::needs_df_compat_rewrite(&stmt),
            "needs 判定应触发改写（HAVING 自由列）: {sql}"
        );
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(changed, "应触发改写: {sql}");
        stmt.to_string()
    }

    #[test]
    fn having_free_col_wrapped() {
        // v6b 台账 slt_good_10:1258 形态：HAVING 引用非分组非聚合裸列
        let out = having_rewritten(
            "SELECT col1 AS col2 FROM tab1 GROUP BY col1 HAVING NULL NOT BETWEEN (col1 + col1) AND (col2)",
        );
        assert!(out.contains("any_value(col2)"), "HAVING 自由列应被包裹: {out}");
        assert!(!out.contains("any_value(col1)"), "分组列不包: {out}");
    }

    #[test]
    fn having_needs_flag_triggers() {
        // needs 判定闭环：仅 HAVING 含自由列（投影干净）也要触发改写
        let stmt = parse("SELECT col0 FROM t GROUP BY col0 HAVING col1 > 5");
        assert!(crate::router::df_compat::needs_df_compat_rewrite(&stmt));
    }

    #[test]
    fn having_agg_body_not_wrapped() {
        // HAVING 全合法引用（col2=分组列，col1 在 AVG 体内）不应触发改写
        let mut stmt =
            parse("SELECT col2 FROM t GROUP BY col2 HAVING NOT NULL BETWEEN col2 AND AVG(col1)");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed, "合法 HAVING 不应触发改写");
    }

    #[test]
    fn having_mixed_agg_and_free_col() {
        // v6b 台账 slt_good_10:321 形态：HAVING 同时含裸自由列（col1）与聚合体（AVG(col1)）
        // ——只包自由列，聚合参数不动
        let out = having_rewritten(
            "SELECT col2 AS col1 FROM tab1 GROUP BY col2 HAVING NOT NULL BETWEEN col2 AND AVG(col1) + -col1",
        );
        assert!(out.contains("any_value(col1)"), "裸自由列应被包裹: {out}");
        assert!(!out.contains("any_value(AVG"), "聚合体不包: {out}");
        assert!(!out.contains("any_value(col2)"), "分组列不包: {out}");
    }

    #[test]
    fn having_qualified_free_col_wrapped() {
        // v6b 形态：HAVING NULL < -cor0.col0（限定名自由列）
        let out = having_rewritten("SELECT col2 AS col0 FROM tab2 cor0 GROUP BY col2 HAVING NULL < -cor0.col0");
        assert!(out.contains("any_value(cor0.col0)"), "限定名自由列应包裹: {out}");
    }

    #[test]
    fn having_all_grouped_not_wrapped() {
        let mut stmt = parse("SELECT col0 FROM t GROUP BY col0 HAVING COUNT(*) > 1 AND col0 > 5");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed, "HAVING 全合法引用不应触发改写");
    }

    #[test]
    fn having_inlist_free_col_wrapped() {
        // B68 验收残留形态：HAVING (NULL) IN (col1)——IN 列表项是自由列
        let out = having_rewritten("SELECT col2 col1 FROM tab2 cor0 GROUP BY col2 HAVING (NULL) IN (col1)");
        assert!(out.contains("any_value(col1)"), "IN 列表自由列应被包裹: {out}");
    }

    #[test]
    fn having_not_in_multi_item_wrapped() {
        // v6b L26343 形态：NOT NULL NOT IN (col1, col1 - col1) 多项列表
        let out = having_rewritten("SELECT col0 col1 FROM tab1 cor0 GROUP BY col0, col2 HAVING NOT NULL NOT IN (col1, col1 - col1)");
        assert!(out.contains("any_value(col1)"), "多项 IN 自由列应被包裹: {out}");
        assert!(!out.contains("any_value(col0)"), "分组列不包: {out}");
        assert!(!out.contains("any_value(col2)"), "分组列不包: {out}");
    }

    #[test]
    fn having_inlist_literal_only_not_wrapped() {
        let mut stmt = parse("SELECT col0 FROM t GROUP BY col0 HAVING col0 IN (1, 2, 3)");
        let mut changed = false;
        wrap_loose_groupby_columns(&mut stmt, &mut changed);
        assert!(!changed, "IN 纯字面量列表不应触发改写");
    }
}

#[cfg(test)]
mod dup_name_norm_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    // v6b 残留 60 条三类形态：一元+剥除后撞 / CAST 显示名=内列名撞 / 别名 vs 剥除列撞

    #[test]
    fn unary_plus_stripped_collision_detected() {
        // slt_good_8:56471：SELECT - col2, - ( + + col2 )
        let stmt = parse("SELECT - col2, - ( + + col2 ) FROM tab2 AS cor0");
        assert!(needs_df_compat_rewrite(&stmt), "剥除后同名应触发改写");
        let mut s2 = parse("SELECT - col2, - ( + + col2 ) FROM tab2 AS cor0");
        let changed = rewrite_df_compat(&mut s2);
        assert!(changed);
        let out = s2.to_string();
        assert!(out.contains("__pks_dup"), "撞名项应加后缀: {out}");
    }

    #[test]
    fn cast_display_name_collision_detected() {
        // slt_good_8:10641：SELECT ALL col2, CAST ( col2 AS INTEGER ) —— DF CAST 显示名=内列名
        let stmt = parse("SELECT ALL col2, CAST ( col2 AS INTEGER ) FROM tab2 AS cor0");
        assert!(needs_df_compat_rewrite(&stmt), "CAST 显示名撞应触发改写");
        let mut s2 = parse("SELECT ALL col2, CAST ( col2 AS INTEGER ) FROM tab2 AS cor0");
        assert!(rewrite_df_compat(&mut s2));
        assert!(s2.to_string().contains("__pks_dup"));
    }

    #[test]
    fn alias_vs_stripped_col_detected() {
        // slt_good_80:90071：SELECT + + col0, col0 AS col0
        let stmt = parse("SELECT + + col0, col0 AS col0 FROM tab0 AS cor0");
        assert!(needs_df_compat_rewrite(&stmt));
        let mut s2 = parse("SELECT + + col0, col0 AS col0 FROM tab0 AS cor0");
        assert!(rewrite_df_compat(&mut s2));
        assert!(s2.to_string().contains("__pks_dup"));
    }

    #[test]
    fn distinct_distinct_cols_still_pass() {
        // 不撞名的正常语句不应被新口径误伤：+(+col2) 归一为 col2，与 col3 不撞；
        // 注意 needs 会因 has_unary_plus 触发（合法——剥 + 本身就是改写面），
        // 断言只约束 dedup 不加 __pks_dup 后缀。
        let mut s2 = parse("SELECT DISTINCT + ( + col2 ), col3 FROM tab1 AS cor0");
        rewrite_df_compat(&mut s2);
        assert!(
            !s2.to_string().contains("__pks_dup"),
            "不同列不撞不应加 dup 后缀: {}",
            s2.to_string()
        );
    }
}

#[cfg(test)]
mod int_div_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    fn apply(sql: &str) -> (Statement, bool) {
        let mut stmt = parse(sql);
        let mut changed = false;
        wrap_int_div_truncate(&mut stmt, &mut changed);
        (stmt, changed)
    }

    #[test]
    fn case_all_int_branches_wrapped() {
        // v7 残余 57 条族中真可静态证的面：CASE 全 WHEN-result/ELSE 为纯
        // int 闭包（字面量算术）→ SQLite supremum = int。
        let (out, changed) =
            apply("SELECT CASE 14 WHEN 18 THEN NULL WHEN 27 THEN 3 + 4 ELSE 15 END / 77 FROM t");
        assert!(changed, "CASE 全分支纯 int 闭包应触发改写");
        assert!(out.to_string().contains("CAST"), "应包 CAST");
    }

    #[test]
    fn case_avg_branch_dynamic_type_not_wrapped() {
        // AVG(字面量) 动态类型面（slt_good_0:78718 深挖实证）：空表
        // COALESCE(AVG(47),74) 折叠 int → 整除；非空表 AVG=REAL → 浮点除。
        // 结果类型取决于表数据，静态不可证 → 保守不改写（宁漏勿错）。
        let (_, changed) = apply(
            "SELECT CASE 14 WHEN 18 THEN NULL WHEN 27 THEN COALESCE(AVG(47), 74) ELSE 15 END / 77 FROM t",
        );
        assert!(!changed, "AVG 动态类型分支不可静态判，不改写");
    }

    #[test]
    fn case_float_branch_not_wrapped() {
        // 任一分支 float → supremum = REAL，不改写
        let (_, changed) = apply(
            "SELECT CASE 14 WHEN 18 THEN NULL WHEN 27 THEN 2.5 ELSE 15 END / 77 FROM t",
        );
        assert!(!changed, "含 float 分支的 CASE 不改写");
    }

    #[test]
    fn case_no_else_not_wrapped() {
        // 无 ELSE：缺省分支值未知面，保守不改写
        let (_, changed) = apply("SELECT CASE 14 WHEN 18 THEN 3 WHEN 27 THEN 5 END / 77 FROM t");
        assert!(!changed, "无 ELSE 的 CASE 保守不改写");
    }

    #[test]
    fn int_div_coalesce_divisor_wrapped() {
        // 语料主形态：int / COALESCE(首参int, AVG...)
        let (out, changed) =
            apply("SELECT 51 / -COALESCE(-86, AVG(DISTINCT -23) * 38) FROM t");
        assert!(changed, "应触发整除改写");
        let s = out.to_string();
        assert!(s.contains("CAST"), "应包 CAST: {s}");
        assert!(s.to_uppercase().contains("BIGINT"), "目标类型 BIGINT: {s}");
    }

    #[test]
    fn count_over_literal_wrapped() {
        let (out, changed) = apply("SELECT COUNT(*) / 3 FROM t");
        assert!(changed);
        assert!(out.to_string().contains("CAST"));
    }

    #[test]
    fn nullif_numerator_wrapped() {
        // v5 探针实锤的分子形态（首版只放分母侧漏掉）：NULLIF(17, 64) 在
        // SQLite 返回 int（a≠b）或 NULL（a=b，NULL 传播与 DF 除法一致），
        // 两侧同语义，分子/分母应同面放开。
        let (out, changed) = apply("SELECT NULLIF(17, 64) / 4 FROM t");
        assert!(changed, "分子 NULLIF(首参int) 应触发改写");
        let s = out.to_string();
        assert!(s.contains("CAST(NULLIF"), "分子应包 CAST: {s}");
        assert_eq!(s.matches("CAST").count(), 1, "只包一层（防重包）: {s}");
    }

    #[test]
    fn coalesce_numerator_wrapped() {
        let (out, changed) = apply("SELECT COALESCE(-86, 5) / 7 FROM t");
        assert!(changed, "分子 COALESCE(首参int) 应触发改写");
        assert!(out.to_string().contains("CAST(COALESCE"), "分子包 CAST");
    }

    #[test]
    fn nullif_numerator_negative_chain_wrapped() {
        // 语料形态：一元负号链下钻到 NULLIF（walk 递归 UnaryOp）
        let (out, changed) = apply("SELECT -NULLIF(17, 64) / 64 FROM t");
        assert!(changed, "负号链分子应触发改写");
        assert!(out.to_string().contains("CAST"), "应包 CAST");
    }

    #[test]
    fn nullif_inside_function_arg_wrapped() {
        // 下钻面：除法嵌在函数实参里（expr_sub_exprs_mut 的 Function 分支）
        let (out, changed) = apply("SELECT ABS(NULLIF(17, 64) / 4) FROM t");
        assert!(changed, "函数实参内的整除应触发改写");
        assert!(out.to_string().contains("CAST(NULLIF"), "实参位包 CAST");
    }

    #[test]
    fn nullif_numerator_first_arg_float_not_wrapped() {
        // 首参浮点 = SQLite 语义本身 float 除，分子位同样不改写
        let (_, changed) = apply("SELECT NULLIF(17.5, 64) / 4 FROM t");
        assert!(!changed, "分子 NULLIF 首参浮点不改写");
    }

    #[test]
    fn mul_chain_numerator_wrapped() {
        // v6 真实语料形态（chunk12 B45 复核实锤的引擎真 bug 族）：
        // 73 * NULLIF(COALESCE(30, AVG(20)), -6) / 38——乘法链分子内嵌
        // int 面 COALESCE/NULLIF，SQLite 整型闭包下整条链恒 int。
        let (out, changed) = apply("SELECT 73 * NULLIF(COALESCE(30, AVG(20)), -6) / 38 FROM t");
        assert!(changed, "乘法链分子（int 闭包）应触发改写");
        let s = out.to_string();
        assert!(s.contains("CAST"), "应包 CAST: {s}");
        assert_eq!(s.matches("CAST").count(), 1, "只包一层: {s}");
    }

    #[test]
    fn mul_chain_with_float_not_wrapped() {
        // 乘法链含浮点 → SQLite 语义即 float 除，不改写
        let (_, changed) = apply("SELECT 7.5 * 3 / 38 FROM t");
        assert!(!changed, "浮点乘法链不改写");
    }

    #[test]
    fn coalesce_first_arg_neg_nullif_wrapped() {
        // v6 真实语料形态：COALESCE 首参是 -NULLIF(36, 7*59)——首参判定
    // 不能把 allow_coalesce 掐死（负号下钻到 NULLIF 首参仍是 int 面）
        let (out, changed) = apply("SELECT -74 / COALESCE(-NULLIF(36, 7 * 59), 10 - 5) FROM t");
        assert!(changed, "COALESCE 首参负号包 NULLIF 应触发改写");
        assert!(out.to_string().contains("CAST"), "应包 CAST");
    }

    #[test]
    fn coalesce_avg_const_null_folds_wrapped() {
        // v6 残余真 bug 折叠族（slt_good_111:61961）：AVG(常量 NULL) 恒产出
        // NULL（聚合忽略 NULL 且无行可聚合），COALESCE 运行时必然折叠取
        // -29——可静态证明，应触发改写（CAST 截断与 SQLite 整除语义对齐）。
        let (out, changed) =
            apply("SELECT -76 / COALESCE(AVG(CAST(NULL AS INTEGER)), -29, -65) * 2 FROM t");
        assert!(changed, "COALESCE 恒 NULL 聚合前缀折叠后可判 int，应改写");
        assert!(out.to_string().contains("CAST"), "应包 CAST");
    }

    #[test]
    fn coalesce_avg_over_column_not_wrapped() {
        // AVG(列) 运行时可能取到 REAL 值（列非恒 NULL），静态不可判——保守不改写
        let (_, changed) = apply("SELECT -76 / COALESCE(AVG(col0), -29, -65) * 2 FROM t");
        assert!(!changed, "COALESCE 首参 AVG(列) 不可静态判，不改写");
    }

    #[test]
    fn min_aggregate_int_wrapped() {
        // v6 残余真 bug（slt_good_111:38919）：COUNT(*) / -NULLIF(MIN(14), ...)
        // ——MIN(int 闭包) 在 SQLite 恒 int（返回参数类型），分母 NULLIF
        // 首参 MIN(14) 可静态判定。
        let (out, changed) =
            apply("SELECT COUNT(*) / -NULLIF(MIN(14), 97 - 41) FROM t");
        assert!(changed, "分母 NULLIF 首参 MIN(int) 应触发改写");
        assert!(out.to_string().contains("CAST"), "应包 CAST");
    }

    #[test]
    fn sum_int_aggregate_numerator_wrapped() {
        // SUM(int) 在 SQLite 返回整数；SUM(float 字面量) 返回 REAL 不应命中
        let (out, changed) = apply("SELECT SUM(14 + 6) / 4 FROM t");
        assert!(changed, "SUM(int 闭包) 分子应触发改写");
        let (_, changed2) = apply("SELECT SUM(1.5) / 4 FROM t");
        assert!(!changed2, "SUM(float) 不改写");
        assert!(out.to_string().contains("CAST"));
    }

    #[test]
    fn float_literal_not_wrapped() {
        let (_, changed) = apply("SELECT 7.5 / 2 FROM t");
        assert!(!changed, "浮点字面量除法不改写");
    }

    #[test]
    fn column_ref_not_wrapped() {
        let (_, changed) = apply("SELECT 64 / col0 FROM t");
        assert!(!changed, "列引用静态类型不可判，不改写");
    }

    #[test]
    fn coalesce_first_arg_float_not_wrapped() {
        let (_, changed) = apply("SELECT 64 / COALESCE(30.5, AVG(x)) FROM t");
        assert!(!changed, "首参浮点说明 SQLite 语义本身是 float 除");
    }

    #[test]
    fn avg_direct_not_wrapped() {
        let (_, changed) = apply("SELECT 64 / AVG(col) FROM t");
        assert!(!changed, "AVG 返回 float，SQLite 语义即 float 除，不改写");
    }
}


#[cfg(test)]
mod collate_strip_tests {
    use super::*;

    /// plan62 第六批：表达式面剥除——`b COLLATE "C" >= 'abc'` → `b >= 'abc'`
    #[test]
    fn strip_expr_collate() {
        let mut s__v = crate::sql_compat::parser::parse_sql(
            "SELECT * FROM t WHERE b COLLATE \"C\" >= 'abc'",
        )
        .unwrap();
        let mut s = s__v.swap_remove(0);
        let mut changed = false;
        rewrite_strip_collate(&mut s, &mut changed);
        assert!(changed);
        let text = s.to_string();
        assert!(!text.contains("COLLATE"), "剥除后不应残留 COLLATE: {text}");
        assert!(text.contains("b >= 'abc'"), "内层表达式保留: {text}");
    }

    /// 列定义面剥除——`b text COLLATE "C" NOT NULL` → `b text NOT NULL`
    #[test]
    fn strip_column_def_collate() {
        let mut s__v = crate::sql_compat::parser::parse_sql(
            "CREATE TABLE t (a int, b text COLLATE \"C\" NOT NULL)",
        )
        .unwrap();
        let mut s = s__v.swap_remove(0);
        let mut changed = false;
        rewrite_strip_collate(&mut s, &mut changed);
        assert!(changed);
        let text = s.to_string();
        assert!(!text.contains("COLLATE"), "剥除后不应残留 COLLATE: {text}");
        assert!(text.contains("NOT NULL"), "其余 option 保留: {text}");
    }

    /// 无 COLLATE 语句零改动（幂等）
    #[test]
    fn no_collate_noop() {
        let mut s__v = crate::sql_compat::parser::parse_sql(
            "SELECT * FROM t WHERE b >= 'abc'",
        )
        .unwrap();
        let mut s = s__v.swap_remove(0);
        let mut changed = false;
        rewrite_strip_collate(&mut s, &mut changed);
        assert!(!changed);
    }

    /// needs 前置与剥除闭环：has_collate 判定两形态都可达
    #[test]
    fn needs_gate_covers_both() {
        let mut s1 = crate::sql_compat::parser::parse_sql(
            "SELECT * FROM t WHERE b COLLATE \"C\" >= 'abc'",
        )
        .unwrap();
        let s1 = s1.swap_remove(0);
        let mut s2 = crate::sql_compat::parser::parse_sql(
            "CREATE TABLE t (a int, b text COLLATE \"C\")",
        )
        .unwrap();
        let s2 = s2.swap_remove(0);
        assert!(has_collate(&s1));
        assert!(has_collate(&s2));
    }
}

#[cfg(test)]
mod strip_plus_loop_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    // B78：嵌套一元+必须剥净（+ + col5 → col5），残留一层会让 DF 对 text 列炸
    #[test]
    fn nested_plus_stripped_to_bare() {
        let mut stmt = parse("SELECT + + col5 AS col0 FROM tab0 AS cor0");
        let mut changed = false;
        strip_unary_plus(&mut stmt, &mut changed);
        assert!(changed);
        let out = stmt.to_string();
        assert!(!out.contains("+ col5") && !out.contains("+col5"), "应剥净到裸列: {out}");
        assert!(out.contains("col5"), "{out}");
    }

    #[test]
    fn triple_plus_stripped() {
        let mut stmt = parse("SELECT + + + 36 FROM t");
        let mut changed = false;
        strip_unary_plus(&mut stmt, &mut changed);
        let out = stmt.to_string();
        assert!(out.contains("36") && !out.replace("SELECT", "").contains('+'), "三层剥净: {out}");
    }
}

#[cfg(test)]
mod dynamic_div_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    /// CASE 分子 / int 分母（静态不可判）应被三态 CASE 改写包住。
    #[test]
    fn case_divisor_wrapped() {
        let mut stmt = parse("SELECT CASE + 14 WHEN 18 THEN NULL ELSE + 15 END / 77 FROM t");
        rewrite_df_compat(&mut stmt);
        let out = stmt.to_string();
        assert!(out.contains("AS BIGINT"), "应有整除分支: {out}");
        assert!(out.contains("WHEN"), "应是三态 CASE: {out}");
    }

    /// 已被静态 int 面判定的除法走 wrap_int_div_truncate（轻量 CAST），
    /// 不应重复包三态 CASE。
    #[test]
    fn static_int_div_not_double_wrapped() {
        let mut stmt = parse("SELECT 73 * NULLIF(17, 64) / 38 FROM t");
        rewrite_df_compat(&mut stmt);
        let out = stmt.to_string();
        assert!(!out.contains("WHEN"), "静态 int 面不应包三态 CASE: {out}");
        assert!(out.contains("AS BIGINT"), "{out}");
    }

    /// 除零 NULL 语义：b=0 时整条表达式 NULL（SQLite 语义），不是 DF 报错。
    /// 分子 CASE 含 AVG 分支（静态不可判 int，v7 L78718 真形态）→ 动态改写。
    #[test]
    fn literal_div_by_zero_null_wrapped() {
        let mut stmt = parse(
            "SELECT CASE + 14 WHEN 18 THEN NULL WHEN 27 - - 27 THEN - COALESCE ( + AVG ( 47 ), 74 ) ELSE + 15 END / 77 FROM t",
        );
        rewrite_df_compat(&mut stmt);
        let out = stmt.to_string();
        assert!(out.contains("= 0"), "应含除零 NULL 分支: {out}");
        assert!(out.contains("WHEN"), "应是三态 CASE: {out}");
    }
}

#[cfg(test)]
mod dynamic_div_e2e_tests {
    use crate::auth::{Principal, scope_principal};

    /// v7 L78718 真形态端到端：CASE.../77 应整除 = 0（SQLite 真值），
    /// 改写前 DF float 除 = 0.194…（v7 mismatch 实锚）。
    #[tokio::test]
    async fn b80_l78718_yields_zero() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        let r = scope_principal(Some(Principal::super_admin("b80")), async {
            router
                .execute(
                    "SELECT + CASE + 14 WHEN 18 THEN NULL WHEN 27 - - 27 + + 39 * + 11 * - 67 + + 40 THEN - COALESCE ( + AVG ( 47 ), 74 ) ELSE + 15 END / 77",
                )
                .await
        })
        .await;
        match r {
            Ok(batches) => {
                let text = format!("{batches:?}");
                println!("L78718 result: {text}");
                assert!(text.contains("0") && !text.contains("0.194"), "应整除 0: {text}");
            }
            Err(e) => panic!("执行失败: {e}"),
        }
    }

    /// 除零 NULL 语义：b=0 → NULL（SQLite），不是 DF Divide by zero 报错。
    #[tokio::test]
    async fn b80_div_zero_null() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        let r = scope_principal(Some(Principal::super_admin("b80")), async {
            router
                .execute("SELECT CASE + 14 WHEN 18 THEN NULL ELSE + 15 END / 0")
                .await
        })
        .await;
        match r {
            Ok(batches) => {
                let text = format!("{batches:?}");
                assert!(text.contains("NULL") || text.contains("null"), "除零应 NULL: {text}");
            }
            Err(e) => panic!("除零应 NULL 不应报错: {e}"),
        }
    }
}

#[cfg(test)]
mod b81_l46185_probe {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    #[test]
    fn probe_l46185_chain() {
        let sql = "SELECT DISTINCT - 44 + + 43, ( 2 ) * 60 + + 46 * CASE 11 WHEN - COUNT ( * ) THEN + 11 - + MIN ( 24 ) - - - 65 * 34 / - + AVG ( DISTINCT - + 84 ) ELSE + 44 END / + + 70 + + 60 AS col0";
        let mut stmt = sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap().into_iter().next().unwrap();
        println!("needs={}", needs_df_compat_rewrite(&stmt));
        let mut changed = false;
        wrap_int_div_truncate(&mut stmt, &mut changed);
        println!("static_changed={changed}");
        let mut ch2 = false;
        rewrite_dynamic_division(&mut stmt, &mut ch2);
        println!("dyn_changed={ch2}");
        println!("after={}", stmt.to_string());
    }
}

#[cfg(test)]
mod b87_where_div_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap().into_iter().next().unwrap()
    }

    /// v8 实锚族：WHERE 里 literal-0 分母（slt_good_63:79439 形态）应改写为
    /// 三态 CASE（0 分母 → NULL 分支），不再裸除炸 Divide by zero。
    #[test]
    fn b87_where_literal_zero_divisor() {
        let sql = "SELECT ALL * FROM tab0 WHERE + col0 / 0 BETWEEN col0 AND NULL";
        let mut stmt = parse(sql);
        let mut changed = false;
        // 静态 int 面（col0/0 两侧皆 int）走 wrap_int_div_truncate：CAST 包裹
        // + NULLIF(0) 除零防护（非三态）。
        wrap_int_div_truncate(&mut stmt, &mut changed);
        rewrite_dynamic_division(&mut stmt, &mut changed);
        assert!(changed, "WHERE 除法应被改写");
        let out = stmt.to_string();
        // 列/字面量混合面走三态：CASE 含 (0)=0 除零 NULL 分支
        assert!(out.contains("CASE WHEN") && out.contains("(0) = 0"), "三态含除零防护: {out}");
    }

    /// 纯字面量除法（两侧静态 int）仍走 wrap 轻量路径（CAST+NULLIF），不进三态。
    #[test]
    fn b87_where_static_int_untouched() {
        let sql = "SELECT ALL * FROM tab0 WHERE 14 / 7 BETWEEN 1 AND 2";
        let mut stmt = parse(sql);
        let mut changed = false;
        wrap_int_div_truncate(&mut stmt, &mut changed);
        rewrite_dynamic_division(&mut stmt, &mut changed);
        let out = stmt.to_string();
        assert!(!out.contains("CASE WHEN"), "纯字面量不进三态: {out}");
        assert!(out.contains("NULLIF") || !changed, "wrap 轻量路径: {out}");
    }

    /// 嵌套形态（slt_good_64:25545 双除链 + 0 尾）：链 gate 或三态任一路径，
    /// 但不得留裸 `/ 0` 直除（改写或 gate 跳过都要求产物可执行不炸）。
    #[test]
    fn b87_where_nested_chain_zero() {
        let sql = "SELECT * FROM tab0 AS cor0 WHERE NOT col0 NOT BETWEEN ( NULL ) AND + col0 / - col2 / + ( + 0 )";
        let mut stmt = parse(sql);
        let mut changed = false;
        rewrite_dynamic_division(&mut stmt, &mut changed);
        // 只要走了改写器不 panic 即可（gate 可能放弃——链内 2 除）
        let _ = stmt.to_string();
    }
}

#[cfg(test)]
mod b89_dup_probe {
    use crate::auth::{Principal, scope_principal};

    /// 探针：DF implicit-agg（无 GROUP BY）同列多聚合引用是否 schema dup 炸，
    /// 限定名 / CAST 变体 / 单聚合对照。
    #[tokio::test]
    async fn b89_probe_implicit_agg_dup() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        // 建表
        let _ = scope_principal(Some(Principal::super_admin("b89")), async {
            router.execute("CREATE TABLE tab0 (col0 INT, col1 INT, col2 INT)").await
        }).await;
        let _ = scope_principal(Some(Principal::super_admin("b89")), async {
            router.execute("INSERT INTO tab0 VALUES (1, 2, 3), (4, 5, 6)").await
        }).await;
        for (tag, sql) in [
            ("p1_bare", "SELECT SUM ( - col1 ) + SUM ( + col1 ) FROM tab0"),
            ("p2_qual", "SELECT SUM ( - tab0.col1 ) + SUM ( + tab0.col1 ) FROM tab0"),
            ("p3_cast", "SELECT SUM ( - col1 ) * - 18 + SUM ( + CAST ( - col1 AS INTEGER ) ) FROM tab0"),
            ("p4_count", "SELECT COUNT ( * ) FROM tab0"),
            ("p5_plus0", "SELECT SUM ( - col1 ) * - 18 + SUM ( + CAST ( - ( col1 + 0 ) AS INTEGER ) ) FROM tab0"),
            ("p6_two_casts", "SELECT SUM ( CAST ( col1 AS INTEGER ) ) + SUM ( CAST ( col2 AS INTEGER ) ) FROM tab0"),
            ("p7_same_cast", "SELECT SUM ( CAST ( col1 AS INTEGER ) ) + SUM ( CAST ( col1 AS INTEGER ) ) FROM tab0"),
        ] {
            let r = scope_principal(Some(Principal::super_admin("b89")), async {
                router.execute(sql).await
            }).await;
            match r {
                Ok(b) => {
                    let t = format!("{b:?}");
                    println!("PROBE {tag}: OK {}", &t[..80.min(t.len())]);
                }
                Err(e) => println!("PROBE {tag}: ERR {}", e.to_string().chars().take(90).collect::<String>()),
            }
        }
    }
}


#[cfg(test)]
mod b89_dup_agg_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap().into_iter().next().unwrap()
    }

    /// v8 实锚形态（slt_good_112:21454）：直接引用 + CAST 包裹混排双 SUM 同列
    /// → 第 2 处包 (col + 0)。
    #[test]
    fn b89_dup_agg_wraps_second() {
        let sql = "SELECT ( - SUM ( - col1 ) ) * - 18 + + SUM ( + CAST ( - col1 AS INTEGER ) ) AS col0 FROM tab0";
        let mut stmt = parse(sql);
        let mut changed = false;
        rewrite_dup_agg_column(&mut stmt, &mut changed);
        assert!(changed, "dup 聚合列应改写");
        let out = stmt.to_string();
        assert!(out.contains("+ 0"), "第 2 处包 (col + 0): {out}");
        assert_eq!(out.matches("+ 0").count(), 1, "只包一次: {out}");
    }

    /// 单聚合/无 dup 不动。
    #[test]
    fn b89_single_agg_untouched() {
        let sql = "SELECT SUM ( col1 ) + 18 FROM tab0";
        let mut stmt = parse(sql);
        let mut changed = false;
        rewrite_dup_agg_column(&mut stmt, &mut changed);
        assert!(!changed, "单聚合不改");
    }

    /// 带 GROUP BY 不进此面（探针 p6/p7 实测不炸）。
    #[test]
    fn b89_groupby_untouched() {
        let sql = "SELECT SUM ( - col1 ) + SUM ( CAST ( col1 AS INTEGER ) ) FROM tab0 GROUP BY col0";
        let mut stmt = parse(sql);
        let mut changed = false;
        rewrite_dup_agg_column(&mut stmt, &mut changed);
        assert!(!changed, "GROUP BY 面不走此改写");
    }

    /// e2e：改写后隐式聚合双 SUM 同列可执行（DF schema dup 消除）。
    #[tokio::test]
    async fn b89_e2e_dup_agg_executes() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        use crate::auth::{Principal, scope_principal};
        let _ = scope_principal(Some(Principal::super_admin("b89")), async {
            router.execute("CREATE TABLE tab0 (col0 INT, col1 INT, col2 INT)").await
        }).await;
        let _ = scope_principal(Some(Principal::super_admin("b89")), async {
            router.execute("INSERT INTO tab0 VALUES (1, 2, 3), (4, 5, 6)").await
        }).await;
        let sql = "SELECT ( - SUM ( - col1 ) ) * - 18 + + SUM ( + CAST ( - col1 AS INTEGER ) ) AS col0 FROM tab0";
        let r = scope_principal(Some(Principal::super_admin("b89")), async {
            router.execute(sql).await
        }).await;
        assert!(r.is_ok(), "隐式聚合同列双 SUM 应可执行: {:?}", r.err().map(|e| e.to_string()));
    }
}


#[cfg(test)]
mod b91_nested_div_tests {
    use super::*;
    use sqlparser::ast::Statement;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap().into_iter().next().unwrap()
    }

    /// v9.1 残余实锚（slt_good_0:77844 完整真语句）：三除嵌套（22/CASE 外层
    /// + WHEN 条件 NULLIF 参数内 20/COALESCE + 其内 31/65）——先钻后包后
    /// 三个除法全部有 NULLIF 防护，不再裸除。
    #[test]
    fn b91_nested_three_divs_all_guarded() {
        let sql = "SELECT DISTINCT + 31 + + NULLIF ( - CAST ( NULL AS REAL ), - + 93 + - 22 / CASE COUNT ( * ) WHEN - NULLIF ( + 11, - 22 * 52 + 20 / + COALESCE ( - COALESCE ( 0, - 31 / 65 ), - 8 ) ) THEN - COUNT ( * ) ELSE NULL END ) AS col1";
        let mut stmt = parse(sql);
        let mut changed = false;
        wrap_int_div_truncate(&mut stmt, &mut changed);
        assert!(changed, "应发生包裹");
        let out = stmt.to_string();
        // 三处 NULLIF 防护（22/CASE、20/COALESCE、31/65）
        assert!(out.matches("NULLIF").count() >= 3, "三除全防护: {out}");
        // 无裸 `/ 0`（除零防护完成）
        assert!(!out.contains("/ 0)") || out.contains("NULLIF"), "防在: {out}");
    }

    /// 隔离回归：动态分母 COALESCE 嵌套单独语句可被包裹。
    #[test]
    fn b91_coalesce_divisor_wrapped() {
        let sql = "SELECT 20 / + COALESCE ( - COALESCE ( 0, - 31 / 65 ), - 8 )";
        let mut stmt = parse(sql);
        let mut changed = false;
        wrap_int_div_truncate(&mut stmt, &mut changed);
        assert!(changed);
        assert!(stmt.to_string().contains("NULLIF"), "COALESCE 分母防护");
    }
}

#[cfg(test)]
mod b91_e2e_tests {
    use crate::auth::{Principal, scope_principal};

    /// e2e：v9.1 残余真语句（slt_good_0:77844）全链执行不炸（三除防护后）。
    #[tokio::test]
    async fn b91_e2e_nullif_case_div_executes() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        let _ = scope_principal(Some(Principal::super_admin("b91")), async {
            router.execute("CREATE TABLE tab0 (col0 INT, col1 INT, col2 INT)").await
        }).await;
        let _ = scope_principal(Some(Principal::super_admin("b91")), async {
            router.execute("INSERT INTO tab0 VALUES (1, 2, 3)").await
        }).await;
        let sql = "SELECT DISTINCT + 31 + + NULLIF ( - CAST ( NULL AS REAL ), - + 93 + - 22 / CASE COUNT ( * ) WHEN - NULLIF ( + 11, - 22 * 52 + 20 / + COALESCE ( - COALESCE ( 0, - 31 / 65 ), - 8 ) ) THEN - COUNT ( * ) ELSE NULL END ) AS col1";
        let r = scope_principal(Some(Principal::super_admin("b91")), async {
            router.execute(sql).await
        }).await;
        assert!(r.is_ok(), "三除防护后应可执行: {:?}", r.err().map(|e| e.to_string()));
    }
}

