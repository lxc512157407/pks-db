//! 路由器辅助函数
//!
//! 提供表名提取、缓存失效、SQL复杂度检测等辅助功能。

use sqlparser::ast::{
    CopySource, Expr, FromTable, GroupByExpr, ObjectName, SelectItem, SetExpr, Statement,
    TableFactor, TableObject, TableVersion, Value, ValueWithSpan,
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

/// 裸标识符规范化（SQL 标准大小写不敏感的实现惯例：折叠小写）。
/// 带引号（`"HElLo"`）保留原样——引号=大小写敏感（case_insensitive_using
/// 语料正靠这一对语义测试折叠）。DSQP 路径与 DF 查询侧（enable_ident_
/// normalization 默认开）对齐，否则 `CREATE TABLE INTEGERS(I INTEGER)` 落库
/// 保留大写、`SELECT i FROM integers` 的 DF 折叠查不到（catalog sweep 实锤
/// 'No field named i. Did you mean "I"'）。
pub fn normalize_ident(ident: &sqlparser::ast::Ident) -> String {
    if ident.quote_style.is_some() {
        ident.value.clone()
    } else {
        ident.value.to_ascii_lowercase()
    }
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
        // COPY（2026-09-14 write_header_default 实锤）：FROM 方向灌数据进表 →
        // 按表失效；TO 方向改写**外部文件**——执行缓存以 SQL 文本为键，感知不到
        // 文件内容变化（同文本 read_csv 查询在 COPY TO 重写文件后命中陈旧缓存，
        // line 36 mismatch 根因）→ 只能全失效。Query 形态 FROM（COPY (SELECT..)
        // FROM file INTO t）目标表不可静态判定，保守全失效。
        Statement::Copy { source, to, .. } => {
            if *to {
                Some(InvalidationScope::All)
            } else {
                match source {
                    CopySource::Table { table_name, .. } => {
                        Some(InvalidationScope::Tables(vec![leaf_name(table_name)]))
                    }
                    CopySource::Query(_) => Some(InvalidationScope::All),
                }
            }
        }
        _ => None, // 读
    }
}

/// 文本级 COPY 失效兜底（2026-09-14 write_header_default 实锤）。
///
/// DuckDB 方言选项（`DELIMITER '\t'` 等）sqlparser PksDialect 拒解析
///（"Expect a char"）→ `parse_sql` 失败 → stmt=None，AST 级
/// `write_invalidation_for_stmt` 盲区；而执行缓存以 SQL 文本为键——
/// COPY TO 改写外部文件后，同文本 `read_csv` 查询会命中陈旧缓存。
/// 本函数在 stmt 缺位时按文本形态给出失效范围：
/// - `COPY ... TO ...`（含 `COPY (SELECT..) TO`）：改写外部文件 → `All`
///   （缓存无法追溯文件依赖）
/// - `COPY <t> FROM ...`：灌数据进表 → `Tables([t])`，表名提取不出保守 `All`
/// - `COPY INTO <t> ...`（Snowflake）：→ `Tables([t])`
///
/// 词法：只取**括号深度 0** 的词（query 形态的内层 SELECT/FROM 不干扰方向
/// 判定）；单引号字面量整体跳过。仅当文本（trim 后）以 COPY 词开头才生效
/// ——合法语句中开头为 COPY 的只有 COPY 语句本身。
pub fn copy_scope_from_text(sql: &str) -> Option<InvalidationScope> {
    let head = sql.trim_start();
    if head.len() < 4 || !head[..4].eq_ignore_ascii_case("COPY") {
        return None;
    }
    if head.as_bytes().get(4).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_') {
        return None; // COPYRIGHT 之类更长标识符开头，非 COPY 语句
    }
    // 深度 0 词序列
    let b = head.as_bytes();
    let mut tokens: Vec<String> = Vec::new();
    let mut i = 4usize;
    let mut depth = 0i32;
    let mut in_sq = false;
    while i < b.len() {
        let c = b[i];
        if in_sq {
            if c == b'\'' {
                in_sq = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'\'' => in_sq = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b';' if depth == 0 => break,
            c if depth == 0
                && (c.is_ascii_alphanumeric() || c == b'_' || c == b'"' || c == b'.') =>
            {
                let start = i;
                i += 1;
                while i < b.len()
                    && (b[i].is_ascii_alphanumeric()
                        || b[i] == b'_'
                        || b[i] == b'"'
                        || b[i] == b'.')
                {
                    i += 1;
                }
                tokens.push(head[start..i].to_ascii_uppercase());
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    let Some(first) = tokens.first() else {
        return None;
    };
    if first == "INTO" {
        // Snowflake COPY INTO <t> FROM ...
        return Some(match tokens.get(1).and_then(|t| leaf_of_token(t)) {
            Some(t) => InvalidationScope::Tables(vec![t]),
            None => InvalidationScope::All,
        });
    }
    if first == "TO" {
        // query 形态 COPY (SELECT..) TO 'f'：深度 0 首词即方向
        return Some(InvalidationScope::All);
    }
    let dir = tokens
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, t)| t.as_str() == "TO" || t.as_str() == "FROM")
        .map(|(_, t)| t.as_str());
    match dir {
        Some("TO") => Some(InvalidationScope::All),
        Some("FROM") => Some(match leaf_of_token(first) {
            Some(t) => InvalidationScope::Tables(vec![t]),
            None => InvalidationScope::All,
        }),
        _ => None,
    }
}

/// COPY 兜底词 → 表叶名（剥双引号与 schema 前缀，小写；空则 None）。
fn leaf_of_token(token: &str) -> Option<String> {
    let leaf = token
        .trim_matches('"')
        .rsplit('.')
        .next()?
        .to_ascii_lowercase();
    if leaf.is_empty() {
        None
    } else {
        Some(leaf)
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
        // R14 修复（文档契约兑现）：sqlparser 把 JOIN 折进单个 TableWithJoins、
        // 派生表是 TableFactor::Derived——两者 from.len() 都是 1，原判定放行。
        // 唯一调用方（spawn_background_localization）有 tables.len()==1 上游护栏
        // 故未成活 bug，但函数自身的单表契约必须自洽，不得依赖调用方兜底。
        let only = select.from.first()?;
        if !only.joins.is_empty() {
            return None;
        }
        if !matches!(only.relation, TableFactor::Table { .. }) {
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
        // 裸列投影仍是简单语句（走 DSQP）
        let sql = "SELECT id, name FROM users WHERE id = 1";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(!is_complex_statement(&stmt));
        // 🔴 契约变更（2026-09-15 用户拍板重构）：`*` 投影 DSQP 出口键序随机
        //（leading_zeros2 列序漂移实锤）→ 走 DataFusion 按 schema 序输出
        let sql = "SELECT * FROM users WHERE id = 1";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(is_complex_statement(&stmt));
    }

    #[test]
    fn test_is_complex_statement_with_group_by() {
        let sql = "SELECT status, COUNT(*) FROM users GROUP BY status";
        let stmt = parse_sql(sql).unwrap().into_iter().next().unwrap();
        assert!(is_complex_statement(&stmt));
    }

    /// COPY 失效范围（2026-09-14 write_header_default 实锤）：TO 改写外部文件
    /// → All（SQL 文本键缓存感知不到文件变化）；FROM 灌表 → 按表失效。
    /// DuckDB 选项形态 sqlparser 拒解析（DELIMITER '\t' 两字符实锤）→
    /// stmt=None，失效只能来自文本兜底 copy_scope_from_text。
    #[test]
    fn test_copy_invalidation_scope() {
        // DuckDB 语料原文（write_header_default.test line 34，含尾分号）：
        // PksDialect 拒解析（实证），AST 级失效盲区
        let to_sql =
            "COPY t TO 'target/slt-ext-tmp/t_default.tsv' WITH (DELIMITER '\\t', HEADER 0);";
        assert!(
            parse_sql(to_sql).is_err(),
            "PksDialect 拒解析 DuckDB DELIMITER 转义（实证契约，若通过则删文本兜底依赖）"
        );
        assert!(matches!(
            copy_scope_from_text(to_sql),
            Some(InvalidationScope::All)
        ));

        // PG 形态 COPY FROM（可解析）：按目标表失效
        let from_sql = "COPY t FROM 'data.csv'";
        let stmt = parse_sql(from_sql).expect("COPY FROM parseable").pop().unwrap();
        assert!(
            matches!(stmt, Statement::Copy { to: false, .. }),
            "expect Statement::Copy to=false, got {stmt:?}"
        );
        assert!(matches!(
            write_invalidation_for_stmt(&stmt),
            Some(InvalidationScope::Tables(_))
        ));

        // 读语句零失效（回归锁）
        let sel = parse_sql("SELECT * FROM t").unwrap().pop().unwrap();
        assert!(write_invalidation_for_stmt(&sel).is_none());
    }

    /// 文本级 COPY 兜底（sqlparser 拒解析 DuckDB 选项形态时的失效来源，
    /// 2026-09-14 write_header_default line 36 实锤链）。
    #[test]
    fn test_copy_scope_from_text() {
        use super::copy_scope_from_text as scope;
        // DuckDB 语料原文：TO → All
        assert!(matches!(
            scope("COPY t TO 'target/slt-ext-tmp/t_default.tsv' WITH (DELIMITER '\\t', HEADER 0);"),
            Some(InvalidationScope::All)
        ));
        // DF 形态 STORED AS / OPTIONS：TO → All
        assert!(matches!(
            scope("COPY t TO 'x.csv' STORED AS CSV OPTIONS ('format.has_header' 'false')"),
            Some(InvalidationScope::All)
        ));
        // query 形态：深度 0 首词即 TO（内层 FROM 不误判）
        assert!(matches!(
            scope("COPY (SELECT i FROM ints) TO 'x.arrow' (FORMAT ARROW)"),
            Some(InvalidationScope::All)
        ));
        // COPY <t> FROM：按表失效
        assert!(matches!(
            scope("COPY t FROM 'data/in.csv' (FORMAT CSV, HEADER 0);"),
            Some(InvalidationScope::Tables(t)) if t == vec!["t".to_string()]
        ));
        // Snowflake COPY INTO：按表失效
        assert!(matches!(
            scope("COPY INTO mydb.s FROM @~/staged;"),
            Some(InvalidationScope::Tables(t)) if t == vec!["s".to_string()]
        ));
        // 非 COPY 开头零命中
        assert!(scope("SELECT * FROM t").is_none());
        assert!(scope("").is_none());
        // 更长标识符开头（COPYRIGHT）不误命中
        assert!(scope("COPYRIGHTED_TABLE").is_none());
        // 无方向词不猜
        assert!(scope("COPY t 'x.csv'").is_none());
    }

    // ── leaf_name / collect_table（schema 前缀剥离）─────────────

    #[test]
    fn test_leaf_name_strips_schema_prefix() {
        let sql = "SELECT * FROM myschema.mytable";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert_eq!(statement_table_names(&stmt), vec!["mytable"]);

        let sql = "SELECT * FROM a.b.c";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert_eq!(statement_table_names(&stmt), vec!["c"], "多级前缀只留叶子");
    }

    #[test]
    fn test_statement_table_names_multi_from_comma() {
        let sql = "SELECT * FROM t1, t2";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        let tables = statement_table_names(&stmt);
        assert_eq!(tables.len(), 2, "逗号多表 FROM 也要收集（缓存按表失效依赖）");
    }

    #[test]
    fn test_statement_table_names_non_query_returns_empty() {
        let stmt = parse_sql("INSERT INTO t VALUES (1)").unwrap().pop().unwrap();
        assert!(statement_table_names(&stmt).is_empty(), "非 SELECT 语句返回空");
    }

    // ── extract_pitr_version（时间旅行 LSN 提取）────────────────

    #[test]
    fn test_pitr_system_time_as_of_numeric() {
        let sql = "SELECT * FROM t FOR SYSTEM_TIME AS OF 42";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert_eq!(extract_pitr_version(&stmt), Some(("t".to_string(), 42)));
    }

    #[test]
    fn test_pitr_no_version_returns_none() {
        let sql = "SELECT * FROM t";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert!(extract_pitr_version(&stmt).is_none());
    }

    #[test]
    fn test_pitr_non_query_returns_none() {
        let stmt = parse_sql("INSERT INTO t VALUES (1)").unwrap().pop().unwrap();
        assert!(extract_pitr_version(&stmt).is_none());
    }

    // ── normalize_ident（大小写折叠与引号语义）──────────────────

    #[test]
    fn test_normalize_ident_folds_case_when_unquoted() {
        let id = sqlparser::ast::Ident::new("ABC");
        assert_eq!(normalize_ident(&id), "abc");
    }

    #[test]
    fn test_normalize_ident_preserves_quoted() {
        let id = sqlparser::ast::Ident::with_quote('"', "HElLo");
        assert_eq!(normalize_ident(&id), "HElLo", "引号=大小写敏感，保留原样");
    }

    // ── write_invalidation_for_stmt 全分支矩阵 ──────────────────

    #[test]
    fn test_invalidation_insert_update_delete_target_tables() {
        let cases = [
            ("INSERT INTO t VALUES (1)", "t"),
            ("UPDATE t SET a = 1", "t"),
            ("DELETE FROM t", "t"),
        ];
        for (sql, table) in cases {
            let stmt = parse_sql(sql).unwrap().pop().unwrap();
            let scope = write_invalidation_for_stmt(&stmt)
                .unwrap_or_else(|| panic!("{sql} 应有失效范围"));
            assert!(
                matches!(scope, InvalidationScope::Tables(ref t) if t == &vec![table.to_string()]),
                "{sql} 应按表 [{table}] 失效"
            );
        }
    }

    #[test]
    fn test_invalidation_ddl_and_truncate_all() {
        let cases = [
            "CREATE TABLE t (a INT)",
            "DROP TABLE t",
            "TRUNCATE TABLE t",
        ];
        for sql in cases {
            let stmt = parse_sql(sql).unwrap().pop().unwrap();
            assert!(
                matches!(write_invalidation_for_stmt(&stmt), Some(InvalidationScope::All)),
                "{sql} 必须 ALL 失效"
            );
        }
    }

    // ── is_complex_statement 判定矩阵（DSQP 兜底路由契约）───────

    #[test]
    fn test_is_complex_matrix() {
        let complex = [
            "SELECT DISTINCT a FROM t",
            "SELECT a FROM t HAVING COUNT(*) > 1",
            "SELECT a FROM t QUALIFY RANK() OVER (ORDER BY a) = 1",
            "WITH c AS (SELECT 1) SELECT * FROM c",
            "SELECT * FROM (SELECT 1) sub",
            "SELECT a FROM t WHERE a IN (SELECT b FROM u)",
            "SELECT a FROM t UNION SELECT b FROM u",
            "SELECT a + 1 FROM t",
            "SELECT COUNT(*) FROM t",
        ];
        for sql in complex {
            let stmt = parse_sql(sql).unwrap().pop().unwrap();
            assert!(is_complex_statement(&stmt), "应判复杂: {sql}");
        }

        let simple = [
            "SELECT a, b FROM t WHERE a = 1",
            "SELECT a FROM t ORDER BY a",
            "SELECT a FROM t LIMIT 5",
        ];
        for sql in simple {
            let stmt = parse_sql(sql).unwrap().pop().unwrap();
            assert!(!is_complex_statement(&stmt), "应判简单: {sql}");
        }
    }

    #[test]
    fn test_is_complex_statement_non_query_false() {
        let stmt = parse_sql("INSERT INTO t VALUES (1)").unwrap().pop().unwrap();
        assert!(!is_complex_statement(&stmt), "DML 不走复杂度判定（转译器处理）");
    }

    // ── extract_where_clause（联邦查询按需本地化）───────────────

    #[test]
    fn test_extract_where_clause_simple_select() {
        let cond = extract_where_clause("SELECT a FROM t WHERE a > 5 AND b < 3").unwrap();
        assert_eq!(cond, "a > 5 AND b < 3");
    }

    #[test]
    fn test_extract_where_clause_no_where_returns_none() {
        assert!(extract_where_clause("SELECT a FROM t").is_none());
    }

    #[test]
    fn test_extract_where_clause_join_returns_none() {
        assert!(extract_where_clause(
            "SELECT * FROM t JOIN u ON t.id = u.id WHERE t.a > 1"
        )
        .is_none());
    }

    #[test]
    fn test_extract_where_clause_non_select_returns_none() {
        assert!(extract_where_clause("DELETE FROM t").is_none());
        assert!(extract_where_clause("NOT A SQL").is_none());
    }
}
