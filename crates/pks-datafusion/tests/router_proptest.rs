//! pks-datafusion 路由器层属性测试
//!
//! Plan41 §11.18：proptest 扩面——核心路由 crate（此前 0 proptest）
//!
//! 属性清单：
//! 1. is_complex_statement 确定性：同一 Statement → 同一判定
//! 2. 简单 SELECT（无 JOIN/GROUP BY/聚合/子查询/表达式投影）→ 不复杂（走 DSQP）
//! 3. 复杂 SELECT（JOIN/GROUP BY/聚合/子查询/DISTINCT/表达式投影）→ 复杂（交 DataFusion）
//! 4. 复杂度单调性：把任意可解析 SELECT 包一层派生表 → 必复杂
//!    （SetExpr::Query 分支，防回归 2026-09-05 SLT select1 静默全 NULL 家族）
//! 5. statement_table_names 提取完整性：JOIN 语句两表都被提取
//! 6. 写语句失效范围语义：INSERT/UPDATE/DELETE → Tables；DDL → All；SELECT → None
//!
//! router_utils 模块在 `sql-compat` feature 门后，无 feature 时本文件空编译。
#![cfg(feature = "sql-compat")]

use pks_datafusion::router_utils::{
    is_complex_statement, normalize_ident, statement_table_names, write_invalidation_for_stmt,
    InvalidationScope,
};
use proptest::prelude::*;
use sqlparser::ast::Statement;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;

fn any_table_name() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,20}"
}

fn any_column_name() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,15}"
}

fn any_simple_select() -> impl Strategy<Value = String> {
    // 契约对齐（2026-09-15 拍板，complexity.rs proj_has_nonsimple_expr）：`*`
    // 通配投影交 DataFusion（DSQP 出口无投影名 → 列序漂移），属**复杂**形态。
    // 简单 SELECT 生成器改为裸列投影。
    (any_table_name(), any_column_name()).prop_map(|(t, c)| format!("SELECT {c} FROM {t}"))
}

fn any_select_with_columns() -> impl Strategy<Value = String> {
    (any_table_name(), any_column_name(), 0u8..3).prop_map(|(t, c, which)| match which {
        0 => format!("SELECT {c} FROM {t}"),
        1 => format!("SELECT {c} AS alias_{c} FROM {t}"),
        _ => format!("SELECT {c}, {c} FROM {t}"),
    })
}

fn any_select_with_where() -> impl Strategy<Value = String> {
    // 同 any_simple_select 契约：通配投影交 DF,裸列才算简单形态
    (any_table_name(), any_column_name(), anyi32())
        .prop_map(|(t, c, v)| format!("SELECT {c} FROM {t} WHERE {c} > {v} AND {c} < {v} + 100"))
}

fn anyi32() -> impl Strategy<Value = i32> {
    any::<i32>()
}

fn any_select_with_join() -> impl Strategy<Value = String> {
    (any_table_name(), any_table_name(), any_column_name())
        .prop_map(|(t1, t2, c)| format!("SELECT * FROM {t1} JOIN {t2} ON {t1}.{c} = {t2}.{c}"))
}

fn any_select_with_group_by() -> impl Strategy<Value = String> {
    (any_table_name(), any_column_name())
        .prop_map(|(t, c)| format!("SELECT {c}, COUNT(*) FROM {t} GROUP BY {c}"))
}

fn any_select_with_subquery() -> impl Strategy<Value = String> {
    (any_table_name(), any_table_name())
        .prop_map(|(t1, t2)| format!("SELECT * FROM {t1} WHERE id IN (SELECT id FROM {t2})"))
}

fn parse_one(sql: &str) -> Statement {
    let stmts = Parser::new(&PostgreSqlDialect {})
        .try_with_sql(sql)
        .expect("tokenize failed")
        .parse_statements()
        .expect("parse failed");
    assert_eq!(stmts.len(), 1, "expected single statement: {sql}");
    stmts.into_iter().next().unwrap()
}

proptest! {
    /// 属性 1：is_complex_statement 确定性（纯函数，双调用一致）
    #[test]
    fn prop_is_complex_deterministic(
        simple in any_simple_select(),
        joined in any_select_with_join(),
    ) {
        let s = parse_one(&simple);
        prop_assert_eq!(is_complex_statement(&s), is_complex_statement(&s));
        let j = parse_one(&joined);
        prop_assert_eq!(is_complex_statement(&j), is_complex_statement(&j));
    }

    /// 属性 2：简单 SELECT 不复杂（走 DSQP 转译路径）
    #[test]
    fn prop_simple_select_not_complex(
        plain in any_simple_select(),
        cols in any_select_with_columns(),
        with_where in any_select_with_where(),
    ) {
        for sql in [&plain, &cols, &with_where] {
            let s = parse_one(sql);
            prop_assert!(!is_complex_statement(&s), "should not be complex: {sql}");
        }
    }

    /// 属性 3：复杂形态必判复杂
    #[test]
    fn prop_complex_forms_are_complex(
        joined in any_select_with_join(),
        grouped in any_select_with_group_by(),
        subq in any_select_with_subquery(),
    ) {
        for sql in [&joined, &grouped, &subq] {
            let s = parse_one(sql);
            prop_assert!(is_complex_statement(&s), "should be complex: {sql}");
        }
    }

    /// 属性 4：派生表双防线（§11.20 修复后契约）——
    /// ①is_complex_statement 必判复杂（TableFactor::Derived 分支，直接路由 DF，
    ///   省一次注定失败的转译）；②DSQP translator 仍显式拒绝（纵深防御——
    ///   若未来 translator 对 Derived 静默放行会产生静默数据错误，此测试必红）。
    #[test]
    fn prop_derived_table_rejected_by_translator(
        plain in any_simple_select(),
        joined in any_select_with_join(),
    ) {
        for inner in [&plain, &joined] {
            let wrapped = format!("SELECT * FROM ({inner}) AS derived");
            let s = parse_one(&wrapped);
            // 防线①：判定层直接拦（§11.20 修复）
            prop_assert!(
                is_complex_statement(&s),
                "derived table must be judged complex (routes to DF directly): {wrapped}"
            );
            // 防线②：translator 显式 Err 拒绝（纵深防御不随修复移除）
            let translated = pks_datafusion::sql_compat::translator::translate_statement_to_dsqp(s.clone());
            prop_assert!(
                translated.is_err(),
                "translator must explicitly reject derived table (else silent data corruption): {wrapped}"
            );
        }
    }

    /// 属性 5：JOIN 语句两表都被提取（缓存按表失效的正确性前提）
    #[test]
    fn prop_join_table_names_extraction(
        joined in any_select_with_join(),
        t1 in any_table_name(),
        t2 in any_table_name(),
    ) {
        let s = parse_one(&joined);
        let tables = statement_table_names(&s);
        prop_assert!(tables.len() >= 2, "JOIN must extract >=2 tables: {tables:?} from {joined}");

        // 独立构造同形态语句断言表名精确匹配（生成器保证 t1 != t2 的形态由 proptest 探索）
        let sql = format!("SELECT * FROM {t1} JOIN {t2} ON {t1}.id = {t2}.id");
        let s = parse_one(&sql);
        let tables = statement_table_names(&s);
        prop_assert!(tables.contains(&t1), "missing {t1} in {tables:?}");
        prop_assert!(tables.contains(&t2), "missing {t2} in {tables:?}");
    }

    /// 属性 6：normalize_ident——带引号保大小写，裸标识符小写化
    #[test]
    fn prop_normalize_ident_case_semantics(word in "[A-Za-z][A-Za-z0-9_]{0,15}") {
        use sqlparser::ast::ObjectNamePart;
        // 引号标识符：原样保留
        let s = parse_one(r#"SELECT "MyTable".col FROM "MyTable""#);
        if let sqlparser::ast::Statement::Query(q) = &s {
            if let sqlparser::ast::SetExpr::Select(sel) = &*q.body {
                if let Some(sqlparser::ast::TableWithJoins { relation: sqlparser::ast::TableFactor::Table { name: tbl, .. }, .. }) = sel.from.first() {
                    if let Some(ObjectNamePart::Identifier(ident)) = tbl.0.last() {
                        prop_assert_eq!(normalize_ident(ident), "MyTable");
                    }
                }
            }
        }
        // 裸标识符：ASCII 小写化
        let s2 = parse_one(&format!("SELECT col FROM {word}"));
        if let sqlparser::ast::Statement::Query(q) = &s2 {
            if let sqlparser::ast::SetExpr::Select(sel) = &*q.body {
                if let Some(sqlparser::ast::TableWithJoins { relation: sqlparser::ast::TableFactor::Table { name: tbl, .. }, .. }) = sel.from.first() {
                    if let Some(ObjectNamePart::Identifier(ident)) = tbl.0.last() {
                        prop_assert_eq!(normalize_ident(ident), word.to_ascii_lowercase());
                    }
                }
            }
        }
    }
}

/// 确定性枚举边界测试（proptest! 宏需至少一个 `in` 参数，枚举场景用普通 #[test]——
/// plan41 §11.16 教训入档）
#[cfg(test)]
mod enum_boundary_tests {
    use super::*;

    fn scope_kind(stmt: &Statement) -> Option<&'static str> {
        match write_invalidation_for_stmt(stmt) {
            Some(InvalidationScope::All) => Some("all"),
            Some(InvalidationScope::Tables(_)) => Some("tables"),
            None => None,
        }
    }

    #[test]
    fn writes_invalidate_their_tables() {
        for sql in [
            "INSERT INTO t (a, b) VALUES (1, 2)",
            "UPDATE t SET a = 1 WHERE b = 2",
            "DELETE FROM t WHERE a = 1",
        ] {
            assert_eq!(scope_kind(&parse_one(sql)), Some("tables"), "{sql}");
        }
    }

    #[test]
    fn ddl_invalidates_all() {
        for sql in [
            "CREATE TABLE t (a INT)",
            "DROP TABLE t",
            "TRUNCATE TABLE t",
            "ALTER TABLE t ADD COLUMN c INT",
        ] {
            assert_eq!(scope_kind(&parse_one(sql)), Some("all"), "{sql}");
        }
    }

    #[test]
    fn reads_do_not_invalidate() {
        for sql in ["SELECT * FROM t", "SELECT a FROM t WHERE x = 1"] {
            assert_eq!(scope_kind(&parse_one(sql)), None, "{sql}");
        }
    }

    #[test]
    fn complex_form_catalog() {
        let complex = [
            "SELECT * FROM t1 JOIN t2 ON t1.id = t2.id",
            "SELECT a, COUNT(*) FROM t GROUP BY a",
            "SELECT * FROM t WHERE a IN (SELECT b FROM s)",
            "SELECT DISTINCT a FROM t",
            "SELECT * FROM t WHERE EXISTS (SELECT 1)",
            "WITH cte AS (SELECT 1 AS x) SELECT * FROM cte",
            "SELECT a + b FROM t",
            "SELECT CASE WHEN a > 0 THEN 1 ELSE 0 END FROM t",
            "SELECT * FROM t UNION SELECT * FROM t",
            "SELECT * FROM (SELECT * FROM t) AS d",  // §11.20 修复：Derived 分支
            // 2026-09-15 契约：`*` 通配交 DataFusion（DSQP 出口 HashMap 键序随机，
            // `*` 无投影名可恢复 → 列序漂移，leading_zeros2 语料实锤）
            "SELECT * FROM t",
        ];
        for sql in complex {
            assert!(is_complex_statement(&parse_one(sql)), "should be complex: {sql}");
        }
        let simple = [
            "SELECT a FROM t",
            "SELECT a, b FROM t",
            "SELECT a FROM t WHERE x = 1",
            "SELECT a FROM t ORDER BY a",
            "SELECT a FROM t LIMIT 10",
            "SELECT a FROM t OFFSET 5 LIMIT 10",
        ];
        for sql in simple {
            assert!(!is_complex_statement(&parse_one(sql)), "should be simple: {sql}");
        }
    }

    #[test]
    fn subquery_tables_not_extracted_at_top_level() {
        // statement_table_names 只看外层 FROM；子查询表不连坐提取
        let s = parse_one("SELECT * FROM t1 WHERE a IN (SELECT b FROM t2)");
        let tables = statement_table_names(&s);
        assert!(tables.contains(&"t1".to_string()));
        assert!(!tables.contains(&"t2".to_string()), "subquery table leaked: {tables:?}");
    }
}
