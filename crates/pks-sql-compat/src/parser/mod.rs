//! SQL 解析器（基于 sqlparser-rs）
//!
//! 支持 14+ SQL 方言：PostgreSQL / MySQL / SQLite / ClickHouse / DuckDB / BigQuery / MSSQL / Oracle / Snowflake / Redshift / Hive / Databricks / AnsI / Generic

use sqlparser::ast::Statement;
use sqlparser::dialect::{Dialect, MySqlDialect, PostgreSqlDialect};
use sqlparser::parser::Parser;

pub mod rewrite_identity_options;
pub mod rewrite_sequence_options;
pub mod rewrite_domain_not_null;
pub mod rewrite_insert_overriding;
pub mod rewrite_jsonb_subscript;
pub mod rewrite_pg_fulltext;
pub mod rewrite_lateral;
pub mod dialect;
pub mod extract_table;
pub mod interval_unit_clause;
pub mod parse_sql;
pub mod rewrite_copy;
pub mod rewrite_files;
pub mod rewrite_frame_exclude;
pub mod rewrite_match_against;
pub mod rewrite_mode_within_group;
pub mod rewrite_numeric_special;
pub mod rewrite_decimal_overflow;
pub mod rewrite_temporal_special;
pub mod rewrite_variadic;
pub mod rewrite_srf_alias;
pub mod rewrite_pg_array_cast;
pub mod rewrite_dollar_procedure;
pub mod rewrite_fetch_direction;
pub mod rewrite_uuid_ops;
pub mod rewrite_array_subquery;
pub mod rewrite_from_repeat;
pub mod rewrite_mysql;
pub mod rewrite_partition;
pub mod rewrite_pgvector_ops;
pub mod rewrite_backref_regex;
pub mod rewrite_substring_similar;
pub mod rewrite_like_escape;

pub use dialect::*;
pub use extract_table::*;
pub use parse_sql::*;
pub use rewrite_copy::*;
pub use rewrite_files::*;
pub use rewrite_frame_exclude::*;
pub use rewrite_jsonb_subscript::*;
pub use rewrite_match_against::*;
pub use rewrite_mode_within_group::*;
pub use rewrite_numeric_special::*;
pub use rewrite_decimal_overflow::*;
pub use rewrite_temporal_special::*;
pub use rewrite_variadic::*;
pub use rewrite_mysql::*;
pub use rewrite_partition::*;
pub use rewrite_pgvector_ops::*;
pub use rewrite_uuid_ops::*;
pub use rewrite_pg_fulltext::*;
pub use rewrite_lateral::*;

use rewrite_files::named_option_pair;

#[cfg(test)]
mod tests {
    /// 第 58 轮：COPY TO 无括号选项形态（ncvoter `TO 'x' DELIMITER 'A' HEADER`）
    /// 须转写为 DF 可解析形态（此前原样透传 → DF ParserError）。
    #[test]
    fn copy_to_no_paren_options() {
        let out = rewrite_copy_to_dialect(
            "COPY ncvoters TO 'target/tmp/ncvoter.csv' DELIMITER 'A' HEADER",
        );
        eprintln!("TO-REWRITE: {out}");
        assert!(
            out != "COPY ncvoters TO 'target/tmp/ncvoter.csv' DELIMITER 'A' HEADER"
                && !out.contains("DELIMITER 'A' HEADER"),
            "must be rewritten to DF dialect: {out}"
        );
        assert!(out.contains("'format.delimiter' 'A'"), "delimiter A preserved: {out}");
    }

        /// 第 58 轮（ncvoter 根因锁）：DELIMITER 引号内真 TAB 字符——trim 链不得
    /// 把纯空白字面量抹空导致选项丢弃（此前 v.trim() 把 '<TAB>' 变 '' →
    /// encodable 拒 → DELIMITER 丢失 → UDTF 按逗号分列错）。
    #[test]
    fn tab_delimiter_literal_preserved() {
        let sql = "COPY ncvoters FROM 'F:/data/ncvoter.csv' DELIMITER '	';";
        let out = rewrite_copy_from_dialect(sql);
        assert!(
            out.contains("delimiter=%09") || out.contains("delimiter=%5Ct") || out.contains("delimiter=	"),
            "TAB delimiter must survive rewrite: {out}"
        );
    }


    use super::*;

    // BATCH-44 解析验证：sqlite mismatch 两大根因的 AST 事实核查
    // ① `NOT NULL IS NOT NULL` 的解析树归属（Not(IsNotNull(NULL)) 还是 IsNotNull(Not(NULL))）
    // ② `+col0` 的 UnaryOp{Plus} 形态确认（改写恒等化的输入事实）
    #[test]
    fn b44_probe_not_is_null_and_unary_plus_ast() {
        use sqlparser::ast::{Expr as SE, Statement, UnaryOperator};
        let parse = |sql: &str| {
            let dialect = sqlparser::dialect::GenericDialect {};
            sqlparser::parser::Parser::parse_sql(&dialect, sql)
                .expect("parse fail")
        };
        // ① NOT/IS 优先级
        let stmts = parse("SELECT a FROM t WHERE NOT NULL IS NOT NULL");
        if let Statement::Query(q) = &stmts[0] {
            if let sqlparser::ast::SetExpr::Select(sel) = q.body.as_ref() {
                let w = sel.selection.as_ref().expect("no where");
                eprintln!("B44-PROBE not-is-null tree: {w:#?}");
                match w {
                    SE::UnaryOp { op, .. } => {
                        assert!(matches!(op, sqlparser::ast::UnaryOperator::Not), "expect NOT at root");
                    }
                    other => panic!("unexpected root: {other:?}"),
                }
            }
        }
        // ② 一元加
        let stmts = parse("SELECT a FROM t WHERE (c3) IN (+c0)");
        if let Statement::Query(q) = &stmts[0] {
            if let sqlparser::ast::SetExpr::Select(sel) = q.body.as_ref() {
                let w = sel.selection.as_ref().unwrap();
                eprintln!("B44-PROBE unary-plus tree: {w:#?}");
                let s = format!("{w:#?}");
                assert!(s.contains("Plus"), "expect UnaryOp Plus in tree: {s}");
            }
        }
    }

    // COPY TO 选项方言转写测试（2026-09-13，DuckDB 语料 COPY ParserError 179 条）
    #[test]
    fn test_rewrite_copy_to_dialect() {
        // 基本形态：FORMAT CSV
        let out = rewrite_copy_to_dialect(
            "COPY (SELECT i FROM ints) TO 'target/x.csv' (FORMAT CSV);",
        );
        assert!(
            out.contains("STORED AS CSV") && !out.contains("(FORMAT"),
            "basic csv: {out}"
        );
        // HEADER 0 → format.has_header false
        let out2 = rewrite_copy_to_dialect(
            "COPY (SELECT * from t) TO 'target/csv_file.csv' (FORMAT CSV, DELIMITER '|', HEADER 0)",
        );
        assert!(
            out2.contains("STORED AS CSV") && out2.contains("'format.has_header' 'false'")
                && out2.contains("'format.delimiter' '|'"),
            "header+delim: {out2}"
        );
        // WITH 形态：无 FORMAT 按扩展名推断（.tsv → CSV）并重写掉 WITH 块
        let out3 = rewrite_copy_to_dialect(
            "COPY t TO 'target/t.tsv' WITH (DELIMITER '\\t')",
        );
        eprintln!("DBG-WITH out3={out3}");
        assert!(
            out3.contains("STORED AS CSV") && out3.contains("'format.delimiter'")
                && !out3.contains("WITH ("),
            "with-form ext-inferred: {out3}"
        );
        // PARQUET 直通（无选项映射也带 STORED AS）
        let out4 =
            rewrite_copy_to_dialect("COPY (SELECT 1) TO 'x.pq' (FORMAT PARQUET);");
        assert!(out4.contains("STORED AS PARQUET"), "parquet: {out4}");
        // 非语句首 COPY（列名含 copy）不动
        let plain = "SELECT copy FROM t WHERE x = ' TO '";
        assert_eq!(rewrite_copy_to_dialect(plain), plain);
        // COPY FROM 方向不重写
        let from_sql = "COPY db1.test FROM 'data/test.csv'";
        assert_eq!(rewrite_copy_to_dialect(from_sql), from_sql);
        // 引号内 TO 不误命中
        let tricky = "COPY (SELECT 'x TO y') TO 'p.csv' (FORMAT csv)";
        let out7 = rewrite_copy_to_dialect(tricky);
        assert!(out7.contains("STORED AS CSV"), "quoted TO: {out7}");
        // FORMAT ARROW → STORED AS ARROW（DF 55 原生 ArrowFormatFactory 执行）
        let out8 =
            rewrite_copy_to_dialect("COPY t TO 'test.arrow' (FORMAT ARROW);");
        assert!(out8.contains("STORED AS ARROW"), "arrow fmt: {out8}");
        // .arrow 扩展名推断（无 FORMAT，WITH 选项块触发重写路径）
        let out9 = rewrite_copy_to_dialect("COPY t TO 'test.arrow' WITH (COMPRESSION zstd)");
        assert!(out9.contains("STORED AS ARROW"), "arrow ext-inferred: {out9}");
        // .feather 扩展名推断
        let out10 = rewrite_copy_to_dialect("COPY t TO 'test.feather' (FORMAT PARQUET)");
        assert!(out10.contains("STORED AS PARQUET"), "feather ext still infer: {out10}");
    }

    // COPY FROM 选项方言转写测试（2026-09-14）
    #[test]
    fn test_rewrite_copy_from_dialect() {
        // COPY FROM Arrow → INSERT + read_arrow
        let out = rewrite_copy_from_dialect(
            "COPY t FROM 'data.arrow' (FORMAT ARROW)",
        );
        assert!(
            out.contains("INSERT INTO t") && out.contains("read_arrow('data.arrow')"),
            "arrow from: {out}"
        );
        // COPY FROM Parquet → INSERT + read_parquet（UDTF 已建，与 COPY TO 对称）
        let out2 = rewrite_copy_from_dialect(
            "COPY my_table FROM 'data.parquet' (FORMAT PARQUET)",
        );
        assert!(
            out2.contains("INSERT INTO my_table") && out2.contains("read_parquet('data.parquet')"),
            "parquet from: {out2}"
        );
        // COPY FROM CSV → INSERT + read_csv（可映射选项编码进 query 串）
        let out3 = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, DELIMITER '|', HEADER true)",
        );
        assert!(
            out3.contains("INSERT INTO t")
                && out3.contains("read_csv('data.csv?delimiter=|&header=true')"),
            "csv from options encoded: {out3}"
        );
        // 选项透传（2026-09-15）：可映射选项编码进路径 query 串（UDTF 契约）
        let out3b = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, DELIMITER '|', HEADER 0)",
        );
        assert!(
            out3b.contains("read_csv('data.csv?delimiter=|&header=false')"),
            "csv from options encoded: {out3b}"
        );
        // 无值布尔形态 HEADER = true
        let out3c = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (FORMAT CSV, HEADER)",
        );
        // SKIP 选项透传（big_header 语料）
        let out3d = rewrite_copy_from_dialect(
            "COPY t FROM 'data.csv' (DELIMITER '	', HEADER false, SKIP 3)",
        );
        assert!(
            out3d.contains("skip=3") && out3d.contains("header=false"),
            "skip passthrough: {out3d}"
        );
        assert!(
            out3c.contains("read_csv('data.csv?header=true')"),
            "bare header: {out3c}"
        );
        // COPY FROM 自动检测格式（.arrow 扩展名）
        let out4 = rewrite_copy_from_dialect("COPY t FROM 'data.arrow'");
        assert!(out4.contains("read_arrow"), "auto detect arrow: {out4}");
        // schema.table 复合表名
        let out5 = rewrite_copy_from_dialect("COPY db1.test FROM 'data.arrow'");
        assert!(
            out5.contains("INSERT INTO db1.test"),
            "qualified table: {out5}"
        );
        // COPY (SELECT .. FROM ..) TO 子查询形态不误匹配（query 内 FROM ≠ 导入方向）
        let to_query = "COPY (SELECT i FROM ints) TO 'x.arrow' (FORMAT ARROW)";
        assert_eq!(rewrite_copy_from_dialect(to_query), to_query);
        // COPY TO 方向不动
        let to_sql = "COPY t TO 'data.arrow'";
        assert_eq!(rewrite_copy_from_dialect(to_sql), to_sql);
        // COPY INTO（Snowflake 形态）不动
        let into_sql = "COPY INTO foo FROM @~/staged";
        assert_eq!(rewrite_copy_from_dialect(into_sql), into_sql);
    }

    // read_csv 命名参数转写测试（2026-09-13 剥离版；2026-09-14 改 query 串编码）
    #[test]
    fn test_rewrite_read_csv_args() {
        // 命名参数编码进 query 串（buffer_size 无结构符风险，可透传）
        let out = rewrite_read_csv_args(
            "SELECT count(*) FROM read_csv('target/x.csv', buffer_size=65536)",
        );
        assert!(
            out.contains("read_csv('target/x.csv?buffer_size=65536')"),
            "named args encoded: {out}"
        );
        // read_csv_auto 同形：header = 0 → ?header=0（UDTF 显式关 header）
        let out2 = rewrite_read_csv_args(
            "select * from read_csv_auto('target/t.tsv', header = 0)",
        );
        assert!(
            out2.contains("read_csv_auto('target/t.tsv?header=0')"),
            "auto named args: {out2}"
        );
        // DuckDB 空格形态 `header 0` 同样编码
        let out2b = rewrite_read_csv_args(
            "select * from read_csv_auto('target/t.tsv', header 0)",
        );
        assert!(
            out2b.contains("read_csv_auto('target/t.tsv?header=0')"),
            "space form: {out2b}"
        );
        // 函数名与括号间空白 + 对象值选项（percent 编码通道——UDTF 侧
        // percent_decode 还原后解析 columns/candidates）
        let out2c = rewrite_read_csv_args(
            "SELECT * FROM read_csv_auto ('target/t.tsv', auto_type_candidates=['MAP'])",
        );
        assert!(
            out2c.contains("read_csv_auto('target/t.tsv?auto_type_candidates=[%27MAP%27]')"),
            "object opt percent-encoded: {out2c}"
        );
        // columns 显式类型（test_decimal 通道实证）
        let out2d = rewrite_read_csv_args(
            "SELECT * FROM read_csv('d.csv', columns={'col_a': 'DECIMAL'})",
        );
        assert!(
            out2d.contains("columns={%27col_a%27:%20%27DECIMAL%27}"),
            "columns encoded: {out2d}"
        );
        // 词尾防误匹配：read_csv_auto2 / read_csvx 不动
        let not_fn = "SELECT * FROM read_csv_auto2('x')";
        assert_eq!(rewrite_read_csv_args(not_fn), not_fn);
        let not_fn2 = "SELECT * FROM read_csvx('x')";
        assert_eq!(rewrite_read_csv_args(not_fn2), not_fn2);
        // 复杂选项对象（columns={...}）：percent 编码通道透传（UDTF 解析）
        let out3 = rewrite_read_csv_args(
            "select * from read_csv('a.csv', auto_detect=false, columns={'i':'varchar'})",
        );
        assert!(
            out3.contains("read_csv('a.csv?auto_detect=false&columns={%27i%27:%27varchar%27}')"),
            "object args encoded: {out3}"
        );
        // 数组路径：全部元素保留为位置参数（多文件读取）+ 命名参数编码进首路径
        let out4 = rewrite_read_csv_args(
            "SELECT * FROM read_csv(['data/a1.csv', 'data/a2.csv'], union_by_name = true)",
        );
        assert!(
            out4.contains("read_csv('data/a1.csv?union_by_name=true','data/a2.csv')"),
            "array path all elems: {out4}"
        );
        // 无命名参数零扰动
        let plain = "SELECT * FROM read_csv('x.csv')";
        assert_eq!(rewrite_read_csv_args(plain), plain);
        // 非 read_csv 函数不动
        let other = "SELECT count(*) FROM generate_series(5)";
        assert_eq!(rewrite_read_csv_args(other), other);
        // 字符串字面量内的 read_csv 文本不动
        let lit = "SELECT 'call read_csv(x,y) today'";
        assert_eq!(rewrite_read_csv_args(lit), lit);
    }

    // sniff_csv 命名参数编码（normalize_names 语料链）
    #[test]
    fn test_rewrite_sniff_csv_args() {
        let out = rewrite_read_csv_args(
            "select columns from sniff_csv('F:/x.csv',  normalize_names = true)",
        );
        assert!(
            out.contains("sniff_csv('F:/x.csv?normalize_names=true')"),
            "sniff args: {out}"
        );
    }

    // 裸 FROM 查询（DuckDB 方言）：FROM t → SELECT * FROM t
    #[test]
    fn test_rewrite_bare_from() {
        assert_eq!(
            rewrite_bare_from("FROM my_varchars;"),
            "SELECT * FROM my_varchars;"
        );
        assert_eq!(
            rewrite_bare_from("from t limit 2"),
            "SELECT * from t limit 2"
        );
        // FROM-SELECT 顺序形态不处理
        assert_eq!(rewrite_bare_from("FROM t SELECT a"), "FROM t SELECT a");
        // 非语句首 FROM 不动
        assert_eq!(rewrite_bare_from("SELECT * FROM t"), "SELECT * FROM t");
        // 词边界：FROMAGE 不动
        assert_eq!(rewrite_bare_from("FROMAGE"), "FROMAGE");
    }

    #[test]
    fn test_named_option_pair() {
        // k=v / k = v / k v 三形态 + 引号剥离
        assert_eq!(
            named_option_pair("header = 0"),
            Some(("header".into(), "0".into()))
        );
        assert_eq!(
            named_option_pair("delim '|'"),
            Some(("delim".into(), "|".into()))
        );
        assert_eq!(
            named_option_pair("header=true"),
            Some(("header".into(), "true".into()))
        );
        // 值含结构符 → 拒绝编码
        assert_eq!(named_option_pair("columns = {'a':'INT'}"), None);
        // 键非标识符 → 拒绝
        assert_eq!(named_option_pair("'weird key'=1"), None);
        assert_eq!(named_option_pair(""), None);
    }

    // ORDER BY ALL 改写测试（2026-09-13，全库 sweep `No field named all` 185 条）
    #[test]
    fn test_rewrite_order_by_all() {
        // 基本形态：3 列投影 → ORDER BY 1, 2, 3
        let out = rewrite_order_by_all("SELECT a, b, c FROM t ORDER BY ALL");
        assert!(
            out.to_ascii_uppercase().contains("ORDER BY 1, 2, 3"),
            "basic rewrite: {out}"
        );
        // 方向修饰继承：ALL DESC → 每列 DESC
        let out2 = rewrite_order_by_all("SELECT i, j FROM tbl ORDER BY ALL DESC");
        assert!(
            out2.to_ascii_uppercase().contains("ORDER BY 1 DESC, 2 DESC"),
            "desc inherited per column: {out2}"
        );
        // ASC + NULLS 修饰
        let out3 = rewrite_order_by_all(
            "SELECT f FROM floats WHERE f >= 1 ORDER BY ALL ASC NULLS LAST",
        );
        assert!(
            out3.to_ascii_uppercase().contains("1 ASC NULLS LAST"),
            "asc nulls inherited: {out3}"
        );
        // 表达式投影（非裸列）计列数：date_part 两列
        let out4 = rewrite_order_by_all(
            "select extract(year from d), extract(month from d) from dates group by 1, 2 ORDER BY ALL",
        );
        assert!(
            out4.to_ascii_uppercase().contains("ORDER BY 1, 2"),
            "expression projection counts: {out4}"
        );
        // Wildcard 投影列数未知 → 保守不改写（原样返回）
        let out5 = rewrite_order_by_all("SELECT * FROM employee ORDER BY ALL");
        assert_eq!(out5, "SELECT * FROM employee ORDER BY ALL");
        // 不含 ALL 的普通 ORDER BY 零扰动
        let plain = "SELECT a FROM t ORDER BY a DESC";
        assert_eq!(rewrite_order_by_all(plain), plain);
        // 列名恰好叫 all 的引用形态：`ORDER BY all`（无修饰、大小写敏感的
        // keyword 匹配不命中 All 分支）→ AST 是列引用，改写不发生 → 原样
        // 返回（防扰动分支）。DF 按 No field named all 报错（保持原行为）。
        let out7 = rewrite_order_by_all("SELECT all FROM t ORDER BY all");
        assert_eq!(out7, "SELECT all FROM t ORDER BY all");
    }

    // FROM 文件路径字面量改写测试（2026-09-16，test_decimal 语料实锤）
    #[test]
    fn test_rewrite_from_file_literal() {
        // 语句中部 FROM 'csv' → read_csv
        let out = rewrite_from_file_literal(
            "select typeof (col_a) FROM 'F:/data/x/decimal.csv'",
        );
        assert_eq!(
            out,
            "select typeof (col_a) FROM read_csv('F:/data/x/decimal.csv')"
        );
        // 大小写不敏感的 from
        let out2 = rewrite_from_file_literal("SELECT * from 'a/b.PARQUET'");
        assert_eq!(out2, "SELECT * from read_parquet('a/b.PARQUET')");
        // json 后缀
        let out3 = rewrite_from_file_literal("SELECT a FROM 'x/y.json'");
        assert_eq!(out3, "SELECT a FROM read_json('x/y.json')");
        // 非文件后缀不改写（普通字符串字面量不是 FROM 目标形态）
        let keep = "SELECT c FROM t WHERE s = 'x.csv'";
        assert_eq!(rewrite_from_file_literal(keep), keep);
        // 字面量内的 FROM 'path' 不改写
        let quoted = "SELECT * FROM t WHERE note = 'see FROM ''a.csv'' below'";
        assert_eq!(rewrite_from_file_literal(quoted), quoted);
        // 多行/空白容忍
        let out4 = rewrite_from_file_literal("SELECT *\nFROM\n  'd/f.csv'\nWHERE a=1");
        assert_eq!(out4, "SELECT *\nFROM read_csv('d/f.csv')\nWHERE a=1");
    }

    #[test]
    fn test_rewrite_empty_in_list() {
        // WHERE 位空列表 → 0 行子查询（空集 IN 恒 false 语义保留）
        let out = rewrite_empty_in_list("SELECT 1 FROM t1 WHERE 1 IN ()");
        assert_eq!(out, "SELECT 1 FROM t1 WHERE 1 IN (SELECT NULL WHERE 1=0)");
        // NOT IN 空列表：NOT 部分原样保留
        let out2 = rewrite_empty_in_list("SELECT 1 FROM t1 WHERE 1 NOT IN ()");
        assert_eq!(
            out2,
            "SELECT 1 FROM t1 WHERE 1 NOT IN (SELECT NULL WHERE 1=0)"
        );
        // 多余空白形态
        let out3 = rewrite_empty_in_list("select 1 where 1.0 IN  (  )");
        assert_eq!(out3, "select 1 where 1.0 IN (SELECT NULL WHERE 1=0)");
        // 非空列表零扰动
        let keep = "SELECT 1 FROM t1 WHERE 1 IN (2, 3)";
        assert_eq!(rewrite_empty_in_list(keep), keep);
        // 非空子查询列表零扰动
        let keep2 = "SELECT 1 WHERE 1 IN (SELECT * FROM t1)";
        assert_eq!(rewrite_empty_in_list(keep2), keep2);
        // 字符串字面量内的 IN () 不改写
        let quoted = "SELECT 'IN ()' FROM t WHERE s = 'not in ()'";
        assert_eq!(rewrite_empty_in_list(quoted), quoted);
        // 词边界：标识符内 in 不命中（如 Lin、_in）
        let ident = "SELECT lin() FROM t WHERE _in = 1";
        assert_eq!(rewrite_empty_in_list(ident), ident);
        // 函数名 IN 后无 ( 紧跟的列表形态不受影响：IN(非空)
        let nonempty = "SELECT 1 WHERE 1 IN(2)";
        assert_eq!(rewrite_empty_in_list(nonempty), nonempty);
    }

    #[test]
    fn test_parse_simple_select() {
        let sql = "SELECT * FROM users WHERE age > 18";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }

    #[test]
    fn test_parse_insert() {
        let sql = "INSERT INTO users (name, age) VALUES ('Alice', 25)";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }

    #[test]
    fn test_parse_mysql() {
        let sql = "SELECT * FROM users LIMIT 10";
        let statements = parse_sql(sql).unwrap();
        let table = extract_table_name(&statements[0]).unwrap();
        assert_eq!(table, "users");
    }

    // 表函数列别名转写测试（2026-09-09，topn 82 条连坐根因修复）
    #[test]
    fn test_rewrite_table_function_column_aliases() {
        // 无别名 range() → 插入列别名
        let sql = "SELECT i FROM range(1000)";
        let out = rewrite_table_function_column_aliases(sql);
        assert!(
            out.contains("__pks_tfn(range)"),
            "Expected __pks_tfn alias, got: {}",
            out
        );
        // 有别名 range() → 不转写
        let sql2 = "SELECT i FROM range(1000) AS t";
        let out2 = rewrite_table_function_column_aliases(sql2);
        assert_eq!(sql2, out2, "Should not rewrite when alias exists");
        // 有列别名 range() → 不转写
        let sql3 = "SELECT i FROM range(1000) tbl(i)";
        let out3 = rewrite_table_function_column_aliases(sql3);
        assert_eq!(sql3, out3, "Should not rewrite when column alias exists");
        // generate_series 无别名 → 插入列别名
        let sql4 = "SELECT * FROM generate_series(1, 10)";
        let out4 = rewrite_table_function_column_aliases(sql4);
        assert!(
            out4.contains("__pks_tfn(generate_series)"),
            "Expected __pks_tfn alias for generate_series, got: {}",
            out4
        );
        // 复杂 CTAS 形态
        let sql5 = "CREATE TABLE integers AS SELECT i, i j FROM range(1000) tbl(i) UNION ALL SELECT NULL i, range j FROM range(1000)";
        let out5 = rewrite_table_function_column_aliases(sql5);
        assert!(
            out5.contains("__pks_tfn(range)"),
            "Expected __pks_tfn alias in CTAS, got: {}",
            out5
        );
        // 词边界：`xfrom range` 不转写（from 是列名前缀的一部分）
        let sql6 = "SELECT xfrom FROM t WHERE xfrom > 1 AND other FROM range(5)";
        let out6 = rewrite_table_function_column_aliases(sql6);
        assert!(
            !out6[..out6.find("FROM range").unwrap()].contains("__pks_tfn"),
            "First FROM t should not be rewritten: {}",
            out6
        );
        // 换行分隔的 FROM（快路径曾漏掉的形态）
        let sql7 = "SELECT range\nFROM range(5)";
        let out7 = rewrite_table_function_column_aliases(sql7);
        assert!(
            out7.contains("__pks_tfn(range)"),
            "Newline-separated FROM should be rewritten: {}",
            out7
        );
        // 多参数 range
        let sql8 = "SELECT generate_series FROM generate_series(1, 10, 2)";
        let out8 = rewrite_table_function_column_aliases(sql8);
        assert!(
            out8.contains("__pks_tfn(generate_series)"),
            "Multi-arg generate_series: {}",
            out8
        );
        // JOIN 后的 range(5) 无别名同样转写（2026-09-13 扩展：与 FROM 同形）
        let sql9 = "SELECT * FROM t1 JOIN range(5) ON true";
        let out9 = rewrite_table_function_column_aliases(sql9);
        assert!(
            out9.contains("__pks_tfn(range)"),
            "JOIN-range no-alias should now be rewritten: {}",
            out9
        );
        // WHERE/UNION/LIMIT 等子句关键字跟随 = 无别名（原误判为别名漏转写）
        let sql11 = "SELECT range FROM range(1000) WHERE range > 5";
        let out11 = rewrite_table_function_column_aliases(sql11);
        assert!(
            out11.contains("__pks_tfn(range)"),
            "WHERE-following no-alias should be rewritten: {}",
            out11
        );
        let sql12 = "SELECT i FROM range(1000) UNION ALL SELECT NULL FROM range(3)";
        let out12 = rewrite_table_function_column_aliases(sql12);
        assert_eq!(
            out12.matches("__pks_tfn(range)").count(),
            2,
            "UNION-following both arms rewritten: {}",
            out12
        );
        let sql13 = "SELECT i FROM range(1000) LIMIT 5";
        let out13 = rewrite_table_function_column_aliases(sql13);
        assert!(
            out13.contains("__pks_tfn(range)"),
            "LIMIT-following no-alias should be rewritten: {}",
            out13
        );
        // 字符串字面量内的 FROM range 不转写（in_quote 跳过括号配对，
        // 但字面量里的 FROM 关键字本身……本实现会匹配——记录当前行为边界）
        let sql10 = "SELECT 'literal with FROM range(5)' AS s FROM t";
        let out10 = rewrite_table_function_column_aliases(sql10);
        // 字面量里的 range( 在快路径 has_range 命中，但主循环只转写 FROM 后的
        // 表函数——字面量内 FROM 前是 'with '，后面跟的是 range(5)' 不是 FROM 后
        // 直接跟 range(——不会转写。验证输出不变。
        assert_eq!(out10, sql10, "Literal FROM range(5) stays untouched");
    }
}


#[cfg(test)]
mod mysql_dialect_rewrite_tests {
    use super::rewrite_mysql_dialect_expressions as rw;

    #[test]
    fn double_quoted_datetime_literal_becomes_single() {
        // MySQL 双引号字符串（含空格/冒号）→ 单引号（BATCH-13 第四批）
        assert_eq!(
            rw("select timediff(\"1997-01-01 23:59:59\",\"1995-12-31 23:59:59\")"),
            "select timediff('1997-01-01 23:59:59','1995-12-31 23:59:59')"
        );
        assert_eq!(
            rw("select addtime(\"-01:01:01.01\",\"1 1:1:1\")"),
            "select addtime('-01:01:01.01','1 1:1:1')"
        );
    }

    #[test]
    fn double_quoted_date_only_literal_becomes_single() {
        // 纯日期体（无空格无冒号，YYYY- 前缀）也转
        assert_eq!(
            rw("select datediff(\"1997-12-31\",\"1997-12-30\")"),
            "select datediff('1997-12-31','1997-12-30')"
        );
    }

    #[test]
    fn double_quoted_identifier_untouched() {
        // 标准标识符（无空格无冒号）不动
        assert_eq!(rw("select \"col_a\" from t"), "select \"col_a\" from t");
        assert_eq!(rw("select \"col-a\" from t"), "select \"col-a\" from t");
    }

    #[test]
    fn double_quoted_comparison_context_becomes_single() {
        // BATCH-17：比较上下文单词体——`="Colombo"` / `LIKE "%cultivation"`
        // 双引号必是字符串（标准标识符不出现在比较运算符右侧）
        assert_eq!(
            rw("select fld3 from t2 where fld3=\"Colombo\""),
            "select fld3 from t2 where fld3='Colombo'"
        );
        assert_eq!(
            rw("select fld3 from t2 where fld3 like \"%cultivation\""),
            "select fld3 from t2 where fld3 like '%cultivation'"
        );
        // IN 列表内、<> / != 形态
        assert_eq!(
            rw("select a from t where a in(\"x\",\"y\")"),
            "select a from t where a in('x','y')"
        );
        assert_eq!(
            rw("select a from t where a != \"zz\""),
            "select a from t where a != 'zz'"
        );
    }

    #[test]
    fn double_quoted_select_position_untouched() {
        // SELECT 投影位/表名位仍是标识符语义，不误转（BATCH-17 回归保护）
        assert_eq!(
            rw("select \"col_a\" from t where b=1"),
            "select \"col_a\" from t where b=1"
        );
    }

    #[test]
    fn double_quoted_single_quote_escaped_by_doubling() {
        // 体内单引号翻倍转义（SQL 标准）
        assert_eq!(
            rw("select \"it's a test string\""),
            "select 'it''s a test string'"
        );
    }

    #[test]
    fn bit_literal_becomes_string() {
        // BIT→Bytes 语义下：b'xxx' 改写为字符串形态（与 BIT 字节存储对齐）
        assert_eq!(rw("insert into t1 values (b'1')"), "insert into t1 values ('1')");
        assert_eq!(rw("WHERE a = B'101'"), "WHERE a = '101'");
        // 含其他字符 → 保留字符串形态
        assert_eq!(rw("select b'x1'"), "select 'x1'");
        assert_eq!(rw("select b''"), "select ''");
    }

    #[test]
    fn bit_literal_inside_string_not_touched() {
        // 字符串内部的 b'1' 不改写
        assert_eq!(rw("select 'xb''1'''"), "select 'xb''1'''");
        assert_eq!(rw("select 'b'1''"), "select 'b'1''");
    }

    #[test]
    fn explain_format_stripped() {
        assert_eq!(
            rw("EXPLAIN FORMAT=TREE select 1"),
            "EXPLAIN select 1"
        );
        assert_eq!(
            rw("explain format=json select * from t"),
            "explain select * from t"
        );
        assert_eq!(
            rw("EXPLAIN ANALYZE FORMAT=TREE select 1"),
            "EXPLAIN ANALYZE select 1"
        );
        // 无 FORMAT 的 EXPLAIN 不动
        assert_eq!(rw("EXPLAIN select 1"), "EXPLAIN select 1");
    }

    #[test]
    fn cast_as_datetime_becomes_timestamp() {
        assert_eq!(
            rw("CAST('2009-04-03' AS DATETIME)"),
            "CAST('2009-04-03' AS TIMESTAMP)"
        );
        // 关键字统一大写输出（SQL 大小写不敏感）
        assert_eq!(rw("cast(a as datetime)"), "cast(a AS TIMESTAMP)");
        // 非 CAST 上下文的 DATETIME（列名）不动——AS 后必须紧跟 DATETIME
        assert_eq!(rw("select datetime from t"), "select datetime from t");
    }

    #[test]
    fn ucase_lcase_become_upper_lower() {
        assert_eq!(rw("UCASE('ab')"), "UPPER('ab')");
        assert_eq!(rw("lcase(x)"), "LOWER(x)");
        assert_eq!(rw("select myucase(x)"), "select myucase(x)", "词边界保护");
    }

    #[test]
    fn fast_path_noop() {
        assert_eq!(rw("select 1"), "select 1");
        assert_eq!(rw("select a from t where b = 2"), "select a from t where b = 2");
    }

    #[test]
    fn time_literal_read_path_uses_microsecond_arrow_cast() {
        // BATCH-28：DF sqltorel 把 TIME'..' 硬编码 Time64(ns)，PKS 列侧 µs
        // ——读路径改写 arrow_cast 显式 µs 对齐（range_types.slt 11 条）
        let out = rw("SELECT COUNT(*) FROM t1 WHERE pk > TIME'02:00:00'");
        assert!(
            out.contains("arrow_cast('02:00:00', 'Time64(Microsecond)')"),
            "实际: {out}"
        );
        // 写路径不改写（DSQP TypedString 按列 FieldType 转换已对齐）
        let ins = rw("INSERT INTO t1 VALUES (TIME'01:00:00')");
        assert!(!ins.contains("arrow_cast"), "写路径不应改写，实际: {ins}");
        // 字符串体内 TIME' 字样不误伤
        let lit = rw("SELECT 'it is TIME''12'");
        assert!(!lit.contains("arrow_cast"), "字符串体内不应改写，实际: {lit}");
    }

    #[test]
    fn time_literal_full_timestamp_extracts_time_part() {
        // plan64 时钟三刀：PG 语义 TIME '完整时间戳' = 取时间部分
        // （time.slt:128-136 实锚，EXTRACT 族 8 条）
        let out = rw(
            "SELECT EXTRACT(MICROSECOND FROM TIME '2020-05-26 13:30:25.575401')",
        );
        assert!(
            out.contains("arrow_cast('13:30:25.575401', 'Time64(Microsecond)')"),
            "完整时间戳须截取时间部分: {out}"
        );
        // 纯时间段零扰动
        let plain = rw("SELECT TIME '13:30:25'");
        assert!(
            plain.contains("arrow_cast('13:30:25', 'Time64(Microsecond)')"),
            "纯时间段原样: {plain}"
        );
        // T 分隔形态
        let iso = rw("SELECT TIME '2020-05-26T08:05:00'");
        assert!(
            iso.contains("arrow_cast('08:05:00', 'Time64(Microsecond)')"),
            "T 分隔同样截取: {iso}"
        );
        // 非 HH:MM 形态（垃圾文本）原样交下游报错
        let junk = rw("SELECT TIME 'not-a-time'");
        assert!(
            junk.contains("arrow_cast('not-a-time', 'Time64(Microsecond)')"),
            "垃圾文本不截取: {junk}"
        );
    }

    #[test]
    fn time_literal_horology_compact_forms_normalized() {
        // plan64 horology 批：紧凑 HHMMSS[.f] / T 前缀 / 尾部偏移
        // （horology.slt `time without time zone '040506.789+08'` 族实锚）
        for (src, expect) in [
            ("040506.789", "04:05:06.789"),
            ("T040506.07", "04:05:06.07"),
            ("040506.789+08", "04:05:06.789"),
            ("T04:05:06-08", "04:05:06"),
            ("T0405", "04:05"),
        ] {
            let out = rw(&format!("SELECT time without time zone '{src}'"));
            assert!(
                out.contains(&format!(
                    "arrow_cast('{expect}', 'Time64(Microsecond)')"
                )),
                "src={src} expect={expect} got={out}"
            );
        }
    }

    #[test]
    fn match_against_rewrite_covers_corpus_forms() {
        use super::rewrite_match_against as ma;
        // 自然语言模式（WHERE 面补 > 0——DF 拒绝非布尔 filter 谓词）
        assert_eq!(
            ma("SELECT a FROM t1 WHERE MATCH (message) AGAINST ('steve')"),
            "SELECT a FROM t1 WHERE match_against(message, 'steve', false) > 0"
        );
        // 布尔模式 + 紧凑形态
        assert_eq!(
            ma("SELECT a FROM t1 WHERE MATCH(message) AGAINST('+abc' IN BOOLEAN MODE)"),
            "SELECT a FROM t1 WHERE match_against(message, '+abc', true) > 0"
        );
        // 多列 + ORDER BY 位置（分数表达式，不补 > 0）
        assert_eq!(
            ma("SELECT a FROM t1 ORDER BY MATCH(t1.name, t2.name) AGAINST ('string' IN BOOLEAN MODE) DESC"),
            "SELECT a FROM t1 ORDER BY match_against(t1.name, t2.name, 'string', true) DESC"
        );
        // 投影位置（分数表达式）
        assert_eq!(
            ma("SELECT a, MATCH (message) AGAINST ('steve') FROM t1"),
            "SELECT a, match_against(message, 'steve', false) FROM t1"
        );
        // AND/OR 谓词上下文同样补 > 0
        assert_eq!(
            ma("SELECT a FROM t1 WHERE a in (2,7) and MATCH (message) AGAINST ('steve')"),
            "SELECT a FROM t1 WHERE a in (2,7) and match_against(message, 'steve', false) > 0"
        );
        // 字符串体内的 MATCH 字样不改写
        assert_eq!(
            ma("SELECT 'MATCH (x) AGAINST (y)'"),
            "SELECT 'MATCH (x) AGAINST (y)'"
        );
        // 缺 AGAINST 的裸 MATCH 原样返回
        assert_eq!(ma("SELECT MATCH(a) FROM t"), "SELECT MATCH(a) FROM t");
    }
}

#[cfg(test)]
mod partition_violation_tests {
    use super::{mysql_partition_violation, parse_sql};

    #[test]
    fn forbidden_partition_key_types_rejected() {
        // MySQL pinned：RANGE/LIST COLUMNS 键为禁型 → 建表失败（语料 9 例）
        for ty in ["FLOAT", "DOUBLE", "DECIMAL", "TEXT", "BLOB", "BIT(1)", "ENUM('a','b')", "SET('a')", "TIME"] {
            let sql = format!("CREATE TABLE t1 (a {ty}) PARTITION BY RANGE COLUMNS (a) (PARTITION p0 VALUES LESS THAN (1))");
            let v = mysql_partition_violation(&sql);
            assert!(v.is_some(), "{ty} 应判违规, got None");
            assert!(v.unwrap().contains("not allowed as partition field"));
        }
    }

    #[test]
    fn duplicate_partition_key_rejected() {
        // COLUMNS(a,a) → 重复键（语料 4 例）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY LIST COLUMNS(a,a) (PARTITION p VALUES IN ((1,1)))";
        let v = mysql_partition_violation(sql);
        assert!(v.is_some());
        assert!(v.unwrap().contains("duplicate partition key"));
    }

    #[test]
    fn maxvalue_non_last_position_rejected() {
        // VALUES LESS THAN (maxvalue, 10) → MAXVALUE 非末位（语料 8 例）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY RANGE COLUMNS (a,b) (PARTITION p0 VALUES LESS THAN (maxvalue, 10), PARTITION p1 VALUES LESS THAN (maxvalue, maxvalue))";
        let v = mysql_partition_violation(sql);
        assert!(v.is_some());
        assert!(v.unwrap().contains("MAXVALUE must be the last"));
    }

    #[test]
    fn maxvalue_last_position_allowed() {
        // MAXVALUE 末位 = 合法（不能误伤）
        let sql = "CREATE TABLE t1 (a int, b int) PARTITION BY RANGE COLUMNS (a,b) (PARTITION p0 VALUES LESS THAN (maxvalue, maxvalue))";
        assert!(mysql_partition_violation(sql).is_none());
    }

    #[test]
    fn legal_partition_ddl_untouched() {
        // 合法分区 DDL 零误伤。注意：TIMESTAMP/DATETIME 作 RANGE/LIST COLUMNS
        // 键在 MySQL 5.x（语料 pinned）是禁的——合法案例只取语料实证形态
        // （int/varchar/date/char 键；DATETIME 键改用 DATE 验证合法面）。
        for sql in [
            "CREATE TABLE t1 (a int, b varchar(10), primary key(a)) partition by range (a) partitions 2 (partition x1 values less than (25))",
            "CREATE TABLE t1 (a varchar(5)) partition by range columns (a) (partition p0 values less than (0x0041))",
            "CREATE TABLE t1 (a int, b date) partition by range columns (a,b) (partition p0 values less than (1,'2020-01-01'))",
            "CREATE TABLE t1 (a int, b int) partition by range columns (a,b) (partition p0 values less than (maxvalue, maxvalue))",
            "CREATE TABLE t1 (a int, b int) partition by list columns (a,b) (partition p0 values in ((1,2)))",
            "CREATE TABLE t1 (a int) partition by key (a)",
            "CREATE TABLE t1 (a int)",
        ] {
            assert!(
                mysql_partition_violation(sql).is_none(),
                "合法 DDL 误判: {sql}"
            );
        }
    }

    #[test]
    fn parse_sql_rejects_forbidden_partition_create() {
        // 分层契约（BATCH-20 修正）：parse_sql 层**放行**（分区子句剥掉后是合法
        // DDL），违规判定由建表执行点（router CreateTable 分支）调用
        // mysql_partition_violation 完成——parse_sql 层拒绝会落 DF 兜底照样
        // 建表（首轮实证 ok -7 假阴性）。
        let sql = "CREATE TABLE t1 (a FLOAT) PARTITION BY RANGE COLUMNS (a) (PARTITION p0 VALUES LESS THAN (0.0))";
        assert!(parse_sql(sql).is_ok(), "parse_sql 应放行（剥分区子句）");
        let v = mysql_partition_violation(sql);
        assert!(v.is_some(), "建表点校验必须判违规");
        assert!(v.unwrap().contains("not allowed as partition field"));
    }

    #[test]
    fn parse_sql_accepts_legal_partition_create() {
        // 合法分区 CREATE 仍可解析（Generic 降级单表）
        let sql = "CREATE TABLE t1 (a int, b int) partition by range (a) partitions 2 (partition x1 values less than (25))";
        assert!(parse_sql(sql).is_ok());
    }
}

#[cfg(test)]
mod partition_violation_extended_tests {
    use super::mysql_partition_violation;

    #[test]
    fn timestamp_datetime_keys_allowed() {
        // BATCH-20 修正：TIMESTAMP/DATETIME/DATE 全部合法（MySQL 8.0 允许
        // 日期时间族作 COLUMNS 键；partition_pruning.slt:2356 DATETIME 键
        // ok 块实证）。首版曾禁 TIMESTAMP/DATETIME（5.x pinned 行为），
        // 误伤合法面已撤。
        for ty in ["TIMESTAMP", "DATETIME", "DATE"] {
            let sql = format!(
                "CREATE TABLE t1 (d {ty}) PARTITION BY RANGE COLUMNS(d) (PARTITION p0 VALUES LESS THAN ('2000-01-01'))"
            );
            assert!(
                mysql_partition_violation(&sql).is_none(),
                "{ty} 键不应判违规"
            );
        }
    }

    #[test]
    fn null_value_in_partition_def_rejected() {
        // VALUES LESS THAN 含 NULL → 禁（语料 175 行 error 块）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by range columns (a,b) (partition p0 values less than (NULL, maxvalue))"
        )
        .is_some());
        // VALUES IN 含 NULL → **合法**（MySQL LIST 语义；语料 217/238/313 行
        // ok 块实证——BATCH-20 首版误拒导致 3 文件级联，纪律锚定）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int signed) partition by list columns(a) ( partition p0 values in (1, 3, 5, 7, 9, NULL), partition p1 values in (0, 2, 4, 6, 8))"
        )
        .is_none());
    }

    #[test]
    fn maxvalue_in_values_in_rejected() {
        // MAXVALUE 不得出现在 VALUES IN（语料 442/445 行）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in ((maxvalue,maxvalue)))"
        )
        .is_some());
    }

    #[test]
    fn value_count_mismatch_rejected() {
        // LESS THAN 元组值数与键数不一致（语料 484 `(10)` vs 2 键）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by range columns(a,b) (partition p0 values less than (10))"
        )
        .is_some());
        // 多键 VALUES IN 元素非元组（语料 280 `values in (2, 1)` vs 键 (a) 单键合法、
        // 但 310 的 `values in ((4),(NULL),(3))` 元素是括号但值数 1≠1? 键 (a) 单键合法——
        // 此处验多键形态）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in (1, 2))"
        )
        .is_some(), "多键 VALUES IN 裸标量应拒");
    }

    #[test]
    fn empty_partition_by_rejected() {
        // 空 PARTITION BY（语料 190 行）
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by;"
        )
        .is_some());
    }

    #[test]
    fn legal_values_in_forms_untouched() {
        // 合法 VALUES IN 不误伤：单键多标量 / 多键元组
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int) partition by list columns(a) (partition p0 values in (2, 1))"
        )
        .is_none());
        assert!(mysql_partition_violation(
            "CREATE TABLE t1 (a int, b int) partition by list columns(a,b) (partition p0 values in ((1,2),(3,4)))"
        )
        .is_none());
    }
}

#[cfg(test)]
mod b49r_xor_tests {
    use super::rewrite_mysql::rewrite_boolean_xor;

    /// BATCH-49R：布尔 XOR 恒等式改写（parser_precedence 39 条实锤的
    /// DF BitXor 不认布尔操作数面）。
    #[test]
    fn xor_simple_operands() {
        assert_eq!(
            rewrite_boolean_xor("A XOR B"),
            "((A) AND (NOT (B))) OR ((NOT (A)) AND (B))"
        );
    }

    #[test]
    fn xor_parenthesized_operands() {
        // 括号配对单元整体作操作数
        assert_eq!(
            rewrite_boolean_xor("(A OR B) XOR C"),
            "(((A OR B)) AND (NOT (C))) OR ((NOT ((A OR B))) AND (C))"
        );
        // 嵌套：内层先消（实现按操作数原文包裹，左操作数整段括号再包一层）
        assert_eq!(
            rewrite_boolean_xor("(A XOR B) XOR C"),
            "(((((A) AND (NOT (B))) OR ((NOT (A)) AND (B)))) AND (NOT (C))) OR ((NOT ((((A) AND (NOT (B))) OR ((NOT (A)) AND (B))))) AND (C))"
        );
    }

    #[test]
    fn xor_chain_and_boundaries() {
        // 链式（左结合逐个消解，结果递归收敛）
        let out = rewrite_boolean_xor("A XOR B XOR C");
        assert!(!out.contains(" XOR "), "链式必须全消: {out}");
        // 词边界：XORS 列名不误伤
        assert_eq!(rewrite_boolean_xor("select XORS from t"), "select XORS from t");
        // 无 XOR 零动作
        assert_eq!(
            rewrite_boolean_xor("select a + b from t"),
            "select a + b from t"
        );
    }

    /// 三值逻辑等价抽查：NULL 传播与 XOR 一致（TRUE XOR NULL = NULL——
    /// 改写后 (T AND NOT NULL) OR (NOT T AND NULL) = NULL OR NULL = NULL）。
    #[test]
    fn xor_null_semantics_reasoning() {
        // 结构断言（值语义由语料对拍覆盖）：恒等式骨架正确
        let out = rewrite_boolean_xor("A XOR B");
        assert!(out.contains("AND (NOT (B))") && out.contains("AND (B))"), "{out}");
    }
}





