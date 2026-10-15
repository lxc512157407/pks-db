//! 相关标量子查询 decorrelation 改写（select1 主族，2026-10-05）。
//!
//! ## 背景
//! DF 54/55 物理计划器只收集**非相关**标量子查询（`collect_scalar_subqueries`
//! 的 `outer_ref_columns.is_empty()` 门），投影位的相关标量子查询（select1-3
//! 语料 ~5000 条）一律 "not implemented"；LATERAL 路径的 decorrelate 规则对
//! `count(*) + 相关谓词` 形态同样失败（探针实证，见 §9.3.3 台账）。
//!
//! ## 改写（等价形态手验：probe_decorrelation_full_shape 三形态值全对）
//! ```sql
//! SELECT a, (SELECT count(*) FROM t1 x WHERE x.b < t1.b) FROM t1
//! ```
//! →
//! ```sql
//! WITH __pks_base AS (SELECT *, ROW_NUMBER() OVER () AS __pks_rn FROM t1),
//!      __pks_sq0 AS (SELECT b.__pks_rn AS __pks_sq0_rn, count(*) AS __pks_sq0
//!                    FROM __pks_base b JOIN t1 x ON x.b < b.b
//!                    GROUP BY b.__pks_rn)
//! SELECT b.a, COALESCE(__pks_sq0.__pks_sq0, 0) FROM __pks_base b
//! LEFT JOIN __pks_sq0 ON __pks_sq0.__pks_sq0_rn = b.__pks_rn
//! ```
//!
//! ## 约束（不满足则不改写，保持诚实报错——宁报错不误值）
//! - 只处理**顶层 SELECT 投影位**的裸相关标量子查询；外层须单表 FROM
//!   （可带别名）、无 JOIN、无既有 CTE、无 GROUP BY/HAVING/DISTINCT。
//! - 子查询 = 单表（可带别名）+ 可选 WHERE + 单聚合投影
//!   （count(*)/count(col)/sum|min|max|avg(col)）+ 无 GROUP/HAVING/ORDER。
//! - WHERE 须为空或**纯相关合取**：每个合取项是 `内表列 六比较 外表列`
//!   （或反向）；不允许内表列 vs 常量以外的混合（常量比较本改写不搬移，
//!   留在子查询 WHERE 里同样不支持——parse 阶段直接拒绝，保持原报错）。
//! - 外层引用改写 = 文本前缀替换（`外表限定.` → `b.`），含字符串字面量的
//!   表达式不替换（保守跳过整个子查询）。
//! - count → COALESCE(...,0)（无匹配行 = 0）；sum/min/max/avg 保持 NULL。
//! - 语义等价锚点：`scalar_subquery_decorrelation_rewrites`（值级断言）。

use sqlparser::ast::{
    BinaryOperator, Expr, FunctionArg, FunctionArgExpr, GroupByExpr, Query, SelectItem, SetExpr,
    Statement, TableFactor, UnaryOperator,
};

const BASE_CTE: &str = "__pks_base";
const RN_COL: &str = "__pks_rn";

/// 顶层 SELECT 上下文（FROM 单表，可带别名）。
struct OuterCtx {
    table: String,
    alias: Option<String>,
}

impl OuterCtx {
    fn from_select(sel: &sqlparser::ast::Select) -> Option<Self> {
        if sel.from.len() != 1 || !sel.from[0].joins.is_empty() {
            return None;
        }
        let twj = &sel.from[0];
        let (table, alias) = match &twj.relation {
            TableFactor::Table { name, alias, .. } => {
                let s = name.to_string();
                let leaf = s.rsplit('.').next().unwrap_or(&s).to_string();
                (leaf, alias.as_ref().map(|a| a.name.value.clone()))
            }
            _ => return None,
        };
        Some(OuterCtx { table, alias })
    }

    /// 外表限定符（别名优先——谓词里用别名引用）。
    fn qualifier(&self) -> &str {
        self.alias.as_deref().unwrap_or(&self.table)
    }

    fn is_outer_qualifier(&self, q: &str) -> bool {
        q == self.table || self.alias.as_deref() == Some(q)
    }
}

/// 已解析的相关聚合子查询。
struct CorrelatedAggregate {
    inner_table: String,
    inner_alias: String,
    /// 合取谓词（原样 AST）
    conjuncts: Vec<Expr>,
    /// 聚合名（小写）
    agg: String,
    /// 聚合参数文本（None = `*`）
    agg_arg: Option<String>,
    /// false = 非相关（WHERE 仅内表/常量比较，如 EXISTS(SELECT 1 ... WHERE x.b<t1.b
    /// 里外引用 / 或无 WHERE）——B63 扩围：EXISTS 语义改写需要同款解析。
    correlated: bool,
}

impl CorrelatedAggregate {
    fn parse(sq: &Query, outer: &OuterCtx) -> Option<Self> {
        Self::parse_with(sq, outer, false)
    }

    /// `allow_uncorrelated=true`：EXISTS/CASE 改写路径允许非相关形态
    /// （无外表引用的单聚合子查询——投影位主族不用，避免抢 DF 原生支持的活）。
    fn parse_with(sq: &Query, outer: &OuterCtx, allow_uncorrelated: bool) -> Option<Self> {
        Self::parse_impl(sq, outer, allow_uncorrelated, false)
    }

    /// `for_exists=true`：EXISTS 形态——投影不要求聚合（`SELECT 1` 常量即
    /// 合法，EXISTS 语义只消费 WHERE 合取；聚合/别名检查整段跳过）。
    fn parse_for_exists(sq: &Query, outer: &OuterCtx) -> Option<Self> {
        Self::parse_impl(sq, outer, true, true)
    }

    fn parse_impl(
        sq: &Query,
        outer: &OuterCtx,
        allow_uncorrelated: bool,
        for_exists: bool,
    ) -> Option<Self> {
        if sq.with.is_some() {
            return None;
        }
        let SetExpr::Select(sel) = &*sq.body else {
            return None;
        };
        // 单投影聚合（EXISTS 形态跳过：SELECT 1 常量投影合法，语义只用 WHERE）
        let (agg, agg_arg) = if for_exists {
            ("count".to_string(), None)
        } else {
            let agg_expr = match sel.projection.first()? {
                SelectItem::UnnamedExpr(Expr::Function(f)) => f,
                _ => return None,
            };
            let agg = agg_expr.name.to_string().to_lowercase();
            if !matches!(agg.as_str(), "count" | "sum" | "min" | "max" | "avg") {
                return None;
            }
            if agg_expr.filter.is_some() || !agg_expr.within_group.is_empty() || agg_expr.over.is_some() {
                return None;
            }
            let list = match &agg_expr.args {
                sqlparser::ast::FunctionArguments::List(l) => l,
                _ => return None,
            };
            if list.duplicate_treatment.is_some() || !list.clauses.is_empty() {
                return None;
            }
            let agg_arg = match list.args.first() {
                None => return None,
                Some(FunctionArg::Unnamed(FunctionArgExpr::Wildcard)) => None,
                Some(FunctionArg::Unnamed(FunctionArgExpr::Expr(e))) if expr_is_plain(e) => {
                    Some(e.to_string())
                }
                _ => return None,
            };
            if agg_arg.is_none() && agg != "count" {
                return None; // sum/min/max/avg 必须有参数
            }
            (agg, agg_arg)
        };
        // 子查询 FROM：单表，可带别名
        if sel.from.len() != 1 || !sel.from[0].joins.is_empty() {
            return None;
        }
        let twj = &sel.from[0];
        let (inner_table, inner_alias) = match &twj.relation {
            TableFactor::Table { name, alias, .. } => {
                let s = name.to_string();
                let leaf = s.rsplit('.').next().unwrap_or(&s).to_string();
                (leaf, alias.as_ref().map(|a| a.name.value.clone()))
            }
            _ => return None,
        };
        let inner_alias = inner_alias.unwrap_or_else(|| inner_table.clone());
        match &sel.group_by {
            GroupByExpr::Expressions(e, _) if e.is_empty() => {}
            _ => return None,
        }
        if sel.having.is_some() || sel.distinct.is_some() {
            return None;
        }
        // WHERE：拆合取。B63 扩围两档：
        // - 相关形态：每个合取项是「内表列 六比较 外表列」（或反向）——改写为
        //   rn 基座 JOIN（每行独立聚合）；
        // - 非相关形态：合取项不含外表引用（仅内表/常量——含 `x.b<t1.b` 型
        //   外引用的同款混排）→ EXISTS 语义改写用（整表聚合一次 CROSS JOIN）。
        // 混合了外表引用但形态不合法（如外表列 vs 常量）仍拒绝。
        let mut conjuncts = Vec::new();
        if let Some(w) = &sel.selection {
            flatten_and(w, &mut conjuncts);
        }
        let mut correlated = false;
        for c in &conjuncts {
            let Expr::BinaryOp { left, right, op } = c else {
                return None;
            };
            if !matches!(
                op,
                BinaryOperator::Gt
                    | BinaryOperator::GtEq
                    | BinaryOperator::Lt
                    | BinaryOperator::LtEq
                    | BinaryOperator::Eq
                    | BinaryOperator::NotEq
            ) {
                return None;
            }
            let lq = col_qualifier(left);
            let rq = col_qualifier(right);
            match (lq, rq) {
                (Some(lq), Some(rq)) if lq == inner_alias && outer.is_outer_qualifier(&rq) => {
                    correlated = true;
                }
                (Some(lq), Some(rq)) if outer.is_outer_qualifier(&lq) && rq == inner_alias => {
                    correlated = true;
                }
                // 非相关合取项：两侧都不是外表引用（内表列 vs 内表列/常量）
                (lq, rq)
                    if !lq.as_deref().is_some_and(|q| outer.is_outer_qualifier(q))
                        && !rq.as_deref().is_some_and(|q| outer.is_outer_qualifier(q)) => {}
                _ => return None,
            }
        }
        // 投影位主族维持原门槛：必须相关（非相关投影子查询 DF 原生支持，
        // 不经本模块；correlated=false 的解析结果仅供 EXISTS/CASE 改写消费）。
        if !correlated && !allow_uncorrelated {
            return None;
        }
        Some(CorrelatedAggregate {
            inner_table,
            inner_alias,
            conjuncts,
            agg,
            agg_arg,
            correlated,
        })
    }
}

/// 表达式是否为「可安全文本化的_plain」形态（列引用/数字/字符串）——
/// 聚合参数只接受这些（算术或函数聚合参数本改写不支持，保持原报错）。
fn expr_is_plain(e: &Expr) -> bool {
    matches!(
        e,
        Expr::Identifier(_) | Expr::CompoundIdentifier(_) | Expr::Value(_)
    )
}

/// 合取展平（递归 AND）。
fn flatten_and(e: &Expr, out: &mut Vec<Expr>) {
    if let Expr::BinaryOp {
        op: BinaryOperator::And,
        left,
        right,
    } = e
    {
        flatten_and(left, out);
        flatten_and(right, out);
    } else {
        out.push(e.clone());
    }
}

/// `q.col` 复合标识符的限定符。
fn col_qualifier(e: &Expr) -> Option<String> {
    if let Expr::CompoundIdentifier(parts) = e {
        if parts.len() == 2 {
            return Some(parts[0].value.clone());
        }
    }
    None
}

/// 语句是否含可改写形态（便宜前置判定）。
pub(crate) fn has_decorrelatable_subquery(stmt: &Statement) -> bool {
    let Statement::Query(q) = stmt else {
        return false;
    };
    if q.with.is_some() {
        return false;
    }
    let SetExpr::Select(sel) = &*q.body else {
        return false;
    };
    let Some(outer) = OuterCtx::from_select(sel) else {
        return false;
    };
    if !matches!(&sel.group_by, GroupByExpr::Expressions(e, _) if e.is_empty())
        || sel.having.is_some()
        || sel.distinct.is_some()
    {
        return false;
    }
    // 🔴 WHERE 含子查询（EXISTS/IN/标量）时放弃改写（select1 L6931 实锤）：
    // 投影位改走 LEFT JOIN 后，WHERE 里的相关子查询与 JOIN 组合触发 DF
    // type_coercion（"Int64 is not Struct"——比原 not implemented 更难诊断）。
    // 保持原语句走原生路径（诚实报错），不引入新错误形态。
    if sel
        .selection
        .as_ref()
        .is_some_and(crate::router_utils::expr_has_subquery)
    {
        return false;
    }
    sel.projection.iter().any(|item| match item {
        // plan62 F-04② 协作形态：df_compat 撞名改写（跑在本模块之前）会把
        // 无名标量子查询投影变成 ExprWithAlias{Subquery, __pks_dupN}——两种
        // 形态都可改写（别名回填到改写投影）。
        SelectItem::UnnamedExpr(Expr::Subquery(sq)) => {
            CorrelatedAggregate::parse(sq, &outer).is_some()
        }
        SelectItem::ExprWithAlias { expr: Expr::Subquery(sq), .. } => {
            CorrelatedAggregate::parse(sq, &outer).is_some()
        }
        _ => false,
    })
}

/// 表达式文本化并把外表限定引用统一改为 `b.` 前缀。
/// 含字符串字面量时返回 None（保守：调用方放弃该部分改写）。
fn render_with_base_refs(e: &Expr, outer_qual: &str) -> Option<String> {
    let text = e.to_string();
    if text.contains('\'') {
        return None;
    }
    let prefix = format!("{outer_qual}.");
    Some(text.replace(&prefix, "b."))
}

/// 执行改写。返回是否发生改动（调用方重渲染文本，AST/文本同源分发）。
pub(crate) fn rewrite_decorrelated(stmt: &mut Statement) -> bool {
    if !has_decorrelatable_subquery(stmt) {
        return false;
    }
    let Statement::Query(q) = stmt else {
        return false;
    };
    let SetExpr::Select(sel) = &*q.body else {
        return false;
    };
    let Some(outer) = OuterCtx::from_select(sel) else {
        return false;
    };
    let outer_qual = outer.qualifier().to_string();

    let mut cte_defs: Vec<String> = Vec::new();
    let mut join_clauses: Vec<String> = Vec::new();
    // plan62 F-04②：投影改写产物拆 (表达式, 别名) 两元——ORDER BY 位置
    // 引用展开只取表达式（别名进 ORDER BY 是语法错误，产物 parse 失败实锤）。
    let mut proj_items: Vec<(String, Option<String>)> = Vec::new();

    for item in &sel.projection {
        // plan62 F-04②：兼容 df_compat 撞名改写后的别名形态——别名回填到
        // 改写投影（`... AS __pks_dupN`），与撞名机制协作（别名不同名不撞）。
        let (subq, alias): (&sqlparser::ast::Query, Option<&sqlparser::ast::Ident>) = match item {
            SelectItem::UnnamedExpr(Expr::Subquery(sq)) => (sq.as_ref(), None),
            SelectItem::ExprWithAlias { expr: Expr::Subquery(sq), alias } => {
                (sq.as_ref(), Some(alias))
            }
            other => {
                let t = other.to_string();
                if t.contains('\'') {
                    return false; // 字符串字面量：保守放弃整条改写
                }
                proj_items.push((t.replace(&format!("{outer_qual}."), "b."), None));
                continue;
            }
        };
        let Some(corr) = CorrelatedAggregate::parse(subq, &outer) else {
            // 解析中途失败（与 has 判定不一致的防御）：保持原样
            proj_items.push((item.to_string(), None));
            continue;
        };
        let sq_name = format!("__pks_sq{}", cte_defs.len());
        let rn_alias = format!("{sq_name}_rn");

        // 聚合文本
        let agg_text = match (&corr.agg[..], &corr.agg_arg) {
            ("count", None) => "count(*)".to_string(),
            (_, Some(a)) => format!("{}({})", corr.agg, a),
            _ => return false,
        };

        // JOIN ON 合取（外表引用 → b.）
        let mut on_parts: Vec<String> = Vec::new();
        for c in &corr.conjuncts {
            match render_with_base_refs(c, &outer_qual) {
                Some(t) => on_parts.push(t),
                None => return false,
            }
        }
        let on_text = if on_parts.is_empty() {
            "TRUE".to_string()
        } else {
            on_parts.join(" AND ")
        };

        // JOIN 目标：显式别名时 `表 别名`，否则裸表名
        let join_target = if corr.inner_alias == corr.inner_table {
            corr.inner_table.clone()
        } else {
            format!("{} {}", corr.inner_table, corr.inner_alias)
        };

        cte_defs.push(format!(
            "{sq_name} AS (SELECT b.{RN_COL} AS {rn_alias}, {agg_text} AS {sq_name} \
             FROM {BASE_CTE} b JOIN {join_target} ON {on_text} GROUP BY b.{RN_COL})"
        ));
        join_clauses.push(format!(
            "LEFT JOIN {sq_name} ON {sq_name}.{rn_alias} = b.{RN_COL}"
        ));
        let expr_text = if corr.agg == "count" {
            format!("COALESCE({sq_name}.{sq_name}, 0)")
        } else {
            format!("{sq_name}.{sq_name}")
        };
        // plan62 F-04②：df_compat 别名形态回填（表达式/别名分离存储，
        // ORDER BY 位置引用展开只取表达式）
        proj_items.push((expr_text, alias.map(|a| a.value.clone())));
    }

    if cte_defs.is_empty() {
        return false;
    }

    // LIMIT/OFFSET（Query 级）原样透传——渲染文本回填
    let limit_text = match &q.limit_clause {
        Some(lc) => format!(" {lc}"),
        None => String::new(),
    };

    // 外层 WHERE / ORDER BY 原样（外表面引用改 b.）。🔴 ORDER BY 位置引用
    //（`ORDER BY 1`）必须解析为对应投影文本——字面量 `1` 是常量排序 no-op
    //（select1 mismatch 实锤：期望 [0,1] 输出 [1,0]，ORDER BY 完全失效）。
    let where_text = match &sel.selection {
        Some(w) => match render_with_base_refs(w, &outer_qual) {
            Some(t) => format!(" WHERE {t}"),
            None => return false,
        },
        None => String::new(),
    };
    // 🔴 ORDER BY 装在 Query 级（sqlparser 0.62：Query.order_by，Select 级
    // sort_by 恒空——首版改写静默丢 ORDER BY，select1 mismatch 实锤：
    // 期望 [0,1] 输出 [1,0]）。位置引用（ORDER BY 1）解析为对应投影文本。
    let order_items: &[sqlparser::ast::OrderByExpr] = match &q.order_by {
        Some(ob) => match &ob.kind {
            sqlparser::ast::OrderByKind::All(_) => return false,
            sqlparser::ast::OrderByKind::Expressions(es) => es,
        },
        None => &[],
    };
    let order_text = if !order_items.is_empty() {
        let mut items: Vec<String> = Vec::new();
        for o in order_items {
            let is_pos_ref = matches!(
                &o.expr,
                Expr::Value(v) if v.value.to_string().chars().all(|c| c.is_ascii_digit()) && !v.value.to_string().is_empty()
            );
            let base_text = if is_pos_ref {
                let idx: usize = o.expr.to_string().parse().unwrap_or(0);
                if idx == 0 || idx > proj_items.len() {
                    return false; // 越界位置引用：放弃改写
                }
                proj_items[idx - 1].0.clone()
            } else {
                let t = o.expr.to_string();
                if t.contains('\'') {
                    return false;
                }
                t.replace(&format!("{outer_qual}."), "b.")
            };
            let dir = match o.options.asc {
                Some(true) => " ASC",
                Some(false) => " DESC",
                None => "",
            };
            let nulls = match &o.options.nulls_first {
                Some(true) => " NULLS FIRST",
                Some(false) => " NULLS LAST",
                None => "",
            };
            items.push(format!("{base_text}{dir}{nulls}"));
        }
        format!(" ORDER BY {}", items.join(", "))
    } else {
        String::new()
    };

    let sql = format!(
        "WITH {BASE_CTE} AS (SELECT *, ROW_NUMBER() OVER () AS {RN_COL} FROM {table}), {ctes} \
         SELECT {projs} FROM {BASE_CTE} b {joins}{tail}",
        table = outer.table,
        ctes = cte_defs.join(", "),
        projs = proj_items
            .iter()
            .map(|(e, a)| match a {
                Some(name) => format!("{e} AS {name}"),
                None => e.clone(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        joins = join_clauses.join(" "),
        tail = format!("{where_text}{order_text}{limit_text}"),
    );

    // 重新解析为 AST（文本即真理：DSQP/DF 双路径同源）
    match crate::sql_compat::parser::parse_sql(&sql) {
        Ok(mut stmts) if stmts.len() == 1 => {
            *stmt = stmts.swap_remove(0);
            true
        }
        other => {
            let _ = other;
            false // 改写产物不可解析：放弃改写，保持原语句（诚实报错）
        }
    }
}

// ══════════════════════════════════════════════════════════════════
// B63 扩围（BATCH-66 §二.3 侦察 → 三形态）：WHERE 内 EXISTS（106 条）、
// WHERE 内标量子查询（30 条族）、CASE 分支内嵌子查询（131 条）。
// v6b 台账 237 条 ScalarSubquery exec_err 的主体。
//
// 手法与投影位主族同款（文本管线 + 重解析），差别在触发位：
// - EXISTS(SELECT 1 FROM t1 x WHERE 相关合取) [AND 其他谓词...]
//   → `COALESCE(__pks_exN.cnt, 0) > 0`（rn 基座 count CTE，NOT EXISTS → `= 0`）
// - CASE WHEN c > (SELECT avg(c) FROM t1) THEN ...（非相关单聚合）
//   → 常量 CTE + CROSS JOIN（整表聚合一次）
// - CASE 分支里的相关聚合 → rn 基座 CTE + LEFT JOIN（与投影位同构）
// 全部走既有"改写产物 parse 失败即放弃"的兜底。
// ══════════════════════════════════════════════════════════════════

/// B63：WHERE 内 EXISTS / 标量子查询的改写入口（投影位主族之后调用）。
/// 外层约束与主族一致（单表 FROM / 无 CTE / 无 GROUP/HAVING/DISTINCT），
/// 但 WHERE 允许子查询与普通谓词合取混排（主族在此直接放弃）。
pub(crate) fn rewrite_where_subqueries(stmt: &mut Statement) -> bool {
    let Statement::Query(q) = stmt else { return false };
    if q.with.is_some() {
        return false;
    }
    let SetExpr::Select(sel) = &mut *q.body else { return false };
    let Some(outer) = OuterCtx::from_select(sel) else { return false };
    let Some(selection) = sel.selection.take() else { return false };

    let outer_qual = outer.qualifier().to_string();
    let mut cte_defs: Vec<String> = Vec::new();
    let mut join_clauses: Vec<String> = Vec::new();
    let mut const_defs: Vec<String> = Vec::new();
    let mut const_joins: Vec<String> = Vec::new();

    // WHERE 合取逐项改写（非合取形态 = 单个谓词，同管线处理）
    let mut conjuncts: Vec<Expr> = Vec::new();
    flatten_and(&selection, &mut conjuncts);
    let mut out_parts: Vec<String> = Vec::new();
    let mut any = false;
    for c in &conjuncts {
        match rewrite_one_where_conjunct(
            c,
            &outer,
            &outer_qual,
            &mut cte_defs,
            &mut join_clauses,
            &mut const_defs,
            &mut const_joins,
        ) {
            Some(t) => {
                any = true;
                out_parts.push(t);
            }
            // 非子查询谓词或不可改写形态：原样文本化（外引用 → b.）；
            // 含子查询且顶层改写不了（OR 链嵌子查询等）→ 谓词树递归改写
            //（B77：EXISTS/标量子查询在 AND/OR 树任意位置替换，与合取位置无关）；
            // 递归也改不动（含字符串字面量/未知子查询形态）→ 整体放弃
            None => {
                if contains_subquery(c) {
                    match rewrite_predicate_tree(c, &outer, &outer_qual, &mut cte_defs, &mut join_clauses, &mut const_defs, &mut const_joins) {
                        Some(t) => {
                            any = true;
                            out_parts.push(t);
                        }
                        None => {
                            restore_selection(sel, &selection, &conjuncts);
                            return false;
                        }
                    }
                } else {
                    match render_with_base_refs(c, &outer_qual) {
                        Some(t) => out_parts.push(t),
                        None => {
                            restore_selection(sel, &selection, &conjuncts);
                            return false;
                        }
                    }
                }
            }
        }
    }
    if !any {
        restore_selection(sel, &selection, &conjuncts);
        return false;
    }

    // LIMIT/ORDER 透传（与主族同款约束：位置引用投影文本展开不适用——
    // 本路径不改投影，ORDER BY 原样 b. 前缀替换）
    let limit_text = match &q.limit_clause {
        Some(lc) => format!(" {lc}"),
        None => String::new(),
    };
    let order_text = match &q.order_by {
        Some(ob) => match &ob.kind {
            sqlparser::ast::OrderByKind::All(_) => {
                restore_selection(sel, &selection, &conjuncts);
                return false;
            }
            sqlparser::ast::OrderByKind::Expressions(es) => {
                let mut items = Vec::new();
                for o in es {
                    let t = o.expr.to_string();
                    if t.contains('\'') {
                        restore_selection(sel, &selection, &conjuncts);
                        return false;
                    }
                    items.push(t.replace(&format!("{outer_qual}."), "b."));
                }
                format!(" ORDER BY {}", items.join(", "))
            }
        },
        None => String::new(),
    };

    // 投影位逐项：裸相关标量子查询 → 同款 rn CTE + LEFT JOIN（主族逻辑并入——
    // WHERE 含子查询的语句主族会弃改，第二波必须接管投影位，否则子查询文本
    // 原样留在投影里引用 b. 作用域外别名 → type_coercion）；其他项文本透传。
    let mut proj_parts: Vec<String> = Vec::new();
    for item in &sel.projection {
        let (subq, alias): (&sqlparser::ast::Query, Option<&sqlparser::ast::Ident>) = match item {
            SelectItem::UnnamedExpr(Expr::Subquery(sq)) => (sq.as_ref(), None),
            SelectItem::ExprWithAlias { expr: Expr::Subquery(sq), alias } => (sq.as_ref(), Some(alias)),
            other => {
                let t = other.to_string();
                if t.contains('\'') {
                    restore_selection(sel, &selection, &conjuncts);
                    return false;
                }
                proj_parts.push(t.replace(&format!("{outer_qual}."), "b."));
                continue;
            }
        };
        // 只接管相关形态（CorrelatedAggregate::parse 主门槛）；
        // 非相关投影子查询 DF 原生支持，原样透传（连同常量 CTE 无关）。
        let Some(corr) = CorrelatedAggregate::parse(subq, &outer) else {
            let t = item.to_string();
            if t.contains('\'') {
                restore_selection(sel, &selection, &conjuncts);
                return false;
            }
            proj_parts.push(t.replace(&format!("{outer_qual}."), "b."));
            continue;
        };
        let sq_name = format!("__pks_sq{}", cte_defs.len());
        let rn_alias = format!("{sq_name}_rn");
        let mut on_parts = Vec::new();
        for c in &corr.conjuncts {
            match render_with_base_refs(c, &outer_qual) {
                Some(t) => on_parts.push(t),
                None => {
                    restore_selection(sel, &selection, &conjuncts);
                    return false;
                }
            }
        }
        let on_text = if on_parts.is_empty() {
            "TRUE".to_string()
        } else {
            on_parts.join(" AND ")
        };
        let join_target = if corr.inner_alias == corr.inner_table {
            corr.inner_table.clone()
        } else {
            format!("{} {}", corr.inner_table, corr.inner_alias)
        };
        let agg_text = match (&corr.agg[..], &corr.agg_arg) {
            ("count", None) => "count(*)".to_string(),
            (_, Some(a)) => format!("{}({})", corr.agg, a),
            _ => {
                restore_selection(sel, &selection, &conjuncts);
                return false;
            }
        };
        cte_defs.push(format!(
            "{sq_name} AS (SELECT b.{RN_COL} AS {rn_alias}, {agg_text} AS {sq_name} \
             FROM {BASE_CTE} b JOIN {join_target} ON {on_text} GROUP BY b.{RN_COL})"
        ));
        join_clauses.push(format!("LEFT JOIN {sq_name} ON {sq_name}.{rn_alias} = b.{RN_COL}"));
        let expr_text = if corr.agg == "count" {
            format!("COALESCE({sq_name}.{sq_name}, 0)")
        } else {
            format!("{sq_name}.{sq_name}")
        };
        proj_parts.push(match alias {
            Some(name) => format!("{expr_text} AS {name}"),
            None => expr_text,
        });
    }
    let proj_text = proj_parts.join(", ");
    if proj_text.contains('\'') {
        restore_selection(sel, &selection, &conjuncts);
        return false;
    }

    let mut all_ctes = vec![format!(
        "{BASE_CTE} AS (SELECT *, ROW_NUMBER() OVER () AS {RN_COL} FROM {t})",
        t = outer.table
    )];
    all_ctes.extend(const_defs);
    all_ctes.extend(cte_defs);
    let mut all_joins = const_joins;
    all_joins.extend(join_clauses);

    let sql = format!(
        "WITH {ctes} SELECT {proj_text} FROM {BASE_CTE} b {joins} WHERE {where} {order}{limit}",
        ctes = all_ctes.join(", "),
        joins = all_joins.join(" "),
        where = out_parts.join(" AND "),
        order = order_text,
        limit = limit_text,
    );
    match crate::sql_compat::parser::parse_sql(&sql) {
        Ok(mut stmts) if stmts.len() == 1 => {
            *stmt = stmts.swap_remove(0);
            true
        }
        _ => {
            restore_selection(sel, &selection, &conjuncts);
            false
        }
    }
}

/// 失败路径恢复 selection（take 后未改写成功时还原原 AST，避免半改写状态）。
fn restore_selection(
    sel: &mut sqlparser::ast::Select,
    selection: &Expr,
    conjuncts: &[Expr],
) {
    // selection 原样在 selection 里；conjuncts 是它的展平（内容同源），
    // 直接放回原表达式即可（展平无损：AND 链等价重构放回原树）。
    let _ = conjuncts;
    sel.selection = Some(selection.clone());
}

fn contains_subquery(e: &Expr) -> bool {
    crate::router_utils::expr_has_subquery(e)
}

/// 单个 WHERE 合取项改写：EXISTS → `COALESCE(cnt,0) > 0`；标量子查询 →
/// 常量 CTE 引用（非相关）或 rn CTE LEFT JOIN 引用（相关）。
/// 返回 None = 非子查询形态（调用方原样透传）或不可改写（调用方决定放弃）。
#[allow(clippy::too_many_arguments)]
fn rewrite_one_where_conjunct(
    c: &Expr,
    outer: &OuterCtx,
    outer_qual: &str,
    cte_defs: &mut Vec<String>,
    join_clauses: &mut Vec<String>,
    const_defs: &mut Vec<String>,
    const_joins: &mut Vec<String>,
) -> Option<String> {
    // NOT EXISTS 两种 AST 形态：Exists{negated:true}（sqlparser 0.62 主形态）
    // 与 UnaryOp{Not, Exists}（防御性兼容）
    if let Expr::Exists { subquery, negated } = c {
        return rewrite_exists(subquery, *negated, outer, cte_defs, join_clauses);
    }
    if let Expr::UnaryOp {
        op: UnaryOperator::Not,
        expr: inner,
    } = c
    {
        if let Expr::Exists { subquery, negated: false } = inner.as_ref() {
            return rewrite_exists(subquery, true, outer, cte_defs, join_clauses);
        }
    }
    // 标量子查询谓词：`expr 六比较 (SELECT ...)`（或反向）——子查询侧非相关
    // 单聚合时改写为常量 CTE 引用。相关标量子查询在 WHERE 语义 = rn CTE
    // 每行聚合（与 EXISTS 同基座），但比较方向要保留——本批先支持非相关
    // （select2/3 主形态），相关标量 WHERE 谓词保持原报错。
    if let Expr::BinaryOp { left, right, op } = c {
        if let Expr::Subquery(sq) = left.as_ref() {
            if let Some(text) = rewrite_scalar_const(sq, outer, const_defs, const_joins) {
                return Some(format!("({text} {op} {})", render_plain(right, outer_qual)?));
            }
            return None;
        }
        if let Expr::Subquery(sq) = right.as_ref() {
            if let Some(text) = rewrite_scalar_const(sq, outer, const_defs, const_joins) {
                return Some(format!("({} {op} {text})", render_plain(left, outer_qual)?));
            }
            return None;
        }
    }
    None
}

/// EXISTS 改写：相关 → rn 基座 count CTE + `COALESCE(cnt,0) > 0`（NOT = `= 0`）。
/// 非相关 EXISTS DF 原生支持，不经此处（parse 拒绝非相关）。
fn rewrite_exists(
    subquery: &sqlparser::ast::Query,
    negated: bool,
    outer: &OuterCtx,
    cte_defs: &mut Vec<String>,
    join_clauses: &mut Vec<String>,
) -> Option<String> {
    let corr = CorrelatedAggregate::parse_for_exists(subquery, outer)?;
    if !corr.correlated {
        return None; // 非相关 EXISTS：DF 原生支持，不改写
    }
    let sq_name = format!("__pks_ex{}", cte_defs.len());
    let rn_alias = format!("{sq_name}_rn");
    let outer_qual = outer.qualifier();
    let mut on_parts = Vec::new();
    for c in &corr.conjuncts {
        on_parts.push(render_with_base_refs(c, outer_qual)?);
    }
    let on_text = if on_parts.is_empty() {
        "TRUE".to_string()
    } else {
        on_parts.join(" AND ")
    };
    let join_target = if corr.inner_alias == corr.inner_table {
        corr.inner_table.clone()
    } else {
        format!("{} {}", corr.inner_table, corr.inner_alias)
    };
    cte_defs.push(format!(
        "{sq_name} AS (SELECT b.{RN_COL} AS {rn_alias}, count(*) AS cnt \
         FROM {BASE_CTE} b JOIN {join_target} ON {on_text} GROUP BY b.{RN_COL})"
    ));
    join_clauses.push(format!("LEFT JOIN {sq_name} ON {sq_name}.{rn_alias} = b.{RN_COL}"));
    Some(if negated {
        format!("COALESCE({sq_name}.cnt, 0) = 0")
    } else {
        format!("COALESCE({sq_name}.cnt, 0) > 0")
    })
}

/// 谓词非子查询侧的安全文本化（列引用/常量/算术——含字符串字面量拒绝）。
fn render_plain(e: &Expr, outer_qual: &str) -> Option<String> {
    render_with_base_refs(e, outer_qual)
}

/// WHERE 谓词树递归改写（B77）：合取项顶层改写不了（OR 链含子查询等）时，
/// 按 AND/OR 谓词树递归下钻——EXISTS/标量子查询的替换与所在布尔位置无关
///（语义 = 表达式替换，AND/OR 只是容器）。叶节点分派：
/// - 含子查询叶 → rewrite_one_where_conjunct（EXISTS / 标量比较既有管线）
/// - 无子查询叶 → render_with_base_refs 原样文本化
/// - 未知形态/含字符串字面量 → None（整体放弃，诚实报错兜底）
/// NOT 包裹下钻（NOT (a OR EXISTS..) = 德摩根后仍是 AND/OR 树；NOT 直接保留
/// 在改写产物外层——`NOT (改写后表达式)`，布尔语义不变）。
#[allow(clippy::too_many_arguments)]
fn rewrite_predicate_tree(
    c: &Expr,
    outer: &OuterCtx,
    outer_qual: &str,
    cte_defs: &mut Vec<String>,
    join_clauses: &mut Vec<String>,
    const_defs: &mut Vec<String>,
    const_joins: &mut Vec<String>,
) -> Option<String> {
    match c {
        Expr::BinaryOp {
            left,
            right,
            op: bo @ (BinaryOperator::And | BinaryOperator::Or),
        } => {
            let l = rewrite_predicate_tree(left, outer, outer_qual, cte_defs, join_clauses, const_defs, const_joins)?;
            let r = rewrite_predicate_tree(right, outer, outer_qual, cte_defs, join_clauses, const_defs, const_joins)?;
            Some(format!("({l} {bo} {r})"))
        }
        Expr::Nested(inner) => {
            rewrite_predicate_tree(inner, outer, outer_qual, cte_defs, join_clauses, const_defs, const_joins)
        }
        Expr::UnaryOp {
            op: UnaryOperator::Not,
            expr: inner,
        } => {
            // NOT EXISTS 主形态已由顶层管线处理；到这里的 NOT 是布尔取反包裹
            let t = rewrite_predicate_tree(inner, outer, outer_qual, cte_defs, join_clauses, const_defs, const_joins)?;
            Some(format!("(NOT ({t}))"))
        }
        leaf => {
            if contains_subquery(leaf) {
                rewrite_one_where_conjunct(leaf, outer, outer_qual, cte_defs, join_clauses, const_defs, const_joins)
            } else {
                render_with_base_refs(leaf, outer_qual)
            }
        }
    }
}

/// 非相关单聚合标量子查询 → 常量 CTE（整表聚合一次）+ CROSS JOIN，
/// 返回可引用文本（`__pks_scN.v`）。CTE 定义经调用方收编（避免可变全局）。
fn rewrite_scalar_const(
    sq: &sqlparser::ast::Query,
    outer: &OuterCtx,
    const_defs: &mut Vec<String>,
    const_joins: &mut Vec<String>,
) -> Option<String> {
    let corr = CorrelatedAggregate::parse_with(sq, outer, true)?;
    if corr.correlated {
        return None; // 相关形态走 rn 基座，本函数只做常量
    }
    if !corr.conjuncts.is_empty() {
        return None; // 有内表谓词的聚合依赖内表数据——本批仅做无 WHERE 整表聚合
    }
    let idx = const_defs.len();
    let cte_name = format!("__pks_sc{idx}");
    let agg_text = match (&corr.agg[..], &corr.agg_arg) {
        ("count", None) => "count(*)".to_string(),
        (_, Some(a)) => format!("{}({})", corr.agg, a),
        _ => return None,
    };
    const_defs.push(format!(
        "{cte_name} AS (SELECT {agg_text} AS v FROM {})",
        corr.inner_table
    ));
    const_joins.push(format!("CROSS JOIN {cte_name}"));
    Some(format!("{cte_name}.v"))
}

#[cfg(test)]
mod where_subquery_tests {
    use super::*;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    #[test]
    fn where_exists_correlated_rewritten() {
        // v6b select3:724 主形态：WHERE EXISTS(SELECT 1 FROM t1 x WHERE x.b<t1.b) AND d NOT BETWEEN ...
        let mut stmt = parse(
            "SELECT a FROM t1 WHERE EXISTS(SELECT 1 FROM t1 AS x WHERE x.b<t1.b) AND d NOT BETWEEN 110 AND 150",
        );
        assert!(rewrite_where_subqueries(&mut stmt), "相关 EXISTS 应改写");
        let out = stmt.to_string();
        assert!(out.contains("__pks_base"), "应有 rn 基座: {out}");
        assert!(out.contains("__pks_ex0"), "应有 EXISTS CTE: {out}");
        assert!(out.contains("COALESCE(__pks_ex0.cnt, 0) > 0"), "EXISTS 语义: {out}");
        assert!(out.contains("LEFT JOIN __pks_ex0"), "应 LEFT JOIN: {out}");
        // 原谓词保留
        assert!(out.contains("d NOT BETWEEN"), "其他合取项原样: {out}");
    }

    #[test]
    fn where_not_exists_negated_semantics() {
        let mut stmt = parse(
            "SELECT a FROM t1 WHERE NOT EXISTS(SELECT 1 FROM t1 AS x WHERE x.b<t1.b)",
        );
        assert!(rewrite_where_subqueries(&mut stmt));
        let out = stmt.to_string();
        assert!(out.contains("COALESCE(__pks_ex0.cnt, 0) = 0"), "NOT EXISTS = 0 行: {out}");
    }

    #[test]
    fn where_uncorrelated_scalar_const_cte() {
        // select1:216 形态的 WHERE 侧：c > (SELECT avg(c) FROM t1)
        let mut stmt = parse("SELECT a FROM t1 WHERE c > (SELECT avg(c) FROM t1) AND a < 10");
        assert!(rewrite_where_subqueries(&mut stmt), "非相关标量应改写");
        let out = stmt.to_string();
        assert!(out.contains("__pks_sc0 AS (SELECT avg(c) AS v FROM t1)"), "常量 CTE: {out}");
        assert!(out.contains("CROSS JOIN __pks_sc0"), "应 CROSS JOIN: {out}");
        assert!(out.contains("(__pks_sc0.v > (10))") || out.contains("((a) < 10)") || out.contains("a < 10"), "普通谓词保留: {out}");
    }

    #[test]
    fn uncorrelated_exists_left_alone() {
        // 非相关 EXISTS：DF 原生支持，不改写（诚实路径）
        let mut stmt = parse("SELECT a FROM t1 WHERE EXISTS(SELECT 1 FROM t2 WHERE t2.c > 5)");
        assert!(!rewrite_where_subqueries(&mut stmt));
    }

    #[test]
    fn complex_outer_untouched() {
        // JOIN 外层：不满足单表约束，不改写
        let mut stmt = parse(
            "SELECT a FROM t1 JOIN t2 ON t1.a=t2.a WHERE EXISTS(SELECT 1 FROM t3 WHERE t3.b<t1.b)",
        );
        assert!(!rewrite_where_subqueries(&mut stmt));
    }

    #[test]
    fn no_subquery_where_untouched() {
        let mut stmt = parse("SELECT a FROM t1 WHERE a > 5 AND b < 3");
        assert!(!rewrite_where_subqueries(&mut stmt));
    }

    // 探针：PksDialect（route 链路真方言）+ v6b 真样本 select3:716 完整形态
    #[test]
    fn pks_dialect_v6b_real_sample() {
        let sql = "SELECT (SELECT count(*) FROM t1 AS x WHERE x.b<t1.b), a+b*2+c*3, b-c, b, abs(a), a-b FROM t1 WHERE EXISTS(SELECT 1 FROM t1 AS x WHERE x.b<t1.b) AND d NOT BETWEEN 110 AND 150 AND a>b";
        let mut stmt =
            crate::sql_compat::parser::parse_sql(sql).expect("PksDialect 应解析").pop().unwrap();
        let r = rewrite_where_subqueries(&mut stmt);
        assert!(r, "PksDialect 下真样本应触发改写: {}", stmt.to_string());
    }
}

#[cfg(test)]
mod b63_df_probe_tests {
    use crate::auth::{Principal, scope_principal};

    /// B63 探针：走真 router（parse→route→改写链→DF），复刻 v6b select3:716
    /// 最小形态，验证 EXISTS 改写产物能否在 DF 实跑（type_coercion 坑定位）。
    #[tokio::test]
    async fn b63_where_exists_end_to_end() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        let exec = |sql: &'static str| {
            let r = &router;
            scope_principal(Some(Principal::super_admin("b63")), async move {
                r.execute(sql).await
            })
        };
        exec("CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
        exec("INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0),(2,20,50,6,0),(3,30,80,7,0)")
            .await
            .expect("insert");
        // v6b select3:724 最小形态：WHERE EXISTS(相关) AND 普通谓词
        let r = exec("SELECT a FROM t1 WHERE EXISTS(SELECT 1 FROM t1 AS x WHERE x.b<t1.b) AND d > 5").await;
        match r {
            Ok(_) => println!("B63 probe OK"),
            Err(e) => panic!("B63 probe FAILED: {e}"),
        }
        // select3:716 完整形态：投影位相关标量 + WHERE EXISTS + 双谓词
        // ——投影位主族会先改写（产 WITH），WHERE EXISTS 留给第二波，或主族
        // 因 WHERE 含子查询放弃、整条交第二波。看实际走哪条、最终能否执行。
        let r2 = exec("SELECT (SELECT count(*) FROM t1 AS x WHERE x.b<t1.b), a+b*2+c*3, b-c, b, abs(a), a-b FROM t1 WHERE EXISTS(SELECT 1 FROM t1 AS x WHERE x.b<t1.b) AND d NOT BETWEEN 110 AND 150 AND a>b").await;
        match r2 {
            Ok(_) => println!("B63 full probe OK"),
            Err(e) => panic!("B63 full probe FAILED: {e}"),
        }
    }
}

// ══════════════════════════════════════════════════════════════════
// B65 第三波（BATCH-66 §二.3 CASE 形态，132 条全非相关实锚）：CASE 分支内
// 嵌的非相关单聚合标量子查询（`CASE WHEN c>(SELECT avg(c) FROM t1) ...`）
// ——DF 只收集投影位顶层标量子查询，表达式内部嵌套的不收集（not implemented）。
//
// 手法：整树遍历投影表达式，收集「表达式内部（非顶层）的 Subquery 节点」中
// 可解析为非相关单聚合者 → WITH __pks_scN 常量 CTE 提升 + 原位替换为
// `__pks_scN.v`。替换后 CASE 项变普通表达式，主族/第二波照常处理剩余形态。
// 语句已有 WITH / 外层不满足 OuterCtx（多表 JOIN）→ 不改写（诚实报错）。
// ══════════════════════════════════════════════════════════════════

/// 第三波入口：投影表达式内部（含 CASE 分支）的非相关标量子查询提升。
/// 挂在 df_compat 之后、主族之前（route.rs 链路）。
pub(crate) fn rewrite_case_subqueries(stmt: &mut Statement) -> bool {
    let Statement::Query(q) = stmt else { return false };
    if q.with.is_some() {
        return false; // 已有 CTE：不注入（避免与既有 WITH 名字空间冲突）
    }
    let SetExpr::Select(sel) = &mut *q.body else { return false };
    let Some(outer) = OuterCtx::from_select(sel) else { return false };
    // 外层须无 GROUP/HAVING/DISTINCT（与主族同约束——聚合语境下的提升语义待验）
    if !matches!(&sel.group_by, GroupByExpr::Expressions(e, _) if e.is_empty())
        || sel.having.is_some()
        || sel.distinct.is_some()
    {
        return false;
    }
    // 🔴 WHERE 含子查询时跳过（B75 终验收实锚）：与第二波/主族的改写产物
    // 交互会在 DF 规划期炸 type_coercion（44 条回归）；纯 CASE 形态（WHERE 无
    // 子查询）才是安全面。混合形态保持原 not implemented（诚实报错）。
    if sel
        .selection
        .as_ref()
        .is_some_and(crate::router_utils::expr_has_subquery)
    {
        return false;
    }
    let outer_qual = outer.qualifier().to_string();
    let mut const_defs: Vec<String> = Vec::new();
    let mut const_joins: Vec<String> = Vec::new();
    let mut any = false;

    for item in sel.projection.iter_mut() {
        let expr = match item {
            SelectItem::UnnamedExpr(e) => e,
            SelectItem::ExprWithAlias { expr, .. } => expr,
            _ => continue,
        };
        // 顶层裸 Subquery 交给主族（相关）/DF 原生（非相关）——本波只处理
        // 表达式内部的嵌套形态；顶层包裹在 CASE/BinaryOp 里才是目标。
        if matches!(expr, Expr::Subquery(_)) {
            continue;
        }
        if rewrite_nested_subqueries_in_expr(expr, &outer, &outer_qual, &mut const_defs, &mut const_joins) {
            any = true;
        }
    }
    if !any {
        return false;
    }

    // LIMIT/ORDER/WHERE 透传（与第二波同款：不改谓词，仅前缀替换）
    let limit_text = match &q.limit_clause {
        Some(lc) => format!(" {lc}"),
        None => String::new(),
    };
    let order_text = match &q.order_by {
        Some(ob) => match &ob.kind {
            sqlparser::ast::OrderByKind::All(_) => return false,
            sqlparser::ast::OrderByKind::Expressions(es) => {
                let items: Vec<String> = es
                    .iter()
                    .map(|o| o.expr.to_string().replace(&format!("{outer_qual}."), "b."))
                    .collect();
                format!(" ORDER BY {}", items.join(", "))
            }
        },
        None => String::new(),
    };
    let where_text = match &sel.selection {
        Some(w) => match render_with_base_refs(w, &outer_qual) {
            Some(t) => format!(" WHERE {t}"),
            None => return false,
        },
        None => String::new(),
    };

    let proj_text = sel
        .projection
        .iter()
        .map(|item| item.to_string().replace(&format!("{outer_qual}."), "b."))
        .collect::<Vec<_>>()
        .join(", ");
    if proj_text.contains('\'') {
        return false;
    }

    let mut all_ctes = vec![format!(
        "{BASE_CTE} AS (SELECT *, ROW_NUMBER() OVER () AS {RN_COL} FROM {t})",
        t = outer.table
    )];
    all_ctes.extend(const_defs);
    let all_joins = const_joins.join(" ");

    let sql = format!(
        "WITH {ctes} SELECT {proj_text} FROM {BASE_CTE} b {joins}{where}{order}{limit}",
        ctes = all_ctes.join(", "),
        joins = all_joins,
        where = where_text,
        order = order_text,
        limit = limit_text,
    );
    match crate::sql_compat::parser::parse_sql(&sql) {
        Ok(mut stmts) if stmts.len() == 1 => {
            *stmt = stmts.swap_remove(0);
            true
        }
        _ => false,
    }
}

/// 表达式树内的嵌套 Subquery 节点收集 + 原位替换（非相关单聚合 → __pks_scN.v）。
/// 手写递归（sqlparser VisitorMut 的 post_visit 替换 expr 引用形态不顺手，
/// 且这里需要「父节点是否 CASE/比较容器」的语境自由——全树任意嵌套位统一处理，
/// 含 CASE 分支/算术/比较/函数参数）。聚合函数体内不下钻（聚合参数里的子查询
/// 属另一形态，本波不碰）。
fn rewrite_nested_subqueries_in_expr(
    expr: &mut Expr,
    outer: &OuterCtx,
    outer_qual: &str,
    const_defs: &mut Vec<String>,
    const_joins: &mut Vec<String>,
) -> bool {
    let mut changed = false;
    match expr {
        Expr::Subquery(sq) => {
            // 到达嵌套位（顶层已由调用方排除）：尝试非相关单聚合提升
            if let Some(text) = rewrite_scalar_const(sq, outer, const_defs, const_joins) {
                let unit = parse_unit_expr(&text);
                *expr = unit;
                changed = true;
            }
        }
        Expr::Case {
            operand,
            conditions,
            else_result,
            ..
        } => {
            if let Some(op) = operand {
                changed |=
                    rewrite_nested_subqueries_in_expr(op, outer, outer_qual, const_defs, const_joins);
            }
            for w in conditions.iter_mut() {
                changed |= rewrite_nested_subqueries_in_expr(
                    &mut w.condition,
                    outer,
                    outer_qual,
                    const_defs,
                    const_joins,
                );
                changed |= rewrite_nested_subqueries_in_expr(
                    &mut w.result,
                    outer,
                    outer_qual,
                    const_defs,
                    const_joins,
                );
            }
            if let Some(el) = else_result {
                changed |= rewrite_nested_subqueries_in_expr(
                    el,
                    outer,
                    outer_qual,
                    const_defs,
                    const_joins,
                );
            }
        }
        Expr::BinaryOp { left, right, .. } => {
            changed |=
                rewrite_nested_subqueries_in_expr(left, outer, outer_qual, const_defs, const_joins);
            changed |=
                rewrite_nested_subqueries_in_expr(right, outer, outer_qual, const_defs, const_joins);
        }
        Expr::UnaryOp { expr: inner, .. } => {
            changed |=
                rewrite_nested_subqueries_in_expr(inner, outer, outer_qual, const_defs, const_joins);
        }
        Expr::Nested(inner) => {
            changed |=
                rewrite_nested_subqueries_in_expr(inner, outer, outer_qual, const_defs, const_joins);
        }
        Expr::Cast { expr: inner, .. } => {
            changed |=
                rewrite_nested_subqueries_in_expr(inner, outer, outer_qual, const_defs, const_joins);
        }
        Expr::Function(f) => {
            // 聚合体不碰；非聚合函数下钻无名参数
            if !is_aggregate_fn_name(&f.name.to_string().to_lowercase()) {
                if let sqlparser::ast::FunctionArguments::List(list) = &mut f.args {
                    for arg in list.args.iter_mut() {
                        if let FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) = arg {
                            changed |= rewrite_nested_subqueries_in_expr(
                                e,
                                outer,
                                outer_qual,
                                const_defs,
                                const_joins,
                            );
                        }
                    }
                }
            }
        }
        _ => {}
    }
    changed
}

/// `__pks_scN.v` 文本 → AST 标识符（CompoundIdentifier）。
fn parse_unit_expr(text: &str) -> Expr {
    let parts: Vec<&str> = text.split('.').collect();
    let idents = parts
        .iter()
        .map(|p| sqlparser::ast::Ident::new(p.to_string()))
        .collect();
    Expr::CompoundIdentifier(idents)
}

fn is_aggregate_fn_name(name: &str) -> bool {
    matches!(name, "count" | "sum" | "min" | "max" | "avg")
}

#[cfg(test)]
mod case_subquery_tests {
    use super::*;
    use sqlparser::dialect::GenericDialect;

    fn parse(sql: &str) -> Statement {
        sqlparser::parser::Parser::parse_sql(&GenericDialect {}, sql)
            .unwrap()
            .into_iter()
            .next()
            .unwrap()
    }

    #[test]
    fn case_embedded_uncorrelated_lifted() {
        // v6b select1:216 主形态：CASE WHEN c>(SELECT avg(c) FROM t1) THEN ...
        let mut stmt = parse(
            "SELECT CASE WHEN c > (SELECT avg(c) FROM t1) THEN a*2 ELSE b*10 END FROM t1",
        );
        assert!(rewrite_case_subqueries(&mut stmt), "CASE 内非相关子查询应提升");
        let out = stmt.to_string();
        assert!(out.contains("__pks_sc0"), "应有常量 CTE: {out}");
        assert!(out.contains("CROSS JOIN __pks_sc0"), "应 CROSS JOIN: {out}");
        // CASE 表达式内的子查询已替换为 __pks_sc0.v（CTE 定义体除外）
        let after_select = out.split("SELECT").nth(2).unwrap_or("");
        assert!(
            !after_select.contains("(SELECT avg"),
            "CASE 内子查询应已替换: {out}"
        );
    }

    #[test]
    fn top_level_subquery_left_to_main_family() {
        // 顶层裸子查询（主族/DF 原生的职责）——第三波不碰
        let sql = "SELECT (SELECT count(*) FROM t1 AS x WHERE x.b < t1.b) FROM t1";
        let mut stmt = parse(sql);
        assert!(!rewrite_case_subqueries(&mut stmt), "顶层裸子查询不属第三波");
    }

    #[test]
    fn correlated_in_case_untouched() {
        // CASE 内相关形态（引用外表）——非相关提升不适用，诚实不改
        let sql = "SELECT CASE WHEN c > (SELECT avg(c) FROM t1 AS x WHERE x.b < t1.b) THEN 1 ELSE 2 END FROM t1";
        let mut stmt = parse(sql);
        assert!(!rewrite_case_subqueries(&mut stmt), "CASE 内相关形态不提升");
    }

    #[test]
    fn existing_cte_untouched() {
        let mut stmt = parse(
            "WITH w AS (SELECT 1 AS v) SELECT CASE WHEN c > (SELECT avg(c) FROM t1) THEN 1 ELSE 2 END FROM t1, w",
        );
        assert!(!rewrite_case_subqueries(&mut stmt), "已有 WITH 不注入");
    }

    // 端到端探针：真 router→DF 实跑（BATCH-73 教训：AST 单测绿 ≠ 端到端绿）
    #[tokio::test]
    async fn b65_case_end_to_end() {
        let (_db, router) = crate::router::sql_compat_integration_tests::new_router().await;
        use crate::auth::{Principal, scope_principal};
        let exec = |sql: &'static str| {
            let r = &router;
            scope_principal(Some(Principal::super_admin("b65")), async move {
                r.execute(sql).await
            })
        };
        exec("CREATE TABLE t1 (a INT, b INT, c INT, d INT, e INT)").await.expect("create");
        exec("INSERT INTO t1 (a,b,c,d,e) VALUES (1,10,100,5,0),(2,20,50,6,0),(3,30,80,7,0)")
            .await
            .expect("insert");
        // v6b select1:216 完整形态（含双 CASE + WHERE 普通谓词）
        let r = exec("SELECT CASE WHEN c>(SELECT avg(c) FROM t1) THEN a*2 ELSE b*10 END, CASE WHEN a<b-3 THEN 111 WHEN a<=b THEN 222 ELSE 444 END FROM t1 WHERE a>b").await;
        match r {
            Ok(_) => println!("B65 probe OK"),
            Err(e) => panic!("B65 probe FAILED: {e}"),
        }
    }
}
