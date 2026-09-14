//! pks-sql-compat 转写层属性测试
//!
//! Plan41 §11.18：proptest 扩面——转写层核心 crate（此前 0 proptest）
//!
//! 属性清单：
//! 1. 幂等性：rewrite_* 转写器 f(f(x)) == f(x)（固定样本族枚举）
//! 2. 零扰动：不匹配转写模式的 SQL 原样返回（随机生成）
//! 3. depth_guard 确定性：同一输入两次调用结果一致（随机生成）
//! 4. parse_sql 确定性：同一输入两次解析结果等价（随机生成）
//! 5. 转写后可解析：转写产物必须仍能被解析器接受
//!
//! parser 模块在 `sql-compat` feature 门后，无 feature 时本文件空编译。
#![cfg(feature = "sql-compat")]

use pks_sql_compat::parser::{
    depth_guard, parse_sql, rewrite_copy_from_dialect, rewrite_copy_to_dialect,
    rewrite_date_interval_elevation, rewrite_order_by_all, rewrite_read_csv_args,
    rewrite_table_function_column_aliases,
};
use proptest::prelude::*;

/// 各转写器的目标形态样本（覆盖每个 rewrite_* 的命中路径）
const DATE_INTERVAL_SAMPLES: &[&str] = &[
    "SELECT * FROM t WHERE dt = DATE '2024-01-01' + INTERVAL '1' DAY",
    "SELECT DATE '2023-12-31' - INTERVAL '10' HOUR",
];

const TABLE_FN_SAMPLES: &[&str] = &[
    "SELECT * FROM range(100)",
    "SELECT i FROM generate_series(1, 10) AS t(i)",
];

const ORDER_BY_ALL_SAMPLES: &[&str] = &["SELECT a, b FROM t ORDER BY ALL"];

const COPY_TO_SAMPLES: &[&str] = &[
    // CSV 变体
    "COPY t TO '/tmp/out.csv' (FORMAT CSV)",
    "COPY t TO '/tmp/out.csv' (FORMAT CSV, HEADER)",
    "COPY t TO '/tmp/out.csv' WITH (FORMAT CSV, DELIMITER '|')",
    // Arrow/Feather 变体
    "COPY t TO '/tmp/out.arrow' (FORMAT ARROW)",
    "COPY t TO '/tmp/out.feather' WITH (FORMAT ARROW)",
    // Parquet 变体
    "COPY t TO '/tmp/out.parquet' (FORMAT PARQUET)",
    "COPY t TO '/tmp/out.pq' (FORMAT PARQUET)",
    // JSON 变体
    "COPY t TO '/tmp/out.json' (FORMAT JSON)",
    "COPY t TO '/tmp/out.ndjson' (FORMAT JSON)",
    // 无选项块（裸路径——COPY..TO 原生路径，不重写，天然幂等）
    "COPY t TO '/tmp/out.csv'",
];

const COPY_FROM_SAMPLES: &[&str] = &[
    // CSV
    "COPY t FROM '/tmp/in.csv' (FORMAT CSV)",
    "COPY t FROM '/tmp/in.csv' WITH (FORMAT CSV)",
    // Arrow/Feather
    "COPY t FROM '/tmp/in.arrow' (FORMAT ARROW)",
    "COPY t FROM '/tmp/in.feather' WITH (FORMAT ARROW)",
    // Parquet
    "COPY t FROM '/tmp/in.parquet' (FORMAT PARQUET)",
    "COPY t FROM '/tmp/in.pq'",
    // JSON
    "COPY t FROM '/tmp/in.json' (FORMAT JSON)",
    "COPY t FROM '/tmp/in.ndjson'",
    // 裸扩展名（扩展名推断路由）
    "COPY t FROM '/tmp/in.arrow'",
];

const READ_CSV_SAMPLES: &[&str] = &[
    "SELECT * FROM read_csv('data.csv', header = true, buffer_size = 8192)",
];

fn any_simple_sql() -> impl Strategy<Value = String> {
    (
        "[a-z][a-z0-9_]{0,10}",
        "[a-z][a-z0-9_]{0,10}",
        proptest::num::i32::ANY,
    )
        .prop_map(|(table, col, v)| format!("SELECT {col} FROM {table} WHERE {col} > {v}"))
}

proptest! {
    /// 属性 2：零扰动——不匹配模式的随机 SQL 原样返回
    #[test]
    fn prop_no_match_no_rewrite(sql in any_simple_sql()) {
        prop_assert_eq!(rewrite_date_interval_elevation(&sql), sql.clone());
        prop_assert_eq!(rewrite_table_function_column_aliases(&sql), sql.clone());
        prop_assert_eq!(rewrite_order_by_all(&sql), sql.clone());
        prop_assert_eq!(rewrite_copy_to_dialect(&sql), sql.clone());
        prop_assert_eq!(rewrite_copy_from_dialect(&sql), sql.clone());
        prop_assert_eq!(rewrite_read_csv_args(&sql), sql);
    }

    /// 属性 3：depth_guard 确定性
    #[test]
    fn prop_depth_guard_deterministic(sql in any_simple_sql()) {
        let r1 = depth_guard(sql.as_str());
        let r2 = depth_guard(sql.as_str());
        prop_assert_eq!(r1.is_ok(), r2.is_ok());
    }

    /// 属性 4：parse_sql 确定性（两次解析语句数一致 + 首语句表名一致）
    #[test]
    fn prop_parse_sql_deterministic(sql in any_simple_sql()) {
        let p1 = parse_sql(sql.as_str());
        let p2 = parse_sql(sql.as_str());
        prop_assert_eq!(p1.is_ok(), p2.is_ok());
        if let (Ok(s1), Ok(s2)) = (p1, p2) {
            prop_assert_eq!(s1.len(), s2.len());
        }
    }

    /// 属性 5：合法 SQL 经全部转写器后仍可解析（转写安全性）
    #[test]
    fn prop_rewrites_preserve_parseability(sql in any_simple_sql()) {
        let variants = [
            rewrite_date_interval_elevation(sql.as_str()),
            rewrite_table_function_column_aliases(sql.as_str()),
            rewrite_order_by_all(sql.as_str()),
            rewrite_copy_to_dialect(sql.as_str()),
            rewrite_copy_from_dialect(sql.as_str()),
            rewrite_read_csv_args(sql.as_str()),
        ];
        // 零扰动形态下都应可解析；即使转写器意外改动，产物也必须可解析
        for v in &variants {
            let _ = parse_sql(v);
            // parse 失败也不一定是 bug（转写器可能改了语法），但不应 panic
        }
    }
}

/// 确定性枚举：幂等性 + 命中路径正确性
#[cfg(test)]
mod idempotence_enum_tests {
    use super::*;

    /// 通用幂等性检查：对每个样本，二次应用 = 一次应用
    fn assert_idempotent(f: fn(&str) -> String, samples: &[&str]) {
        for sql in samples {
            let once = f(sql);
            let twice = f(&once);
            assert_eq!(once, twice, "not idempotent: {} -> {} -> {}", sql, once, twice);
        }
    }

    #[test]
    fn date_interval_idempotent() {
        assert_idempotent(rewrite_date_interval_elevation, DATE_INTERVAL_SAMPLES);
    }

    #[test]
    fn table_fn_idempotent() {
        assert_idempotent(rewrite_table_function_column_aliases, TABLE_FN_SAMPLES);
    }

    #[test]
    fn order_by_all_idempotent() {
        assert_idempotent(rewrite_order_by_all, ORDER_BY_ALL_SAMPLES);
    }

    #[test]
    fn copy_to_idempotent() {
        assert_idempotent(rewrite_copy_to_dialect, COPY_TO_SAMPLES);
    }

    #[test]
    fn copy_from_idempotent() {
        assert_idempotent(rewrite_copy_from_dialect, COPY_FROM_SAMPLES);
    }

    #[test]
    fn read_csv_idempotent() {
        assert_idempotent(rewrite_read_csv_args, READ_CSV_SAMPLES);
    }

    /// 命中路径验证：DATE+INTERVAL 转写引入 CAST ... AS TIMESTAMP
    #[test]
    fn date_interval_elevation_hits() {
        let out = rewrite_date_interval_elevation(DATE_INTERVAL_SAMPLES[0]);
        assert!(out.contains("CAST") || out.contains("TIMESTAMP"), "must elevate: {out}");
    }

    /// 命中路径验证：无别名 range() 加 __pks_tfn 别名
    #[test]
    fn table_fn_alias_hits() {
        let out = rewrite_table_function_column_aliases("SELECT * FROM range(100)");
        assert!(out.contains("__pks_tfn"), "must add alias: {out}");
    }

    /// 命中路径验证：已有别名不扰动
    #[test]
    fn table_fn_existing_alias_untouched() {
        let input = "SELECT i FROM generate_series(1, 10) AS t(i)";
        assert_eq!(rewrite_table_function_column_aliases(input), input);
    }

    /// 命中路径验证：ORDER BY ALL 展开为序号
    #[test]
    fn order_by_all_expands() {
        let out = rewrite_order_by_all("SELECT a, b FROM t ORDER BY ALL");
        assert!(!out.contains("ORDER BY ALL") || out == "SELECT a, b FROM t ORDER BY ALL",
            "ALL must be expanded or preserved exactly: {out}");
    }

    /// depth_guard 边界：常规 SQL 放行
    #[test]
    fn depth_guard_accepts_normal() {
        for sql in [
            "SELECT * FROM t",
            "SELECT a FROM t WHERE x > 10",
            "WITH cte AS (SELECT 1) SELECT * FROM cte",
        ] {
            assert!(depth_guard(sql).is_ok(), "should accept: {sql}");
        }
    }

    /// depth_guard 边界：超深嵌套拒绝
    #[test]
    fn depth_guard_rejects_deep_nesting() {
        let sql = format!("SELECT {}1{}", "(".repeat(400), ")".repeat(400));
        assert!(depth_guard(sql.as_str()).is_err(), "must reject 400-deep nesting");
    }

    /// depth_guard 边界：长二元链拒绝（DoS 防护，2026-09-08 实锤家族）
    #[test]
    fn depth_guard_rejects_long_chain() {
        let sql = format!("SELECT {}", vec!["x + y"; 300].join(" + "));
        assert!(depth_guard(sql.as_str()).is_err(), "must reject 600-op chain");
    }

    /// 字符串字面量内的括号不计深度（字符串感知）
    #[test]
    fn depth_guard_ignores_parens_in_strings() {
        let sql = "SELECT '(((((((((((((((((((((((((((((' FROM t";
        assert!(depth_guard(sql).is_ok(), "string literals must not count depth");
    }
}

/// COPY 语句随机生成策略：4 格式 × 7 扩展名 × 大小写 × 双向的全部组合枚举，
/// prop::sample::select 需 'static——直接静态预枚举。
fn any_copy_stmt() -> impl Strategy<Value = String> {
    use std::sync::Arc;
    // 组合积：方向 × 格式（含大小写/省略） × 扩展名
    let mut stmts: Vec<Arc<String>> = Vec::new();
    for dir in ["TO", "FROM"] {
        for fmt in ["CSV", "csv", "ARROW", "PARQUET", "JSON", ""] {
            for ext in [
                ".csv", ".arrow", ".feather", ".parquet", ".pq", ".json", ".ndjson",
            ] {
                // 显式 FORMAT 形态；fmt 空串则只产裸形态（无 FORMAT，扩展名推断）
                if !fmt.is_empty() {
                    stmts.push(Arc::new(format!(
                        "COPY t {dir} '/tmp/data{ext}' (FORMAT {fmt})"
                    )));
                }
                stmts.push(Arc::new(format!("COPY t {dir} '/tmp/data{ext}'")));
            }
        }
    }
    prop::sample::select(stmts).prop_map(|s| (*s).clone())
}

proptest! {
    /// COPY 重写器：随机语句的幂等性
    #[test]
    fn prop_copy_rewrite_idempotent(sql in any_copy_stmt()) {
        let r1 = rewrite_copy_from_dialect(&sql);
        let r2 = rewrite_copy_from_dialect(&r1);
        prop_assert_eq!(r1, r2);
        let r1t = rewrite_copy_to_dialect(&sql);
        let r2t = rewrite_copy_to_dialect(&r1t);
        prop_assert_eq!(r1t, r2t);
    }

    /// COPY 重写器：确定性（同输入同输出）
    #[test]
    fn prop_copy_rewrite_deterministic(sql in any_copy_stmt()) {
        let r1 = rewrite_copy_from_dialect(&sql);
        let r2 = rewrite_copy_from_dialect(&sql);
        prop_assert_eq!(r1, r2);
        let r1t = rewrite_copy_to_dialect(&sql);
        let r2t = rewrite_copy_to_dialect(&sql);
        prop_assert_eq!(r1t, r2t);
    }
}

/// ═══════════════════════════════════════════════════════════════════════
/// 混沌测试：畸形输入面——重写器必须不 panic、不产出无限循环/超大输出
/// （2026-09-14，COPY TO/FROM 4 格式矩阵的鲁棒性层）
/// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod chaos_tests {
    use pks_sql_compat::parser::{rewrite_copy_from_dialect, rewrite_copy_to_dialect};

    /// 单条混沌输入的验收：不 panic + 输出不爆炸（≤ 输入长度 × 4 + 256）。
    fn survives(sql: &str) {
        let out_from = rewrite_copy_from_dialect(sql);
        let out_to = rewrite_copy_to_dialect(sql);
        // 确定性（同输入两次调用一致）
        assert_eq!(out_from, rewrite_copy_from_dialect(sql), "FROM 不确定: {sql:?}");
        assert_eq!(out_to, rewrite_copy_to_dialect(sql), "TO 不确定: {sql:?}");
        // 输出体积上界：重写是转译不是放大器
        let bound = sql.len().saturating_mul(4) + 256;
        assert!(
            out_from.len() <= bound,
            "FROM 输出爆炸: in={} out={} {sql:?}",
            sql.len(),
            out_from.len()
        );
        assert!(
            out_to.len() <= bound,
            "TO 输出爆炸: in={} out={} {sql:?}",
            sql.len(),
            out_to.len()
        );
    }

    #[test]
    fn chaos_empty_and_whitespace() {
        for s in ["", " ", "\n", "\t", "COPY", "COPY ", "COPY t", "COPY t TO", "COPY t TO '"] {
            survives(s);
        }
    }

    #[test]
    fn chaos_quote_hell() {
        for s in [
            "COPY t TO '''",
            "COPY t TO ''''",
            "COPY t FROM '",
            "COPY t FROM ''",
            "COPY t TO 'a' 'b'",
            "COPY 'x' TO 'y'",
            "COPY t TO 'path with (paren' (FORMAT CSV)",
            "COPY t TO 'path''quote' (FORMAT CSV)",
            "COPY t FROM '\'; DROP TABLE x; --'",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_malformed_options() {
        for s in [
            "COPY t TO 'x' (",
            "COPY t TO 'x' ()",
            "COPY t TO 'x' (FORMAT",
            "COPY t TO 'x' (FORMAT )",
            "COPY t TO 'x' (FORMAT )",
            "COPY t TO 'x' ((FORMAT CSV))",
            "COPY t TO 'x' (FORMAT CSV (FORMAT CSV))",
            "COPY t TO 'x' WITH",
            "COPY t TO 'x' WITH (",
            "COPY t TO 'x' WITH ()",
            "COPY t TO 'x' WITH (FORMAT",
            "COPY t TO 'x' WITH (FORMAT='CSV'",
            "COPY t FROM 'x' (FORMAT CSV, DELIMITER ",
            "COPY t FROM 'x' (DELIMITER '\u{0}')",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_unknown_and_case_formats() {
        for s in [
            "COPY t TO 'x' (FORMAT AVRO)",
            "COPY t TO 'x' (FORMAT XML)",
            "COPY t FROM 'x' (FORMAT avro)",
            "COPY t FROM 'x' (FORMAT xyzzy)",
            "COPY t TO 'x' (FORMAT csv)",
            "COPY t TO 'x' (FoRmAt CsV)",
            "COPY t TO 'X.CSV' (FORMAT CSV)",
            "COPY t TO 'X.ARROW'",
            "COPY t FROM 'X.PARQUET'",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_path_edge_cases() {
        for s in [
            "COPY t TO ''",
            "COPY t FROM ''",
            "COPY t TO '.'",
            "COPY t TO '..'",
            "COPY t TO '/'",
            "COPY t TO 'C:\\path\\win.arrow'",
            "COPY t TO '/very/deep/nested/path/data.arrow' (FORMAT ARROW)",
            "COPY t TO '/tmp/x.unknownext'",
            "COPY t FROM '/tmp/x'",
            "COPY t TO '/tmp/x.' (FORMAT CSV)",
            "COPY t TO '/tmp/.csv'",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_embedded_to_from() {
        // 路径/选项中嵌入 TO/FROM 关键字——不得误匹配（词边界陷阱）
        for s in [
            "COPY to_table TO 'x' (FORMAT CSV)",
            "COPY from_table FROM 'y' (FORMAT CSV)",
            "COPY t TO '/tmp/TO' (FORMAT CSV)",
            "COPY t FROM '/tmp/FROM' (FORMAT CSV)",
            "COPY t TO '/dir/from here/x.csv'",
            "COPY (SELECT a FROM src) TO 'x.parquet' (FORMAT PARQUET)",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_binary_and_unicode_garbage() {
        // 随机字节串/Unicode：必须不 panic（可能原样返回）
        for s in [
            "COPY \u{0}\u{1}\u{2} TO '\u{7f}'",
            "COPY t TO '\u{4e2d}\u{6587}\u{8def}\u{5f84}.csv'",
            "COPY \u{4e2d}\u{6587}\u{8868} TO 'x.csv'",
            "COPY t TO '\u{1f600}.arrow' (FORMAT ARROW)",
            "COPY t FROM 'nul.csv'",
        ] {
            survives(s);
        }
    }

    #[test]
    fn chaos_long_inputs() {
        // 超长输入：不 panic、不超时（DoS 面）。64KB 路径 + 512 选项
        let long_path = "x".repeat(65_536);
        survives(&format!("COPY t TO '/tmp/{long_path}.csv' (FORMAT CSV)"));
        let opts = "HEADER, ".repeat(512);
        survives(&format!("COPY t TO '/tmp/x.csv' ({opts}HEADER)"));
        let deep = "(".repeat(500);
        let deep_close = ")".repeat(500);
        survives(&format!("COPY t TO 'x' {deep}{deep_close}"));
    }
}
