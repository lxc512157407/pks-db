//! 路由器辅助函数
//!
//! 提供表名提取、缓存失效、SQL复杂度检测等辅助功能。

use sqlparser::ast::{
    Expr, FromTable, GroupByExpr, ObjectName, SelectItem, SetExpr, Statement, TableFactor,
    TableObject, TableVersion, Value, ValueWithSpan,
};

/// 提取 SELECT 涉及的全部表名（FROM 主表 + JOIN 表），供执行缓存按表失效。
///
/// 直接消费已解析的 AST（避免重复解析）。
pub fn statement_table_names(stmt: &Statement) -> Vec<String> {
    let Statement::Query(query) = stmt else {
        return Vec::new();
    };
    let mut tables = Vec::new();
    if let SetExpr::Select(select) = &*query.body {
        for twj in &select.from {
            collect_table(&twj.relation, &mut tables);
            for join in &twj.joins {
                collect_table(&join.relation, &mut tables);
            }
        }
    }
    tables
}

/// 从单个 TableFactor 收集表名（去掉 schema 前缀，仅保留表名）。
pub fn collect_table(tf: &TableFactor, out: &mut Vec<String>) {
    if let TableFactor::Table { name, .. } = tf {
        out.push(leaf_name(name));
    }
}

/// PITR 时间旅行：从 AST 提取 `FOR SYSTEM_TIME AS OF <lsn>` / `VERSION AS OF <lsn>`。
///
/// 遍历 SELECT 的 FROM 主表及 JOIN 表，找到首个带 `TableVersion` 的表，
/// 从其 version 表达式提取 LSN（仅支持数字字面量）。
/// 非数字（如 TIMESTAMP 表达式）返回 None——v2 再做 TIMESTAMP→LSN 映射。
///
/// 这是 DataFusion 原生路径的入口：sqlparser（PksDialect）已把该子句解析进
/// `TableFactor::Table.version`，本函数只做提取，不重造解析轮子。
pub fn extract_pitr_version(stmt: &Statement) -> Option<(String, u64)> {
    let Statement::Query(query) = stmt else {
        return None;
    };
    let SetExpr::Select(select) = &*query.body else {
        return None;
    };
    for twj in &select.from {
        if let Some(hit) = table_factor_pitr(&twj.relation) {
            return Some(hit);
        }
        for join in &twj.joins {
            if let Some(hit) = table_factor_pitr(&join.relation) {
                return Some(hit);
            }
        }
    }
    None
}

/// 从单个 TableFactor 提取 PITR version（table 名 + LSN）。
fn table_factor_pitr(tf: &TableFactor) -> Option<(String, u64)> {
    let TableFactor::Table { name, version, .. } = tf else {
        return None;
    };
    let tv = version.as_ref()?;
    // 仅 LSN 语义：ForSystemTimeAsOf（SQL:2011 标准）/ VersionAsOf（Databricks）。
    // TimestampAsOf / Function / Changes 涉及时间戳/函数映射，v2 再支持。
    let expr = match tv {
        TableVersion::ForSystemTimeAsOf(e) | TableVersion::VersionAsOf(e) => e,
        _ => return None,
    };
    if let Expr::Value(ValueWithSpan {
        value: Value::Number(s, _),
        ..
    }) = expr
    {
        let lsn: u64 = s.parse().ok()?;
        return Some((leaf_name(name), lsn));
    }
    None
}

/// ObjectName → 去掉 schema 前缀的叶子表名。
pub fn leaf_name(name: &ObjectName) -> String {
    let full = crate::sql_compat::parser::extract_object_name(name);
    full.rsplit_once('.')
        .map(|(_, b)| b.to_string())
        .unwrap_or(full)
}

/// 失效范围：数据写→涉及表；DDL→全部。
pub enum InvalidationScope {
    Tables(Vec<String>),
    All,
}

/// 判定写/DDL 的失效范围（直接消费 AST，避免重复解析）。读 SQL 返回 `None`。
pub fn write_invalidation_for_stmt(stmt: &Statement) -> Option<InvalidationScope> {
    match stmt {
        Statement::Insert(ins) => {
            let tables = match &ins.table {
                TableObject::TableName(name) => vec![leaf_name(name)],
                _ => vec![],
            };
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Update(upd) => {
            let mut tables = Vec::new();
            collect_table(&upd.table.relation, &mut tables);
            Some(InvalidationScope::Tables(tables))
        }
        Statement::Delete(del) => {
            // 优先用 DELETE 显式声明的表名；否则从 FROM 子句取
            let mut tables: Vec<String> = del.tables.iter().map(leaf_name).collect();
            if tables.is_empty() {
                match &del.from {
                    FromTable::WithFromKeyword(twj) | FromTable::WithoutKeyword(twj) => {
                        for t in twj {
                            collect_table(&t.relation, &mut tables);
                        }
                    }
                }
            }
            Some(InvalidationScope::Tables(tables))
        }
        // DDL / TRUNCATE：schema 或全表变化 → 失效全部
        Statement::CreateTable(_)
        | Statement::AlterTable(_)
        | Statement::Drop { .. }
        | Statement::Truncate(_) => Some(InvalidationScope::All),
        _ => None, // 读
    }
}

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
/// DSQP 转译只认裸标识符与 `*`——其余形态 extract_column_name 返回空串，
/// 会以空列名查询导致全 NULL（见 is_complex_statement 内注释）。
fn proj_has_nonsimple_expr(item: &SelectItem) -> bool {
    match item {
        SelectItem::UnnamedExpr(Expr::Identifier(_)) => false,
        SelectItem::ExprWithAlias { expr, .. } => !matches!(expr, Expr::Identifier(_)),
        SelectItem::UnnamedExpr(_) => true,
        SelectItem::Wildcard(_) | SelectItem::QualifiedWildcard(_, _) => false,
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

/// 从 SELECT 语句中提取 WHERE 条件字符串（用于联邦查询按需本地化）。
///
/// 仅处理简单单表 SELECT；复杂查询（JOIN/子查询等）返回 None。
/// 返回的字符串可直接用于 `CopyEngine::copy_where` 的 condition 参数。
pub fn extract_where_clause(sql: &str) -> Option<String> {
    let stmts = crate::sql_compat::parser::parse_sql(sql).ok()?;
    let stmt = stmts.into_iter().next()?;
    let Statement::Query(query) = stmt else {
        return None;
    };
    let SetExpr::Select(select) = &*query.body else {
        return None;
    };
    // 仅单表查询才按需复制（多表 JOIN 无法简单映射 condition）
    if select.from.len() != 1 {
        return None;
    }
    select.selection.as_ref().map(|expr| expr.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql_compat::parser::parse_sql;

    #[test]
    fn test_statement_table_names_simple() {
        let sql = "SELECT * FROM users";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        let tables = statement_table_names(&stmt);
        assert_eq!(tables, vec!["users"]);
    }

    #[test]
    fn test_statement_table_names_with_join() {
        let sql = "SELECT * FROM users JOIN orders ON users.id = orders.user_id";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        let tables = statement_table_names(&stmt);
        assert_eq!(tables.len(), 2);
        assert!(tables.contains(&"users".to_string()));
        assert!(tables.contains(&"orders".to_string()));
    }

    #[test]
    fn test_is_complex_statement_with_join() {
        let sql = "SELECT * FROM users JOIN orders ON users.id = orders.user_id";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(is_complex_statement(&stmt));
    }

    #[test]
    fn test_is_complex_statement_simple() {
        let sql = "SELECT * FROM users WHERE id = 1";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(!is_complex_statement(&stmt));
    }

    #[test]
    fn test_is_complex_statement_with_group_by() {
        let sql = "SELECT status, COUNT(*) FROM users GROUP BY status";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(is_complex_statement(&stmt));
    }
}
