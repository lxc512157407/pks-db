//! information_schema 视图可更新性判定（plan63 批 B，updatable_views.slt 矿）。
//!
//! PG 语义镜像（information_schema.views.is_updatable / columns.is_updatable）：
//! - **表级**：视图为"自动可更新"（单基表、无 JOIN/聚合/DISTINCT/GROUP BY/
//!   HAVING/LIMIT/OFFSET/集合操作/WITH、FROM 是裸表）⇒ YES——表达式列与
//!   重复列**不否决表级**（PG：`SELECT a, upper(b) FROM t` 是 updatable 视图，
//!   只是 upper(b) 列不可更新）。
//! - **列级**：裸基表列（含别名裸列，如 `a AS aa`）⇒ YES；表达式/函数/系统列
//!   （ctid 等）⇒ NO。
//! - 基表本身不可更新（基表是视图/序列/VALUES/SRF）⇒ 视图整体 NO（ro_view17/19）。
//!
//! 与 DML 改写器（`df_view_dml::resolve_simple_view`）的差异：改写器要求投影
//! 全裸列（赋值列名定位需要）；本判定只做**目录报告**，标准更宽——两处口径
//! 分立是 PG 同款（PG 的 rewriteAnalysis 也比 information_schema 严）。
//! 共用件：`table_factor_name`（裸表名提取）。
//!
//! 非 sql-compat feature：无 sqlparser 解析能力，降级为恒 NO（目录保守
//! 报告——不谎报可更新）。

#[cfg(feature = "sql-compat")]
use sqlparser::ast::{Expr, SelectItem, SetExpr, Statement};

/// 判定结果：表级可更新性 + 每个投影列的可更新性（按投影顺序）。
pub(crate) struct ViewUpdatability {
    /// 表级：自动可更新（information_schema.views.is_updatable /
    /// is_insertable_into 同值；is_trigger_* 恒 NO——PKS 无触发器可更新通道）。
    pub auto_updatable: bool,
    /// 列级：与投影一一对应（true = 该列可更新）。
    pub column_flags: Vec<bool>,
}

/// 分析 CREATE VIEW 原文（views.json 存的完整 SQL，含 CREATE 前缀）。
/// 解析失败/非 CREATE VIEW ⇒ 整体 NO（列数未知时 column_flags 为空——
/// 调用方对非 updatable 视图的列全填 NO）。
#[cfg(feature = "sql-compat")]
pub(crate) fn analyze_view_updatability(
    view_sql: &str,
    base_updatable: &dyn Fn(&str) -> bool,
) -> ViewUpdatability {
    let no = ViewUpdatability {
        auto_updatable: false,
        column_flags: vec![],
    };
    let Ok(stmts) =
        sqlparser::parser::Parser::parse_sql(&sqlparser::dialect::GenericDialect {}, view_sql)
    else {
        return no;
    };
    let Some(stmt) = stmts.into_iter().next() else {
        return no;
    };
    let Statement::CreateView(cv) = &stmt else {
        return no;
    };

    let SetExpr::Select(select) = cv.query.body.as_ref() else {
        // 集合操作（UNION 等）⇒ 不可更新
        return no;
    };
    if select.distinct.is_some() {
        return no;
    }
    let group_has_exprs = match &select.group_by {
        sqlparser::ast::GroupByExpr::All(_) => true,
        sqlparser::ast::GroupByExpr::Expressions(exprs, _) => !exprs.is_empty(),
    };
    if group_has_exprs || select.having.is_some() {
        return no;
    }
    // WITH（CTE）⇒ 不可更新（ro_view7：WITH t AS ... SELECT * FROM t）
    let with_empty = match cv.query.with.as_ref() {
        None => true,
        Some(w) => w.cte_tables.is_empty(),
    };
    if !with_empty {
        return no;
    }
    // LIMIT/OFFSET ⇒ 不可更新（ro_view8/9；sqlparser 0.62 的 limit/offset
    // 都收敛在 limit_clause——非 None 即有分页语义）
    if cv.query.limit_clause.is_some() || cv.query.fetch.is_some() {
        return no;
    }
    // 单基表、无 JOIN（ro_view11 双基表）
    let Some(from) = select.from.first() else {
        return no; // 无 FROM（ro_view10）
    };
    if !from.joins.is_empty() || select.from.len() > 1 {
        return no;
    }
    // FROM 必须是裸表（无别名——别名基表在 PG 里其实可更新，但 DML 改写器
    // 不支持别名基表，目录面与其保持一致判 NO，避免"报告可更新但改写拒绝"
    // 的目录谎言；子查询/VALUES/SRF 形态此处天然 None）
    let Some(base) = crate::router::df_view_dml::table_factor_name(&from.relation) else {
        return no;
    };
    // 基表本身必须可更新（视图上的视图/序列 ⇒ NO）
    if !base_updatable(&base) {
        return no;
    }

    // 列级：裸列（含 `a AS aa` 带别名裸列）YES；表达式/函数/系统列 NO。
    // 表级：全部投影判定后仍 YES（表达式列不否决表级——PG 同款）。
    let mut flags = Vec::with_capacity(select.projection.len());
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(Expr::Identifier(_)) => flags.push(true),
            SelectItem::ExprWithAlias { expr: Expr::Identifier(_), .. } => flags.push(true),
            // Wildcard 投影由调用方按基表列数展开（全 YES）
            SelectItem::Wildcard(_) => flags.push(true),
            _ => flags.push(false),
        }
    }
    ViewUpdatability {
        auto_updatable: true,
        column_flags: flags,
    }
}

/// 非 sql-compat 降级：无解析能力 ⇒ 恒 NO（保守，不谎报）。
#[cfg(not(feature = "sql-compat"))]
pub(crate) fn analyze_view_updatability(
    _view_sql: &str,
    _base_updatable: &dyn Fn(&str) -> bool,
) -> ViewUpdatability {
    ViewUpdatability {
        auto_updatable: false,
        column_flags: vec![],
    }
}
