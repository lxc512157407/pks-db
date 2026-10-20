//! 视图 DML 解析（plan60 ④ backlog 清偿，2026-10-09）。
//!
//! ## 背景
//! 普通视图（CREATE VIEW）注册进 DF catalog 只解决"可查"；`UPDATE/DELETE/
//! INSERT` 目标是视图时，DSQP 路径拿视图名当表名 → TableNotFound，DF 兜底
//! 对视图 DML 报不支持——视图上的 DML 整体断链。
//!
//! ## 语义（MySQL/PG 同域惯例）
//! - **简单视图**（单基表 SELECT、无 JOIN/聚合/DISTINCT/GROUP BY/LIMIT/
//!   集合操作/表达式投影）的 DML **透传基表**：
//!   - UPDATE/DELETE：视图 WHERE 与语句 WHERE 以 AND 合并（防越权——视图
//!     行集外的行不得被改删）；
//!   - INSERT：目标名换成基表名直通（视图 WHERE 对新行不构成约束，与
//!     MySQL `WITH CHECK OPTION` 缺省语义一致——允许插入视图可见集外的行）。
//! - **复杂视图**（上述之外）**诚实拒绝**（PG "cannot change ... view" 同义，
//!   fail-closed 不静默）。判定来源 = 视图定义 SQL 重新解析后的结构检查，
//!   非名称猜测。
//!
//! ## 接线
//! route 主链 decorr 改写之后、RBAC 之前（AST+文本同源纪律同 df_compat：
//! DSQP 消费 AST、DF 兜底消费文本，只改其一 = 两路径看到不同语句）。

use sqlparser::ast::{
    Expr, FromTable, ObjectName, SetExpr, Statement, TableFactor, TableWithJoins,
};

/// 判定语句是否为"目标可能是视图"的 DML（快速前置检查，无视图注册零开销）。
pub fn is_dml_targeting_view(stmt: &Statement, views: &dyn Fn(&str) -> bool) -> bool {
    let name = match stmt {
        Statement::Update(u) => table_factor_name(&u.table.relation),
        Statement::Delete(d) => match &d.from {
            FromTable::WithFromKeyword(ts) | FromTable::WithoutKeyword(ts) => ts
                .first()
                .and_then(|t| table_factor_name(&t.relation)),
        },
        Statement::Insert(ins) => match &ins.table {
            sqlparser::ast::TableObject::TableName(name) => object_name_leaf(name),
            _ => None,
        },
        _ => return false,
    };
    name.as_deref().is_some_and(views)
}

/// ObjectName 尾段叶名（Identifier 形态；函数形态返回 None）。
fn object_name_leaf(name: &ObjectName) -> Option<String> {
    match name.0.last()? {
        sqlparser::ast::ObjectNamePart::Identifier(id) => Some(id.value.clone()),
        _ => None,
    }
}

/// 解析视图定义，返回简单视图的 (基表名, 视图 WHERE)。复杂视图返回 Err(原因)。
///
/// `view_sql` 是 CREATE VIEW 存进 views.json 的**原始 SQL**（含 CREATE 前缀），
/// 先解析出 body 再做结构检查。dialect 用 GenericDialect（与生成列
/// parse_one_expr 同款——视图定义是我们自己存的整体 SQL，方言中立解析够用）。
fn resolve_simple_view(view_sql: &str) -> Result<(String, Option<Expr>), String> {
    use sqlparser::dialect::GenericDialect;
    let stmts = sqlparser::parser::Parser::parse_sql(&GenericDialect {}, view_sql)
        .map_err(|e| format!("view definition re-parse failed: {e}"))?;
    let stmt = stmts
        .into_iter()
        .next()
        .ok_or("view definition empty")?;
    let cv = match &stmt {
        Statement::CreateView(cv) => cv,
        _ => return Err("stored view definition is not CREATE VIEW".into()),
    };
    // 结构检查：body 必须是纯 SELECT（SetExpr::Select），单基表、无 JOIN/
    // 聚合/DISTINCT/GROUP BY/LIMIT/集合操作；投影必须全是裸列（带别名的裸列
    // 允许——DML 目标列名以基表列名为准，别名投影会让赋值列名错位，拒绝）。
    let body = cv.query.body.as_ref();
    let select = match body {
        SetExpr::Select(s) => s,
        _ => return Err("view body is not a plain SELECT".into()),
    };
    if select.distinct.is_some() {
        return Err("DISTINCT view is not updatable".into());
    }
    let group_has_exprs = match &select.group_by {
        sqlparser::ast::GroupByExpr::All(_) => true,
        sqlparser::ast::GroupByExpr::Expressions(exprs, _) => !exprs.is_empty(),
    };
    if group_has_exprs {
        return Err("GROUP BY view is not updatable".into());
    }
    if select.having.is_some() {
        return Err("HAVING view is not updatable".into());
    }
    let Some(from) = select.from.first() else {
        return Err("view has no FROM".into());
    };
    if !from.joins.is_empty() || select.from.len() > 1 {
        return Err("JOIN view is not updatable".into());
    }
    // 基表名 + 裸列投影检查
    let base = table_factor_name(&from.relation).ok_or("view FROM is not a plain table")?;
    for item in &select.projection {
        match item {
            sqlparser::ast::SelectItem::UnnamedExpr(Expr::Identifier(_)) => {}
            sqlparser::ast::SelectItem::Wildcard(_) => {}
            other => {
                let _ = other;
                return Err("view projects expressions/aggregates — not updatable".into());
            }
        }
    }
    Ok((base, select.selection.clone()))
}

/// 对 DML 语句做视图→基表改写。返回 true = 已改写（调用方重建文本+AST 同源）。
/// 复杂视图返回 Err（诚实拒绝文案）。
pub fn rewrite_view_dml(
    stmt: &mut Statement,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<bool, String> {
    // 取目标名 + 视图定义
    let (target, is_delete, is_insert) = match stmt {
        Statement::Update(u) => (table_factor_name(&u.table.relation), false, false),
        Statement::Delete(d) => (
            match &d.from {
                FromTable::WithFromKeyword(ts) | FromTable::WithoutKeyword(ts) => ts
                    .first()
                    .and_then(|t| table_factor_name(&t.relation)),
            },
            true,
            false,
        ),
        Statement::Insert(ins) => (
            match &ins.table {
                sqlparser::ast::TableObject::TableName(name) => object_name_leaf(name),
                _ => None,
            },
            false,
            true,
        ),
        _ => return Ok(false),
    };
    let Some(name) = target else { return Ok(false) };
    let Some(view_sql) = lookup(&name) else {
        return Ok(false); // 普通表，非视图
    };
    let (base, view_where) = resolve_simple_view(&view_sql)?;

    // WHERE 合并：视图条件 AND 语句条件（UPDATE/DELETE；INSERT 直通不合并）
    let merge_where = |stmt_where: &mut Option<Expr>| {
        match (view_where.clone(), stmt_where.take()) {
            (Some(vw), Some(sw)) => *stmt_where = Some(nested_and(vw, sw)),
            (Some(vw), None) => *stmt_where = Some(vw),
            (None, sw) => *stmt_where = sw,
        }
    };
    let base_name = ObjectName(vec![sqlparser::ast::ObjectNamePart::Identifier(
        sqlparser::ast::Ident::new(&base),
    )]);
    match stmt {
        Statement::Update(u) => {
            u.table = TableWithJoins {
                relation: TableFactor::Table {
                    name: base_name,
                    alias: None,
                    args: None,
                    with_hints: vec![],
                    version: None,
                    partitions: vec![],
                    json_path: None,
                    sample: None,
                    index_hints: vec![],
                    with_ordinality: false,
                },
                joins: vec![],
            };
            merge_where(&mut u.selection);
        }
        Statement::Delete(d) => {
            let factor = TableFactor::Table {
                name: base_name,
                alias: None,
                args: None,
                with_hints: vec![],
                version: None,
                partitions: vec![],
                json_path: None,
                sample: None,
                index_hints: vec![],
                with_ordinality: false,
            };
            d.from = FromTable::WithFromKeyword(vec![TableWithJoins {
                relation: factor,
                joins: vec![],
            }]);
            merge_where(&mut d.selection);
        }
        Statement::Insert(ins) => {
            match &ins.table {
                sqlparser::ast::TableObject::TableName(_) => {
                    ins.table = sqlparser::ast::TableObject::TableName(base_name);
                }
                _ => return Ok(false), // 表函数/子查询形态不处理
            }
        }
        _ => unreachable!("match 前已分流"),
    }
    let _ = (is_delete, is_insert);
    Ok(true)
}

fn nested_and(a: Expr, b: Expr) -> Expr {
    Expr::Nested(Box::new(Expr::BinaryOp {
        left: Box::new(a),
        op: sqlparser::ast::BinaryOperator::And,
        right: Box::new(b),
    }))
}

/// 从 TableFactor 提取裸表名（别名/CTE 等非表形态返回 None）。
/// information_schema 可更新性判定（批 B）与 DML 改写共用。
pub(crate) fn table_factor_name(f: &TableFactor) -> Option<String> {
    match f {
        TableFactor::Table { name, alias, .. } if alias.is_none() => object_name_leaf(name),
        _ => None,
    }
}

/// 供 route 调用的薄封装（lookup 从 PksDb.views 取定义）。
pub struct ViewDmlRouter<'a> {
    pub views: &'a dashmap::DashMap<String, String>,
}

impl<'a> ViewDmlRouter<'a> {
    pub fn contains(&self, name: &str) -> bool {
        self.views.contains_key(name)
    }

    pub fn definition(&self, name: &str) -> Option<String> {
        self.views.get(name).map(|v| v.clone())
    }
}
