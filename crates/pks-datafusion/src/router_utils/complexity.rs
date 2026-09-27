use super::*;
/// 判断 SQL 语句是否"复杂"（DSQP 无法正确处理，需兜底 DataFusion）。
///
/// 检测：JOIN / 多表 FROM / GROUP BY / HAVING / 投影含函数（聚合等）/ 子查询 / UNION 等集合运算。
pub fn is_complex_statement(stmt: &Statement) -> bool {
    let Statement::Query(query) = stmt else {
        return false; // INSERT/UPDATE/DELETE 由转译器处理
    };
    // CTE（WITH ...）→ DataFusion
    if query.with.is_some() {
        return true;
    }
    match &*query.body {
        SetExpr::Select(select) => {
            // JOIN / 多表 FROM
            if select.from.iter().any(|twj| !twj.joins.is_empty()) || select.from.len() > 1 {
                return true;
            }
            // 派生表（FROM (SELECT ...)）——DSQP 转译器 extract_table_from_table_factor
            // 不认 TableFactor::Derived（显式 Err 拒绝）。此前不拦会先走一次注定失败的
            // 转译再静默落 DataFusion（结果正确但每次多一次失败转译，判定语义不完整）。
            // plan41 §11.18 属性测试实锤 + §11.20 修复。
            if select
                .from
                .iter()
                .any(|twj| matches!(twj.relation, TableFactor::Derived { .. }))
            {
                return true;
            }
            // DISTINCT —— DSQP 转译器不处理去重，交 DataFusion
            if select.distinct.is_some() {
                return true;
            }
            // GROUP BY
            match &select.group_by {
                GroupByExpr::Expressions(e, _) if !e.is_empty() => return true,
                GroupByExpr::All(_) => return true,
                _ => {}
            }
            // HAVING
            if select.having.is_some() {
                return true;
            }
            // QUALIFY —— DSQP 转译器不认识该子句，走 DSQP 会被静默丢弃
            // （返回未过滤全表，DuckDB SLT qualify 12 条 mismatch 实锤）。
            // DataFusion 55 原生完整支持（datafusion-sql select.rs 别名解引用+Filter 落地）。
            if select.qualify.is_some() {
                return true;
            }
            // 投影含函数调用（聚合 / 窗口函数也是 Expr::Function）→ DSQP 不支持
            if select.projection.iter().any(proj_has_function) {
                return true;
            }
            // 🔴 SLT select1 实锤（2026-09-05）：投影含**任何非裸列引用**的表达式
            // （算术 `a+b*2` / CASE WHEN / 标量子查询）也必须交 DataFusion——
            // 此前只拦函数调用，算术/CASE 走了 DSQP：translator 的 extract_column_name
            // 对表达式返回空串 → fields 里出现空"列名" → 引擎查不到 → **静默返回全 NULL**
            // （返回 success 而非报错，最恶劣的静默数据错误）。
            if select.projection.iter().any(proj_has_nonsimple_expr) {
                return true;
            }
            // WHERE 含子查询（IN (SELECT...) / EXISTS / (SELECT...)）→ DataFusion
            if select.selection.as_ref().is_some_and(expr_has_subquery) {
                return true;
            }
            false
        }
        SetExpr::Query(_) | SetExpr::SetOperation { .. } => true, // 子查询 / UNION/INTERSECT/EXCEPT
        _ => false,
    }
}

/// 投影项是否为非裸列引用的表达式（算术/CASE/子查询/函数外的复合形态）。
/// DSQP 转译只认裸标识符——其余形态 extract_column_name 返回空串，
/// 会以空列名查询导致全 NULL（见 is_complex_statement 内注释）。
/// 🔴 契约变更（2026-09-15 用户拍板重构）：`*` 通配交 DataFusion——DSQP
/// 出口 HashMap 键序随机，裸列投影可由 router_projection 按投影名恢复，
/// `*` 无投影名可恢复 → SELECT * 列序随机漂移（leading_zeros2 语料实锤，
/// 输出列序随执行轮次变化）。走 DF 按 schema 序输出，列序确定性回归。
fn proj_has_nonsimple_expr(item: &SelectItem) -> bool {
    match item {
        SelectItem::UnnamedExpr(Expr::Identifier(_)) => false,
        SelectItem::ExprWithAlias { expr, .. } => !matches!(expr, Expr::Identifier(_)),
        SelectItem::UnnamedExpr(_) => true,
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => true,
        SelectItem::ExprWithAliases { .. } => true, // 多别名形态 translator 返回空串
    }
}

/// 表达式是否含子查询（递归 BinaryOp/UnaryOp/Nested）。
pub fn expr_has_subquery(e: &Expr) -> bool {
    match e {
        Expr::Subquery(_) | Expr::Exists { .. } | Expr::InSubquery { .. } => true,
        Expr::BinaryOp { left, right, .. } => expr_has_subquery(left) || expr_has_subquery(right),
        Expr::UnaryOp { expr, .. } => expr_has_subquery(expr),
        Expr::Nested(e) => expr_has_subquery(e),
        _ => false,
    }
}

/// 投影项是否包含函数调用。
pub fn proj_has_function(item: &SelectItem) -> bool {
    match item {
        SelectItem::UnnamedExpr(e) | SelectItem::ExprWithAlias { expr: e, .. } => {
            expr_has_function(e)
        }
        _ => false,
    }
}

/// 表达式是否包含函数调用（递归 BinaryOp 两边）。
pub fn expr_has_function(e: &Expr) -> bool {
    match e {
        Expr::Function(_) => true,
        Expr::BinaryOp { left, right, .. } => expr_has_function(left) || expr_has_function(right),
        _ => false,
    }
}
