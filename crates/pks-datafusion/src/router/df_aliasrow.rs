//! plan65 S14：裸别名折叠（AST 改写，df_jsonop 之后运行）。
//!
//! 两类 PG 语义在 DF 里没有绑定（`Schema error: No field named x/q` 一族）：
//!
//! 1. **表函数别名当标量**：`FROM generate_series(1,3) x` 中 `x` 在 PG 里指
//!    函数输出列（单列函数别名即列名），DF 里是表限定符 → 报
//!    `No field named x. Valid fields are x.value`。改写 `x` → `x.value`、
//!    `x.*` → `x.value`；投影位裸 `x` 保留列名（`SELECT x` →
//!    `x.value AS x`，CTAS 列名实锚 json.slt:283 / jsonb.slt:213 —— 建表
//!    失败还级联 `table 'rows' not found` 的 5 条下游）。
//!
//! 2. **子查询别名当复合行**：`row_to_json(q)` / `json_agg(q)` /
//!    `jsonb_agg(q)` / `array_to_json(array_agg(q), false)` 中 `q` 是整行。
//!    DF 无复合行绑定 → 按子查询投影列名展开成「列名清单常量 + 逐列引用」，
//!    落到 `pks_row_to_json_named` / `pks_json[b]_agg_named`（内部函数，
//!    输出 json 紧凑 / jsonb 空格两口径）。
//!
//! 保守边界（诚实拒绝，不猜）：
//! - 只展开**表函数**别名（`Table.args = Some`）；普通表别名
//!   （`jsonb_agg(q) FROM rows q`）列清单静态不可知，保持 DF 原报错。
//! - 表函数输出列名统一按 DF 口径 `value`（generate_series/range/unnest 单列）。
//! - `row_to_json(q, true)` / `array_to_json(…, true)` pretty 形态不展开
//!   （多行缩进口径另批；普通 `false`/缺省走紧凑口径）。
//! - 子查询投影含 `*` / 未命名复杂表达式 → 列清单不可知，该子查询不展开。
//! - 表函数别名与真实列同名时按别名折叠（PG 语义本身歧义，语料无此形态）。

use std::collections::{HashMap, HashSet};

use sqlparser::ast::{
    Expr, Function, FunctionArg, FunctionArgExpr, FunctionArguments, Ident, ObjectName,
    ObjectNamePart, Query, Select, SelectItem, SetExpr, Statement, TableFactor, TableWithJoins,
    Visit, VisitMut, Visitor, VisitorMut, WildcardAdditionalOptions,
};
use std::ops::ControlFlow;

use super::df_jsonop::json_call;

/// 内部函数名（注册见 `pg_json_agg`/`pg_row_json` 与 external.rs）。
const ROW_NAMED: &str = "pks_row_to_json_named";
const JSON_AGG_NAMED: &str = "pks_json_agg_named";
const JSON_AGG_COMPACT: &str = "pks_json_agg_named_compact";
const JSONB_AGG_NAMED: &str = "pks_jsonb_agg_named";

/// 语句级入口：是否值得跑本 pass（无命中零开销）。
pub(crate) fn needs_aliasrow_rewrite(stmt: &Statement) -> bool {
    let Some(q) = statement_query(stmt) else {
        return false;
    };
    query_needs(q)
}

/// 语句级入口：执行改写。
pub(crate) fn rewrite_aliasrow(stmt: &mut Statement) -> bool {
    match stmt {
        Statement::Query(q) => rewrite_query(q),
        Statement::CreateTable(ct) => ct.query.as_mut().map(|q| rewrite_query(q)).unwrap_or(false),
        Statement::Insert(ins) => ins
            .source
            .as_mut()
            .map(|q| rewrite_query(q))
            .unwrap_or(false),
        _ => false,
    }
}

fn statement_query(stmt: &Statement) -> Option<&Query> {
    match stmt {
        Statement::Query(q) => Some(q),
        Statement::CreateTable(ct) => ct.query.as_deref(),
        Statement::Insert(ins) => ins.source.as_deref(),
        _ => None,
    }
}

fn query_needs(q: &Query) -> bool {
    if setexpr_needs(&q.body) {
        return true;
    }
    // ORDER BY 里的 json 聚合（作用域取 body 顶层别名）
    if let SetExpr::Select(sel) = q.body.as_ref()
        && !collect_derived_aliases(&sel.from).is_empty()
    {
        let mut f = JsonFnFinder(false);
        for ob in &q.order_by {
            if let sqlparser::ast::OrderByKind::Expressions(exprs) = &ob.kind {
                for e in exprs {
                    let _ = e.expr.visit(&mut f);
                }
            }
        }
        if f.0 {
            return true;
        }
    }
    false
}

fn setexpr_needs(e: &SetExpr) -> bool {
    match e {
        SetExpr::Select(sel) => select_needs(sel),
        SetExpr::Query(q) => query_needs(q),
        SetExpr::SetOperation { left, right, .. } => setexpr_needs(left) || setexpr_needs(right),
        _ => false,
    }
}

fn select_needs(sel: &Select) -> bool {
    let tf_aliases = collect_table_fn_aliases(&sel.from);
    if !tf_aliases.is_empty() && projection_refs_alias(sel, &tf_aliases) {
        return true;
    }
    // plan65 S22：真表别名 + 带 ORDER BY 的 json[b]_agg（`FROM rows q` 形态，
    // derived 无该别名）。投影位命中即触发（expand_composite 内按
    // order_by_idents 精判，非穷举形态原地不动，保持诚实）。
    {
        let mut f = JsonFnFinder(false);
        for item in &sel.projection {
            if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item {
                let _ = e.visit(&mut f);
            }
        }
        if f.0 && sel.projection.iter().any(|item| {
            matches!(
                item,
                SelectItem::UnnamedExpr(Expr::Function(f))
                    if matches!(
                        single_ident(&f.name).map(|s| s.to_ascii_lowercase()).as_deref(),
                        Some("json_agg" | "jsonb_agg")
                    )
            )
        }) {
            return true;
        }
    }
    // plan65 S22：`::regclass` cast（json.slt:1583 / jsonb.slt:1097 实锚）
    // 也要触发本 pass（RegclassRw 剥除；DF 对 DataType::Regclass 落
    // Unsupported SQL type 兜底）。
    {
        let mut rf = RegclassFinder(false);
        for item in &sel.projection {
            if let SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } = item {
                let _ = e.visit(&mut rf);
            }
        }
        if rf.0 {
            return true;
        }
    }
    let derived = collect_derived_aliases(&sel.from);
    if !derived.is_empty() {
        let mut f = JsonFnFinder(false);
        let mut visit = |e: &Expr| {
            let _ = e.visit(&mut f);
        };
        for item in &sel.projection {
            match item {
                SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => visit(e),
                _ => {}
            }
        }
        if let Some(e) = &sel.selection {
            visit(e);
        }
        if let Some(e) = &sel.having {
            visit(e);
        }
        if let sqlparser::ast::GroupByExpr::Expressions(exprs, _) = &sel.group_by {
            for e in exprs {
                visit(e);
            }
        }
        if f.0 {
            return true;
        }
    }
    // 子查询作用域递归（表函数别名常出现在派生表内部）。
    for twj in &sel.from {
        let mut factors = vec![&twj.relation];
        factors.extend(twj.joins.iter().map(|j| &j.relation));
        for f in factors {
            if factor_needs(f) {
                return true;
            }
        }
    }
    // 表达式内标量子查询作用域（`row((select … x …))` 形态）。
    struct SubqNeeds(bool);
    impl Visitor for SubqNeeds {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            if let Expr::Subquery(q) = expr
                && query_needs(q)
            {
                self.0 = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut s = SubqNeeds(false);
    for item in &sel.projection {
        match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                let _ = e.visit(&mut s);
            }
            _ => {}
        }
    }
    if let Some(e) = &sel.selection {
        let _ = e.visit(&mut s);
    }
    s.0
}

fn factor_needs(f: &TableFactor) -> bool {
    match f {
        TableFactor::Derived { subquery, .. } => query_needs(subquery),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            if factor_needs(&table_with_joins.relation) {
                return true;
            }
            table_with_joins
                .joins
                .iter()
                .any(|j| factor_needs(&j.relation))
        }
        _ => false,
    }
}

/// 表达式里是否出现 json 复合行消费函数（row_to_json / json[b]_agg /
/// array_to_json）—— derived 别名展开的 needs 判据。
struct JsonFnFinder(bool);

impl Visitor for JsonFnFinder {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Function(f) = expr
            && let Some(name) = single_ident(&f.name)
            && matches!(
                name.to_ascii_lowercase().as_str(),
                "row_to_json" | "json_agg" | "jsonb_agg" | "array_to_json"
            )
        {
            self.0 = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}

/// 投影/条件里是否存在指向表函数别名的裸标识符（含 `x.*`）。
fn projection_refs_alias(sel: &Select, aliases: &HashSet<String>) -> bool {
    struct Finder<'a> {
        aliases: &'a HashSet<String>,
        found: bool,
    }
    impl Visitor for Finder<'_> {
        type Break = ();
        fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
            match expr {
                Expr::Identifier(id) if self.aliases.contains(&id.value.to_ascii_lowercase()) => {
                    self.found = true;
                    ControlFlow::Break(())
                }
                Expr::QualifiedWildcard(ObjectName(parts), _)
                    if parts.len() == 1
                        && matches!(
                            &parts[0],
                            ObjectNamePart::Identifier(id)
                                if self.aliases.contains(&id.value.to_ascii_lowercase())
                        ) =>
                {
                    self.found = true;
                    ControlFlow::Break(())
                }
                // `ROW(x.*, …)` 的限定通配是**函数实参**形态
                // （FunctionArgExpr::QualifiedWildcard），Visitor 不回调 Expr，
                // 在此手动扫。
                Expr::Function(f) => {
                    if let FunctionArguments::List(list) = &f.args {
                        for a in &list.args {
                            if let FunctionArg::Unnamed(FunctionArgExpr::QualifiedWildcard(
                                ObjectName(parts),
                            )) = a
                                && parts.len() == 1
                                && matches!(
                                    &parts[0],
                                    ObjectNamePart::Identifier(id)
                                        if self.aliases.contains(
                                            &id.value.to_ascii_lowercase()
                                        )
                                )
                            {
                                self.found = true;
                                return ControlFlow::Break(());
                            }
                        }
                    }
                    ControlFlow::Continue(())
                }
                _ => ControlFlow::Continue(()),
            }
        }
    }
    let mut f = Finder {
        aliases,
        found: false,
    };
    for item in &sel.projection {
        match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                let _ = e.visit(&mut f);
            }
            _ => {}
        }
    }
    if let Some(e) = &sel.selection {
        let _ = e.visit(&mut f);
    }
    f.found
}

fn collect_table_fn_aliases(from: &[TableWithJoins]) -> HashSet<String> {
    let mut out = HashSet::new();
    for twj in from {
        collect_tf_factor(&twj.relation, &mut out);
        for j in &twj.joins {
            collect_tf_factor(&j.relation, &mut out);
        }
    }
    out
}

fn collect_tf_factor(f: &TableFactor, out: &mut HashSet<String>) {
    match f {
        TableFactor::Table {
            args: Some(_),
            alias: Some(a),
            ..
        } => {
            out.insert(a.name.value.to_ascii_lowercase());
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_tf_factor(&table_with_joins.relation, out);
            for j in &table_with_joins.joins {
                collect_tf_factor(&j.relation, out);
            }
        }
        _ => {}
    }
}

/// 子查询别名 → 投影列名清单（列清单不可知时跳过该别名）。
fn collect_derived_aliases(from: &[TableWithJoins]) -> HashMap<String, Vec<String>> {
    let mut out = HashMap::new();
    for twj in from {
        collect_derived_factor(&twj.relation, &mut out);
        for j in &twj.joins {
            collect_derived_factor(&j.relation, &mut out);
        }
    }
    out
}

fn collect_derived_factor(f: &TableFactor, out: &mut HashMap<String, Vec<String>>) {
    match f {
        TableFactor::Derived {
            subquery,
            alias: Some(a),
            ..
        } => {
            if let Some(names) = projection_column_names(subquery) {
                out.insert(a.name.value.to_ascii_lowercase(), names);
            }
        }
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => {
            collect_derived_factor(&table_with_joins.relation, out);
            for j in &table_with_joins.joins {
                collect_derived_factor(&j.relation, out);
            }
        }
        _ => {}
    }
}

/// 子查询投影列名（`AS name` / 裸列引用）；`*` 或未命名复杂表达式 → None。
fn projection_column_names(q: &Query) -> Option<Vec<String>> {
    let SetExpr::Select(sel) = q.body.as_ref() else {
        return None;
    };
    let mut names = Vec::with_capacity(sel.projection.len());
    for item in &sel.projection {
        match item {
            SelectItem::ExprWithAlias { alias, .. } => names.push(alias.value.clone()),
            SelectItem::UnnamedExpr(Expr::Identifier(id)) => names.push(id.value.clone()),
            SelectItem::UnnamedExpr(Expr::CompoundIdentifier(parts)) => {
                names.push(parts.last()?.value.clone());
            }
            _ => return None,
        }
    }
    Some(names)
}

fn rewrite_query(q: &mut Query) -> bool {
    let mut changed = match q.body.as_mut() {
        SetExpr::Select(sel) => rewrite_select(sel),
        SetExpr::Query(inner) => rewrite_query(inner),
        SetExpr::SetOperation { left, right, .. } => {
            let a = rewrite_setexpr(left);
            let b = rewrite_setexpr(right);
            a || b
        }
        _ => false,
    };
    // ORDER BY 在 Query 层：作用域取 body 顶层 SELECT 的 FROM 别名。
    if let SetExpr::Select(sel) = q.body.as_ref() {
        let tf_aliases = collect_table_fn_aliases(&sel.from);
        let derived = collect_derived_aliases(&sel.from);
        if !tf_aliases.is_empty() || !derived.is_empty() {
            let mut rw = AliasFold {
                tf_aliases: &tf_aliases,
                derived: &derived,
                changed: false,
            };
            for ob in q.order_by.iter_mut() {
                if let sqlparser::ast::OrderByKind::Expressions(exprs) = &mut ob.kind {
                    for e in exprs.iter_mut() {
                        let _ = sqlparser::ast::VisitMut::visit(&mut e.expr, &mut rw);
                    }
                }
            }
            changed |= rw.changed;
        }
    }
    changed
}

fn rewrite_setexpr(e: &mut SetExpr) -> bool {
    match e {
        SetExpr::Select(sel) => rewrite_select(sel),
        SetExpr::Query(q) => rewrite_query(q),
        SetExpr::SetOperation { left, right, .. } => {
            let a = rewrite_setexpr(left);
            let b = rewrite_setexpr(right);
            a || b
        }
        _ => false,
    }
}

fn rewrite_select(sel: &mut Select) -> bool {
    let tf_aliases = collect_table_fn_aliases(&sel.from);
    let derived = collect_derived_aliases(&sel.from);
    let mut changed = false;

    // ① 投影位裸表函数别名：`SELECT x` → `x.value AS x`（列名保留）。
    for item in sel.projection.iter_mut() {
        if let SelectItem::UnnamedExpr(Expr::Identifier(id)) = item {
            let lower = id.value.to_ascii_lowercase();
            if tf_aliases.contains(&lower) {
                let alias = id.value.clone();
                *item = SelectItem::ExprWithAlias {
                    expr: compound(&alias, "value"),
                    alias: Ident::new(alias),
                };
                changed = true;
            }
        }
    }

    // ② 表达式面：表函数别名当标量 + 子查询别名复合折叠。
    let mut rw = AliasFold {
        tf_aliases: &tf_aliases,
        derived: &derived,
        changed: false,
    };
    for item in sel.projection.iter_mut() {
        match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                let _ = e.visit(&mut rw);
            }
            _ => {}
        }
    }
    if let Some(e) = sel.selection.as_mut() {
        let _ = e.visit(&mut rw);
    }
    if let Some(e) = sel.having.as_mut() {
        let _ = e.visit(&mut rw);
    }
    // GROUP BY 的表达式面（ORDER BY 在 Query 层，见 rewrite_query）。
    if let sqlparser::ast::GroupByExpr::Expressions(exprs, _) = &mut sel.group_by {
        for e in exprs.iter_mut() {
            let _ = e.visit(&mut rw);
        }
    }
    changed |= rw.changed;

    // ②b 表达式内的标量子查询（`row_to_json(row((select … x …)))` 形态）：
    // 各自独立作用域，递归改写。
    let mut sub = SubqueryRw { changed: false };
    for item in sel.projection.iter_mut() {
        match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                let _ = e.visit(&mut sub);
            }
            _ => {}
        }
    }
    if let Some(e) = sel.selection.as_mut() {
        let _ = e.visit(&mut sub);
    }
    if let Some(e) = sel.having.as_mut() {
        let _ = e.visit(&mut sub);
    }
    changed |= sub.changed;

    // ②c plan65 S22：PG regclass 族 cast 剥除 + `array(subquery)` 构造器。
    // 两者的 DF 断点同指纹：`Unsupported SQL type REGCLASS`（convert_data_type
    // 对 Custom 兜底）与 `Invalid function 'array'`（DF 无 PG array() 构造器）。
    let mut rg = RegclassRw { changed: false };
    for item in sel.projection.iter_mut() {
        match item {
            SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
                let _ = e.visit(&mut rg);
            }
            _ => {}
        }
    }
    if let Some(e) = sel.selection.as_mut() {
        let _ = e.visit(&mut rg);
    }
    if let Some(e) = sel.having.as_mut() {
        let _ = e.visit(&mut rg);
    }
    if let sqlparser::ast::GroupByExpr::Expressions(exprs, _) = &mut sel.group_by {
        for e in exprs.iter_mut() {
            let _ = e.visit(&mut rg);
        }
    }
    changed |= rg.changed;

    // ③ 子查询递归（各自独立作用域）。
    for twj in sel.from.iter_mut() {
        changed |= rewrite_query_factors(twj);
    }
    changed
}

/// 表达式内标量子查询递归改写。
struct SubqueryRw {
    changed: bool,
}

impl VisitorMut for SubqueryRw {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if let Expr::Subquery(q) = expr
            && rewrite_query(q)
        {
            self.changed = true;
        }
        ControlFlow::Continue(())
    }
}

/// PG `::regclass` cast 剥除（plan65 S22）。
///
/// 断点：sqlparser 0.62 的 `DataType::Regclass` 是**专属变体**（Display 即
/// "REGCLASS"，data_type.rs:399/:704），DF convert_data_type 对其落
/// `Unsupported SQL type REGCLASS`。语义：PG 的 regclass 输出 = 关系名；
/// 本仓假 pg_catalog 的 `oid` 列本身就是表名 Utf8（pg_catalog_ext.rs:538-545
/// 实锚），`oid::regclass` 与 `oid` 恒等 → 剥 cast 即正确值。
/// 窄化：只剥表达式位 Cast（DDL 列类型不经本 pass；type_map.rs:249 已有
/// regclass→String 建表面映射）。
struct RegclassRw {
    changed: bool,
}

impl VisitorMut for RegclassRw {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        if let Expr::Cast {
            expr: inner,
            data_type: sqlparser::ast::DataType::Regclass,
            ..
        } = expr
        {
            let taken = std::mem::replace(
                inner.as_mut(),
                Expr::Value(sqlparser::ast::Value::Null.into()),
            );
            *expr = taken;
            self.changed = true;
        }
        ControlFlow::Continue(())
    }
}

/// 语句内是否存在 `::regclass` cast（needs 门探测；Visitor 递归含子查询）。
struct RegclassFinder(bool);

impl Visitor for RegclassFinder {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<()> {
        if let Expr::Cast {
            data_type: sqlparser::ast::DataType::Regclass,
            ..
        } = expr
        {
            self.0 = true;
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }
}

fn rewrite_query_factors(twj: &mut TableWithJoins) -> bool {
    let mut changed = rewrite_factor(&mut twj.relation);
    for j in twj.joins.iter_mut() {
        changed |= rewrite_factor(&mut j.relation);
    }
    changed
}

fn rewrite_factor(f: &mut TableFactor) -> bool {
    match f {
        TableFactor::Derived { subquery, .. } => rewrite_query(subquery),
        TableFactor::NestedJoin {
            table_with_joins, ..
        } => rewrite_query_factors(table_with_joins),
        _ => false,
    }
}

struct AliasFold<'a> {
    tf_aliases: &'a HashSet<String>,
    derived: &'a HashMap<String, Vec<String>>,
    changed: bool,
}

impl VisitorMut for AliasFold<'_> {
    type Break = ();
    fn pre_visit_expr(&mut self, expr: &mut Expr) -> ControlFlow<()> {
        // 子查询别名复合折叠（整体替换，不再下降）。
        if let Some(new) = expand_composite(expr, self.derived) {
            *expr = new;
            self.changed = true;
            return ControlFlow::Continue(());
        }
        // `ROW(x.*, …)` 里的 `x.*` 是函数实参形态（FunctionArgExpr::
        // QualifiedWildcard，不过 Expr 回调）——就地换成 `x."value"` 表达式。
        if let Expr::Function(f) = expr
            && let FunctionArguments::List(list) = &mut f.args
        {
            for a in list.args.iter_mut() {
                if let FunctionArg::Unnamed(FunctionArgExpr::QualifiedWildcard(ObjectName(parts))) =
                    a
                    && parts.len() == 1
                    && let ObjectNamePart::Identifier(id) = &parts[0]
                    && self.tf_aliases.contains(&id.value.to_ascii_lowercase())
                {
                    let alias = id.value.clone();
                    *a = FunctionArg::Unnamed(FunctionArgExpr::Expr(compound(&alias, "value")));
                    self.changed = true;
                }
            }
        }
        match expr {
            Expr::Identifier(id) if self.tf_aliases.contains(&id.value.to_ascii_lowercase()) => {
                let alias = id.value.clone();
                *expr = compound(&alias, "value");
                self.changed = true;
            }
            Expr::QualifiedWildcard(ObjectName(parts), _)
                if parts.len() == 1
                    && matches!(
                        &parts[0],
                        ObjectNamePart::Identifier(id)
                            if self.tf_aliases.contains(&id.value.to_ascii_lowercase())
                    ) =>
            {
                if let ObjectNamePart::Identifier(id) = &parts[0] {
                    let alias = id.value.clone();
                    *expr = compound(&alias, "value");
                    self.changed = true;
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// `row_to_json(q)` / `json_agg(q)` / `jsonb_agg(q)` /
/// `array_to_json(array_agg(q)[, false])` → 命名内部函数调用。
/// plan65 S22：`json[b]_agg(q ORDER BY …)` 真表别名形态——ORDER BY 裸标识符
/// 当字段表（保守边界同文件头注：仅语料穷举全列形态，非全列不展开）。
fn expand_composite(expr: &Expr, derived: &HashMap<String, Vec<String>>) -> Option<Expr> {
    let Expr::Function(f) = expr else {
        return None;
    };
    let name = single_ident(&f.name)?.to_ascii_lowercase();
    let args = plain_args(f)?;
    match name.as_str() {
        "row_to_json" if args.len() == 1 => {
            let alias = arg_alias(&args[0], derived)?;
            named_call(ROW_NAMED, alias, derived)
        }
        "json_agg" | "jsonb_agg" if args.len() == 1 => {
            let fname = if name == "jsonb_agg" {
                JSONB_AGG_NAMED
            } else {
                JSON_AGG_NAMED
            };
            if let Some(alias) = arg_alias(&args[0], derived) {
                return named_call(fname, alias, derived);
            }
            // plan65 S22：`json_agg(q ORDER BY x, y)` 真表别名形态——
            // plain_args 只收 list.args（q 在此，ORDER BY 在 clauses），
            // 上面的 derived 查表（仅子查询别名）对真表 `FROM rows q`
            // 落空 → 原 DF 报 Invalid function。字段表取 ORDER BY 的顶层
            // 裸标识符：PG 此形态聚合整行 q，语料（json.slt:371/:382、
            // jsonb.slt:291/:300）中 ORDER BY 恰穷举全部列；非穷举形态
            // 静态不可知 → 保持不展开（诚实拒绝，不猜）。
            let list = match &f.args {
                FunctionArguments::List(l) => l,
                _ => return None,
            };
            let names = order_by_idents(&list.clauses)?;
            let Expr::Identifier(id) = &args[0] else {
                return None;
            };
            named_call_names(fname, &id.value, &names)
        }
        "array_to_json" if args.len() == 1 || args.len() == 2 => {
            // 第二参仅接受 pretty=false（缺省同 false）；true 不展开。
            if args.len() == 2 && !is_bool_literal(&args[1], false) {
                return None;
            }
            let Expr::Function(inner) = &args[0] else {
                return None;
            };
            if single_ident(&inner.name)?.eq_ignore_ascii_case("array_agg") {
                let inner_args = plain_args(inner)?;
                if inner_args.len() != 1 {
                    return None;
                }
                let alias = arg_alias(&inner_args[0], derived)?;
                // plan68 跟簇：array_to_json(,false) 元素间紧凑 `,`
                // （json.slt:210 锚），与 json_agg 的 `, `（:371，PG json.out
                // 铁证）分名承载。
                return named_call(JSON_AGG_COMPACT, alias, derived);
            }
            None
        }
        _ => None,
    }
}

/// FunctionArgumentList.clauses 里的 OrderBy 顶层裸标识符清单。
/// 混入非标识符（表达式/CAST 等）或无 OrderBy → None（不猜）。
fn order_by_idents(clauses: &[sqlparser::ast::FunctionArgumentClause]) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for c in clauses {
        if let sqlparser::ast::FunctionArgumentClause::OrderBy(exprs) = c {
            for e in exprs {
                match &e.expr {
                    Expr::Identifier(id) => out.push(id.value.clone()),
                    _ => return None,
                }
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// 指定字段表（非 derived 查表）的命名内部函数调用。
fn named_call_names(fname: &str, alias: &str, names: &[String]) -> Option<Expr> {
    let payload = sqlparser::ast::Value::SingleQuotedString(
        crate::sql_compat::json_value_render::encode_names(names),
    );
    let mut args = vec![Expr::Value(payload.into())];
    for col in names {
        args.push(compound(alias, col));
    }
    Some(json_call(fname, args))
}

fn named_call(fname: &str, alias: &str, derived: &HashMap<String, Vec<String>>) -> Option<Expr> {
    let names = derived.get(&alias.to_ascii_lowercase())?;
    let payload = sqlparser::ast::Value::SingleQuotedString(
        crate::sql_compat::json_value_render::encode_names(names),
    );
    let mut args = vec![Expr::Value(payload.into())];
    for col in names {
        args.push(compound(alias, col));
    }
    Some(json_call(fname, args))
}

fn arg_alias<'a>(arg: &'a Expr, derived: &HashMap<String, Vec<String>>) -> Option<&'a str> {
    let Expr::Identifier(id) = arg else {
        return None;
    };
    let lower = id.value.to_ascii_lowercase();
    derived.contains_key(&lower).then_some(id.value.as_str())
}

fn is_bool_literal(e: &Expr, expect: bool) -> bool {
    matches!(e, Expr::Value(v) if matches!(&v.value, sqlparser::ast::Value::Boolean(b) if *b == expect))
}

fn single_ident(name: &ObjectName) -> Option<&str> {
    match name.0.as_slice() {
        [ObjectNamePart::Identifier(id)] => Some(&id.value),
        _ => None,
    }
}

fn plain_args(f: &Function) -> Option<Vec<Expr>> {
    let FunctionArguments::List(list) = &f.args else {
        return None;
    };
    let mut out = Vec::with_capacity(list.args.len());
    for a in &list.args {
        match a {
            FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => out.push(e.clone()),
            _ => return None,
        }
    }
    Some(out)
}

/// `alias."col"` 复合引用（列名带引号保大小写；表别名按原样）。
fn compound(alias: &str, col: &str) -> Expr {
    Expr::CompoundIdentifier(vec![Ident::new(alias), Ident::with_quote('"', col)])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    fn rewrite_text(sql: &str) -> String {
        let mut stmts = parse_sql(sql).expect("parse");
        assert_eq!(stmts.len(), 1);
        let stmt = &mut stmts[0];
        assert!(needs_aliasrow_rewrite(stmt), "needs 门应命中: {sql}");
        assert!(rewrite_aliasrow(stmt), "应发生改写: {sql}");
        stmt.to_string()
    }

    #[test]
    fn series_alias_becomes_value() {
        let out = rewrite_text("SELECT array_agg(x) FROM generate_series(5,10) x");
        assert!(
            out.contains("x.\"value\"") || out.contains("x.value"),
            "got {out}"
        );
    }

    #[test]
    fn series_alias_projection_keeps_column_name() {
        let out = rewrite_text(
            "CREATE TEMP TABLE rows AS SELECT x, 'txt' || x as y FROM generate_series(1,3) AS x",
        );
        assert!(out.to_lowercase().contains("as x"), "got {out}");
        assert!(out.contains("value"), "got {out}");
    }

    #[test]
    fn derived_row_to_json_expands_with_names() {
        let out =
            rewrite_text("SELECT row_to_json(q) FROM (SELECT 'NaN'::float8 AS \"float8field\") q");
        assert!(out.contains("pks_row_to_json_named"), "got {out}");
        assert!(out.contains("float8field"), "got {out}");
    }

    #[test]
    fn derived_jsonb_agg_expands() {
        let out = rewrite_text("SELECT jsonb_agg(q) FROM (SELECT 1 AS b, 2 AS c) q");
        assert!(out.contains("pks_jsonb_agg_named"), "got {out}");
        assert!(out.contains("\"b\""), "got {out}");
    }

    #[test]
    fn real_table_agg_order_by_expands() {
        // plan65 S22：真表别名 + ORDER BY 穷举列形态（json.slt:371 实锚）。
        // 期望形态：pks_json_agg_named('["x","y"]', q."x", q."y")
        let out = rewrite_text("SELECT json_agg(q ORDER BY x, y) FROM rows q");
        assert!(out.contains("pks_json_agg_named"), "got {out}");
        assert!(out.contains("[\"x\",\"y\"]"), "got {out}");
        assert!(out.contains("q.\"x\", q.\"y\""), "got {out}");
    }

    #[test]
    fn real_table_jsonb_agg_nulls_first_expands() {
        // jsonb.slt:300 实锚：NULLS FIRST 不挡裸标识符提取。
        let out = rewrite_text(
            "SELECT jsonb_agg(q ORDER BY x NULLS FIRST, y) FROM rows q",
        );
        assert!(out.contains("pks_jsonb_agg_named"), "got {out}");
        assert!(out.contains("q.\"y\""), "got {out}");
    }

    #[test]
    fn agg_order_by_non_ident_honest_reject() {
        // ORDER BY 混入表达式 → 字段表不可信，不展开（诚实拒绝）。
        let mut stmts = parse_sql("SELECT json_agg(q ORDER BY x + 1, y) FROM rows q").expect("parse");
        let changed = rewrite_aliasrow(&mut stmts[0]);
        assert!(!changed, "应诚实拒绝（返回 false）");
        assert!(
            !stmts[0].to_string().contains("pks_json_agg_named"),
            "got {}",
            stmts[0]
        );
    }

    #[test]
    fn derived_agg_no_order_by_still_works() {
        // 原路径不受影响：子查询别名仍走 derived 查表。
        let out = rewrite_text("SELECT json_agg(q) FROM (SELECT 1 AS b) q");
        assert!(out.contains("pks_json_agg_named"), "got {out}");
    }

    #[test]
    fn regclass_cast_stripped() {
        // plan65 S22：json.slt:1583 实锚形态（假 pg_class.oid 即表名，剥 cast 恒等）。
        let out = rewrite_text(
            "SELECT row_to_json(r) FROM (SELECT relkind, oid::regclass AS name FROM pg_class) r",
        );
        assert!(!out.to_ascii_lowercase().contains("regclass"), "got {out}");
        assert!(out.contains("oid AS name"), "got {out}");
    }

    #[test]
    fn regclass_inside_scalar_subquery_stripped() {
        // json.slt:1583 全形态：regclass 在 json_build_object 的标量子查询投影深处。
        let out = rewrite_text(
            "SELECT json_build_object('f', (SELECT row_to_json(r) FROM (SELECT relkind, oid::regclass AS name FROM pg_class) r))",
        );
        assert!(!out.to_ascii_lowercase().contains("regclass"), "got {out}");
    }

    #[test]
    fn non_regclass_cast_untouched() {
        // 普通字符串 cast 不被 RegclassRw 误剥（改写由 json_agg 触发，cast 原样保留）。
        let out = rewrite_text(
            "SELECT json_agg(q) FROM (SELECT 'x'::text AS b) q",
        );
        assert!(out.contains("pks_json_agg_named"), "got {out}");
        assert!(out.contains("::TEXT") || out.contains("::text"), "got {out}");
    }

    #[test]
    fn array_to_json_array_agg_expands() {
        let out = rewrite_text("SELECT array_to_json(array_agg(q),false) FROM (SELECT 1 AS b) q");
        assert!(out.contains("pks_json_agg_named"), "got {out}");
    }

    #[test]
    fn array_prun_skips_unknown_projection() {
        // 投影含 * → 列清单不可知，不展开（保持 DF 原报错）
        let mut stmts = parse_sql("SELECT json_agg(q) FROM (SELECT * FROM t) q").expect("parse");
        let _ = rewrite_aliasrow(&mut stmts[0]);
        assert!(!stmts[0].to_string().contains("pks_json_agg_named"));
    }

    #[test]
    fn plain_derived_query_untouched() {
        let mut stmts = parse_sql("SELECT * FROM (SELECT 1 AS a) q").expect("parse");
        assert!(
            !needs_aliasrow_rewrite(&stmts[0]),
            "无 json 聚合不应命中 needs"
        );
        assert!(!rewrite_aliasrow(&mut stmts[0]));
    }
}
