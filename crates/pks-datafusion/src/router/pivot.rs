//! G-19：PIVOT / UNPIVOT 翻译层。
//!
//! ## 为什么是翻译而不是透传
//! sqlparser 0.62 **能解析** PIVOT/UNPIVOT（`TableFactor::Pivot` / `Unpivot`），
//! 但 DataFusion 55 的 SQL planner **没有对应逻辑计划**——透传的结果是
//! "This feature is not implemented"，语句直接死掉。原挂账理由为"等 DataFusion
//! 上游"，但 PIVOT 本质是**语法糖**（等价于带 CASE WHEN 的聚合 / UNION ALL），
//! 与本项目处理 MERGE / UPDATE ... FROM 的做法同源：在路由层展开成 DataFusion
//! 已支持的形态，不碰上游。
//!
//! ## 展开规则
//! - `FROM t PIVOT (SUM(v) FOR k IN ('a','b'))`
//!   → `SELECT <其余列>, SUM(CASE WHEN k = 'a' THEN v END) AS a,
//!              SUM(CASE WHEN k = 'b' THEN v END) AS b FROM t GROUP BY <其余列>`
//!   分组列 = 基表列 − 透视列 − 聚合参数列（标准 PIVOT 的隐式分组语义）。
//! - `FROM t UNPIVOT (val FOR key IN (c1, c2))`
//!   → `SELECT <其余列>, 'c1' AS key, c1 AS val FROM t [WHERE c1 IS NOT NULL]
//!      UNION ALL SELECT <其余列>, 'c2' AS key, c2 AS val FROM t [...]`
//!   NULL 处理：默认 EXCLUDE NULLS（DuckDB/Snowflake 口径），`INCLUDE NULLS`
//!   显式保留。
//!
//! ## 诚实边界（做不到就报错，绝不静默半做）
//! - 基表列清单：实体表从 EntityDef 取；**派生表/子查询源**（G-19+）经
//!   DataFusion 逻辑规划推断输出列（`SELECT * FROM (<源>)` 只规划不执行），
//!   视图/CTE 内嵌源因此顺带可用；无法规划的形态（关联 lateral 引用外层
//!   列等）→ 明确报错。
//! - 动态 PIVOT（`IN ANY` / `IN (SELECT ...)`）需要运行时取值 → 报错。
//! - 多透视列（`FOR k1, k2`）、非函数调用聚合 → 报错。

use sqlparser::ast::{
    Expr, ExprWithAlias, FunctionArgExpr, FunctionArguments, Ident, ObjectName, Query, Statement,
    TableAlias, TableFactor, VisitMut, VisitorMut,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::ops::ControlFlow;

use super::PksSqlRouter;
use crate::router_utils::leaf_name;

/// 语句里是否含 PIVOT / UNPIVOT（快速判空：无则整条展开逻辑零开销跳过）。
pub(crate) fn has_pivot_or_unpivot(stmt: &Statement) -> bool {
    struct Probe(bool);
    impl VisitorMut for Probe {
        type Break = ();
        fn pre_visit_table_factor(&mut self, tf: &mut TableFactor) -> ControlFlow<()> {
            if matches!(tf, TableFactor::Pivot { .. } | TableFactor::Unpivot { .. }) {
                self.0 = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        }
    }
    let mut p = Probe(false);
    // 需要可变副本才能走 VisitorMut；判定本身不改内容（只在命中时置位）。
    let mut s = stmt.clone();
    let _ = s.visit(&mut p);
    p.0
}

impl PksSqlRouter {
    /// 就地展开语句里的 PIVOT / UNPIVOT。
    ///
    /// 返回 `Ok(true)` = 已改写（调用方须同步用改写后的 AST 重生成 SQL 文本）；
    /// `Ok(false)` = 无 PIVOT；`Err(msg)` = 遇到本层不支持的形态（诚实拒绝）。
    ///
    /// 派生表/子查询源的列清单需要 **DataFusion 逻辑规划**（异步），而 AST
    /// 遍历是同步的——采用挂起-恢复循环：同步趟遇到未推断过的派生表源即
    /// 挂起（pending 槽记录子查询文本），本函数推断出列后注入缓存重跑，
    /// 直至整趟无挂起。缓存以子查询文本为键：同一文本只推断一次。
    pub(crate) async fn rewrite_pivot_unpivot(
        &self,
        stmt: &mut Statement,
    ) -> Result<bool, String> {
        let changed: std::cell::Cell<bool> = std::cell::Cell::new(false);
        let mut resolved: HashMap<String, Vec<String>> = HashMap::new();
        // 挂起-恢复轮次上限（防御）：每轮至少消费一个新的派生表文本，
        // 正常语句的轮次数 = 不同派生表源个数，64 远超实际嵌套。
        for _ in 0..64 {
            let mut pending: Option<String> = None;
            {
                let mut rw = Rewriter {
                    router: self,
                    changed: &changed,
                    err: &mut None,
                    resolved: &resolved,
                    pending: &mut pending,
                };
                let _: ControlFlow<()> = stmt.visit(&mut rw);
                if let Some(e) = rw.err.take() {
                    // 🔴 展开失败必须**上抛**，不能只 warn 后原样放行：原样透传 =
                    // 把不支持的形态丢给 DataFusion → 要么 "not implemented"，
                    // 要么更糟是被别的实现路径按错误语义执行。诚实拒绝优于静默半做。
                    return Err(e);
                }
            }
            match pending {
                None => return Ok(changed.get()),
                Some(subquery_sql) => {
                    let cols = self.infer_derived_columns(&subquery_sql).await?;
                    resolved.insert(subquery_sql, cols);
                }
            }
        }
        Err("PIVOT/UNPIVOT: 派生表源嵌套过深（列推断轮次超上限）".to_string())
    }

    /// 派生表/子查询源的输出列推断：`SELECT * FROM (<源>)` 交给 DataFusion
    /// **只做逻辑规划**（不执行），取结果 schema 的列名。视图 / 内嵌 CTE /
    /// 表函数等 DF 能规划的源顺带可用；引用外层列的关联（lateral）源无法
    /// 独立规划 → 报错上抛。
    async fn infer_derived_columns(&self, subquery_sql: &str) -> Result<Vec<String>, String> {
        let infer_sql = format!("SELECT * FROM ({subquery_sql}) AS __pks_pivot_cols");
        // 实体表注册走 PksSessionContext::register_all（DF 原生 SessionContext
        // 无此方法——它只认已注册的 catalog 表）。
        self.ctx
            .register_all()
            .map_err(|e| format!("PIVOT: 派生表列推断失败（实体表注册）: {e}"))?;
        let ctx = self.ctx.session_context();
        let plan = ctx
            .state()
            .create_logical_plan(&infer_sql)
            .await
            .map_err(|e| {
                format!("PIVOT: 派生表/子查询源无法规划（关联 lateral 等引用外层列的源暂不支持）: {e}")
            })?;
        Ok(plan
            .schema()
            .fields()
            .iter()
            .map(|f| f.name().clone())
            .filter(|n| !n.starts_with("_pks_"))
            .collect())
    }

    /// 取基表列清单（跳过 `_pks_*` 系统列）。
    ///
    /// - 实体表：EntityDef 直取；
    /// - 派生表/子查询：查本轮已推断缓存，未推断则写 pending 槽挂起；
    /// - 其余形态（函数表 / 未注册名）：No。
    fn base_columns(
        &self,
        tf: &TableFactor,
        resolved: &HashMap<String, Vec<String>>,
        pending: &mut Option<String>,
    ) -> BaseColumns {
        match tf {
            TableFactor::Table { name, .. } => {
                let leaf = leaf_name(name);
                let Some(e) = self.db.entity_graph.get(&leaf) else {
                    return BaseColumns::No;
                };
                BaseColumns::Ready(
                    e.value()
                        .fields
                        .iter()
                        .map(|f| f.name.clone())
                        .filter(|n| !n.starts_with("_pks_"))
                        .collect(),
                )
            }
            TableFactor::Derived { subquery, .. } => {
                let key = subquery.to_string();
                if let Some(cols) = resolved.get(&key) {
                    return BaseColumns::Ready(cols.clone());
                }
                // 同趟多个未推断源：只记第一个（其余下一趟随缓存推进逐个消化）。
                if pending.is_none() {
                    *pending = Some(key);
                }
                BaseColumns::Pending
            }
            _ => BaseColumns::No,
        }
    }
}

/// `base_columns` 的三态结果。
enum BaseColumns {
    /// 列清单可用。
    Ready(Vec<String>),
    /// 需要先推断派生表列（pending 槽已写），本趟挂起。
    Pending,
    /// 该形态无法解析列清单（诚实拒绝路径）。
    No,
}

struct Rewriter<'a> {
    router: &'a PksSqlRouter,
    changed: &'a Cell<bool>,
    /// 首个展开失败原因：带出去交给调用方报错（见 `rewrite_pivot_unpivot`）。
    err: &'a mut Option<String>,
    /// 派生表源列推断缓存（子查询文本 → 列清单，挂起-恢复循环注入）。
    resolved: &'a HashMap<String, Vec<String>>,
    /// 挂起槽：本趟遇到的第一个未推断派生表源（子查询文本）。
    pending: &'a mut Option<String>,
}

/// `expand_*` 的失败语义：真错误上抛给用户；挂起等外层推断派生表列后重跑。
enum ExpandErr {
    Err(String),
    Pending,
}

impl From<String> for ExpandErr {
    fn from(s: String) -> Self {
        ExpandErr::Err(s)
    }
}

impl From<&str> for ExpandErr {
    fn from(s: &str) -> Self {
        ExpandErr::Err(s.to_string())
    }
}

impl VisitorMut for Rewriter<'_> {
    type Break = ();

    fn pre_visit_table_factor(&mut self, tf: &mut TableFactor) -> ControlFlow<()> {
        match tf {
            TableFactor::Pivot { .. } => {
                // 先递归处理内层（PIVOT 套 PIVOT / 内层是派生表）
                if let TableFactor::Pivot { table, .. } = tf {
                    let _: ControlFlow<()> = table.visit(self);
                    if self.err.is_some() || self.pending.is_some() {
                        return ControlFlow::Break(());
                    }
                }
                match expand_pivot(self, tf) {
                    Ok(new_tf) => {
                        *tf = new_tf;
                        self.changed.set(true);
                    }
                    Err(ExpandErr::Pending) => return ControlFlow::Break(()),
                    Err(ExpandErr::Err(msg)) => {
                        *self.err = Some(msg);
                        return ControlFlow::Break(());
                    }
                }
            }
            TableFactor::Unpivot { .. } => {
                if let TableFactor::Unpivot { table, .. } = tf {
                    let _: ControlFlow<()> = table.visit(self);
                    if self.err.is_some() || self.pending.is_some() {
                        return ControlFlow::Break(());
                    }
                }
                match expand_unpivot(self, tf) {
                    Ok(new_tf) => {
                        *tf = new_tf;
                        self.changed.set(true);
                    }
                    Err(ExpandErr::Pending) => return ControlFlow::Break(()),
                    Err(ExpandErr::Err(msg)) => {
                        *self.err = Some(msg);
                        return ControlFlow::Break(());
                    }
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    }
}

/// 把展开后的 SQL 文本包成派生表（保留原别名；无别名则补一个稳定别名，
/// 因为部分引擎要求派生表必须带别名）。
fn derived(sql: String, alias: Option<TableAlias>) -> Result<TableFactor, String> {
    // 单条 SELECT 文本 → Query AST（解析失败即放弃，交由调用方报错）
    let mut parsed = crate::sql_compat::parser::parse_sql(&sql)
        .map_err(|e| format!("PIVOT/UNPIVOT 展开结果无法重新解析: {e}"))?;
    if parsed.len() != 1 {
        return Err("PIVOT/UNPIVOT 展开结果不是单条语句".to_string());
    }
    let st = parsed.remove(0);
    let Statement::Query(q) = st else {
        return Err("PIVOT/UNPIVOT 展开结果不是 SELECT".to_string());
    };
    let alias = alias.or_else(|| {
        Some(TableAlias {
            explicit: true,
            name: Ident::new("__pks_pivot"),
            columns: vec![],
            at: None,
        })
    });
    Ok(TableFactor::Derived {
        lateral: false,
        subquery: q,
        alias,
        sample: None,
    })
}

/// PIVOT → `SELECT 分组列, AGG(CASE WHEN 透视列 = 值 THEN 参数 END) AS 值 … GROUP BY 分组列`
fn expand_pivot(
    rw: &mut Rewriter<'_>,
    tf: &TableFactor,
) -> Result<TableFactor, ExpandErr> {
    let TableFactor::Pivot {
        table,
        aggregate_functions,
        value_column,
        value_source,
        default_on_null,
        alias,
    } = tf
    else {
        return Err("not a pivot".into());
    };

    let cols = match rw
        .router
        .base_columns(table, rw.resolved, rw.pending)
    {
        BaseColumns::Ready(c) => c,
        // 派生表列未推断：本趟挂起（pending 槽已写），外层循环推断后重跑。
        BaseColumns::Pending => return Err(ExpandErr::Pending),
        BaseColumns::No => {
            return Err(
                "PIVOT: 基表必须是可解析列的实体表/派生表（函数表等形态暂不支持）"
                    .into(),
            )
        }
    };

    // 透视列（FOR 后）：当前只支持单列
    if value_column.len() != 1 {
        return Err(format!(
            "PIVOT: 暂不支持多透视列（FOR 后有 {} 个）",
            value_column.len()
        )
        .into());
    }
    let pivot_col = value_column[0].to_string();

    // 值来源：只支持静态列表（IN ('a','b')）
    let values: Vec<ExprWithAlias> = match value_source {
        sqlparser::ast::PivotValueSource::List(v) => v.clone(),
        sqlparser::ast::PivotValueSource::Any(_) => {
            return Err("PIVOT: 动态 PIVOT（IN ANY）暂不支持".into())
        }
        sqlparser::ast::PivotValueSource::Subquery(_) => {
            return Err("PIVOT: 动态 PIVOT（IN (SELECT …)）暂不支持".into())
        }
    };
    if values.is_empty() {
        return Err("PIVOT: 值列表为空".into());
    }
    // 双括号形态 `IN ((SELECT …))` 会绕过 parser 的 Subquery 分支、以嵌套
    // 表达式身份进入值列表——若放任，子查询会被嵌进 CASE WHEN 当标量比较，
    // 语义完全错误（且多行子查询在执行期才爆）。值元素含子查询一律按动态
    // PIVOT 拒绝。
    for v in &values {
        if expr_contains_subquery(&v.expr) {
            return Err("PIVOT: 动态 PIVOT（IN (SELECT …)）暂不支持".into());
        }
    }

    // 分组列 = 基表列 − 透视列 − 聚合参数里引用到的列
    let mut agg_cols: Vec<String> = Vec::new();
    for a in aggregate_functions {
        for c in expr_columns(&a.expr) {
            agg_cols.push(c.to_ascii_lowercase());
        }
    }
    let pivot_lower = strip_quotes(&pivot_col).to_ascii_lowercase();
    let group_cols: Vec<String> = cols
        .iter()
        .filter(|c| {
            let l = c.to_ascii_lowercase();
            l != pivot_lower && !agg_cols.contains(&l)
        })
        .cloned()
        .collect();

    let mut select: Vec<String> = group_cols.clone();
    for v in &values {
        let (lit_sql, out_name) = pivot_value_name(v);
        for a in aggregate_functions {
            let mut agg_sql = case_wrapped_agg(&a.expr, &pivot_col, &lit_sql)?;
            if let Some(d) = default_on_null {
                // DEFAULT ON NULL：聚合结果为 NULL 时回落到默认值
                agg_sql = format!("COALESCE({agg_sql}, {d})");
            }
            let col = match &a.alias {
                Some(al) => format!("{out_name}_{}", ident_text(al)),
                None => out_name.clone(),
            };
            select.push(format!("{agg_sql} AS {col}"));
        }
    }

    let group_by = if group_cols.is_empty() {
        String::new()
    } else {
        format!(" GROUP BY {}", group_cols.join(", "))
    };
    let sql = format!(
        "SELECT {} FROM {}{}",
        select.join(", "),
        table_sql(table),
        group_by
    );
    derived(sql, alias.clone()).map_err(ExpandErr::from)
}

/// UNPIVOT → 每个待逆透视列一条 SELECT，UNION ALL 串起来。
fn expand_unpivot(
    rw: &mut Rewriter<'_>,
    tf: &TableFactor,
) -> Result<TableFactor, ExpandErr> {
    let TableFactor::Unpivot {
        table,
        value,
        name,
        columns,
        null_inclusion,
        alias,
    } = tf
    else {
        return Err("not an unpivot".into());
    };

    let cols = match rw
        .router
        .base_columns(table, rw.resolved, rw.pending)
    {
        BaseColumns::Ready(c) => c,
        BaseColumns::Pending => return Err(ExpandErr::Pending),
        BaseColumns::No => {
            return Err(
                "UNPIVOT: 基表必须是可解析列的实体表/派生表（函数表等形态暂不支持）"
                    .into(),
            )
        }
    };

    // 待逆透视列集合（小写），其余列原样透传
    let unpivot_cols: Vec<String> = columns.iter().map(|c| c.expr.to_string()).collect();
    let unpivot_lower: Vec<String> = unpivot_cols
        .iter()
        .map(|c| strip_quotes(c).to_ascii_lowercase())
        .collect();
    let rest: Vec<String> = cols
        .iter()
        .filter(|c| !unpivot_lower.contains(&c.to_ascii_lowercase()))
        .cloned()
        .collect();

    // NULL 口径：默认 EXCLUDE NULLS（DuckDB/Snowflake），INCLUDE 显式保留
    let exclude_nulls = !matches!(
        null_inclusion,
        Some(sqlparser::ast::NullInclusion::IncludeNulls)
    );

    let mut parts: Vec<String> = Vec::new();
    for c in columns {
        let src = c.expr.to_string();
        let label = match &c.alias {
            Some(a) => format!("'{}'", ident_text(a)),
            None => format!("'{}'", strip_quotes(&src)),
        };
        let mut proj: Vec<String> = rest.clone();
        proj.push(format!("{label} AS {}", ident_text(name)));
        proj.push(format!("{src} AS {}", value));
        let w = if exclude_nulls {
            format!(" WHERE {src} IS NOT NULL")
        } else {
            String::new()
        };
        parts.push(format!(
            "SELECT {} FROM {}{}",
            proj.join(", "),
            table_sql(table),
            w
        ));
    }
    if parts.is_empty() {
        return Err("UNPIVOT: 列清单为空".into());
    }
    derived(parts.join(" UNION ALL "), alias.clone()).map_err(ExpandErr::from)
}

/// 透视值 → (比较用字面量 SQL, 输出列名)。
fn pivot_value_name(v: &ExprWithAlias) -> (String, String) {
    let lit = v.expr.to_string();
    let raw = match &v.alias {
        Some(a) => ident_text(a),
        None => strip_quotes(&lit).to_string(),
    };
    // 输出列名：纯标识符形态用小写裸名（DataFusion 会把裸标识符折叠成小写，
    // 这样外层用 `Jan` 之类的裸引用仍匹配得上）；其余形态保留原文并加引号。
    let out = if is_plain_ident(&raw) {
        raw.to_ascii_lowercase()
    } else {
        format!("\"{}\"", raw.replace('"', "\"\""))
    };
    (lit, out)
}

/// 聚合函数包 CASE WHEN：`SUM(v)` → `SUM(CASE WHEN k = 'a' THEN v END)`
fn case_wrapped_agg(agg: &Expr, pivot_col: &str, value_lit: &str) -> Result<String, String> {
    let Expr::Function(f) = agg else {
        return Err(format!(
            "PIVOT: 聚合项必须是函数调用（如 SUM(v)），实际为 `{agg}`"
        ));
    };
    let fname = f.name.to_string();
    let args = match &f.args {
        FunctionArguments::List(l) => &l.args,
        _ => return Err("PIVOT: 不支持的聚合参数形态".to_string()),
    };
    if args.len() != 1 {
        return Err("PIVOT: 聚合函数暂仅支持单参数".to_string());
    }
    let inner = match &args[0] {
        sqlparser::ast::FunctionArg::Unnamed(FunctionArgExpr::Expr(e)) => e.to_string(),
        // COUNT(*) → COUNT(CASE WHEN … THEN 1 END)
        sqlparser::ast::FunctionArg::Unnamed(FunctionArgExpr::Wildcard) => "1".to_string(),
        other => return Err(format!("PIVOT: 不支持的聚合参数 `{other}`")),
    };
    Ok(format!(
        "{fname}(CASE WHEN {pivot_col} = {value_lit} THEN {inner} END)"
    ))
}

/// 取表达式里引用到的列名（用于排除分组列）。只处理裸标识符/复合标识符，
/// 其余形态返回空（保守：宁可多留分组列，也不能漏掉聚合列导致分组错误）。
fn expr_columns(e: &Expr) -> Vec<String> {
    fn walk(e: &Expr, out: &mut Vec<String>) {
        match e {
            Expr::Identifier(i) => out.push(i.value.clone()),
            Expr::CompoundIdentifier(v) => {
                if let Some(last) = v.last() {
                    out.push(last.value.clone());
                }
            }
            Expr::Function(f) => {
                if let FunctionArguments::List(l) = &f.args {
                    for a in &l.args {
                        if let sqlparser::ast::FunctionArg::Unnamed(FunctionArgExpr::Expr(ie)) = a {
                            walk(ie, out);
                        }
                    }
                }
            }
            Expr::BinaryOp { left, right, .. } => {
                walk(left, out);
                walk(right, out);
            }
            Expr::Nested(n) => walk(n, out),
            Expr::Cast { expr, .. } => walk(expr, out),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(e, &mut out);
    out
}

/// 表达式里是否藏有子查询（PIVOT 值列表的动态源检测）。只下钻常见包裹形态
/// （嵌套括号/一元/二元/转换），函数实参等复杂位置检测不到时由后续 DF 规划
/// 报错兜底——宁可漏检后报错，不可误把子查询当字面量展开。
fn expr_contains_subquery(e: &Expr) -> bool {
    match e {
        Expr::Subquery(_) => true,
        Expr::Nested(inner) => expr_contains_subquery(inner),
        Expr::Cast { expr, .. } => expr_contains_subquery(expr),
        Expr::UnaryOp { expr, .. } => expr_contains_subquery(expr),
        Expr::BinaryOp { left, right, .. } => {
            expr_contains_subquery(left) || expr_contains_subquery(right)
        }
        _ => false,
    }
}

/// 派生表源 SQL（含原别名）。
fn table_sql(tf: &TableFactor) -> String {
    tf.to_string()
}

fn ident_text(i: &Ident) -> String {
    i.value.clone()
}

fn strip_quotes(s: &str) -> String {
    s.trim().trim_matches(|c| c == '\'' || c == '"' || c == '`').to_string()
}

fn is_plain_ident(s: &str) -> bool {
    !s.is_empty()
        && (s.chars().next().unwrap().is_ascii_alphabetic() || s.starts_with('_'))
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// 编译期锚：`ObjectName` / `Query` 在本模块的公开签名里出现，避免导入漂移被静默忽略。
#[allow(dead_code)]
fn _anchor(_: &ObjectName, _: &Query) {}
