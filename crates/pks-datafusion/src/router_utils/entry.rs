use super::*;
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

/// 保留大写、`SELECT i FROM integers` 的 DF 折叠查不到（catalog sweep 实锤
/// 'No field named i. Did you mean "I"'）。
pub fn normalize_ident(ident: &sqlparser::ast::Ident) -> String {
    if ident.quote_style.is_some() {
        ident.value.clone()
    } else {
        ident.value.to_ascii_lowercase()
    }
}


/// ObjectName → 去掉 schema 前缀的叶子表名。
pub fn leaf_name(name: &ObjectName) -> String {
    let full = crate::sql_compat::parser::extract_object_name(name);
    full.rsplit_once('.')
        .map(|(_, b)| b.to_string())
        .unwrap_or(full)
}

/// 叶子表名 + PG 折叠：裸标识符小写、带引号保留原样。
///
/// 与 `CREATE TABLE` 的建表名折叠和 translator 的 `extract_object_name`
/// 同口径。此前 DROP 侧用 `leaf_name` 不折叠：`CREATE TABLE T` 存 "t"，
/// `DROP TABLE T` 查 "T" → `table not found`，共享 catalog 下后续 CREATE
/// 报 already exists、表 schema 不更新 → INSERT 全灭
/// （foreign_key.slt 实锚：DROP TABLE FKTABLE 级联）。
pub fn folded_leaf_name(name: &ObjectName) -> String {
    match name.0.last() {
        Some(sqlparser::ast::ObjectNamePart::Identifier(ident)) => normalize_ident(ident),
        Some(other) => other.to_string().to_ascii_lowercase(),
        None => leaf_name(name),
    }
}


/// 表达式是否包含函数调用（递归 BinaryOp 两边）。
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

    // ── extract_pitr_version（时间旅行提取，plan64 双轴）────────────────

    #[test]
    fn test_pitr_system_time_as_of_numeric() {
        let sql = "SELECT * FROM t FOR SYSTEM_TIME AS OF 42";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert_eq!(
            extract_pitr_version(&stmt),
            Some(("t".to_string(), 42, false)),
            "裸数字 = LSN 轴（原语义）"
        );
    }

    #[test]
    fn test_pitr_timestamp_as_of_numeric_is_commit_ts_axis() {
        let sql = "SELECT * FROM t TIMESTAMP AS OF 42";
        let stmt = parse_sql(sql).unwrap().pop().unwrap();
        assert_eq!(
            extract_pitr_version(&stmt),
            Some(("t".to_string(), 42, true)),
            "TIMESTAMP AS OF 裸数字 = commit_ts 轴（plan64 文件快照代际）"
        );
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

