//! plan60 G-02 / plan61 §六.2：ALTER COLUMN TYPE SQL 层端到端（2026-10-08）。
//!
//! 存储层（pks-storage alter_col_type_tests）+ 本层 SQL 方言端到端：
//! 1. PG 方言 ALTER COLUMN TYPE widening（INT→FLOAT8）成功且值保真；
//! 2. narrowing（FLOAT8→INT4）无 USING 拒绝且 schema 未变；
//! 3. MySQL 方言 MODIFY COLUMN 宽化成功且值保真。
//! harness 同 nopk_proxy_pk_regression（内存库 + 超管 scope + block_on）。

#![cfg(feature = "sql-compat")]

use pks_auth::principal_context::scope_with_auth_sync;
use pks_auth::Principal;
use pks_sql_compat::engine::PksDbBuilder;
use pks_sql_compat::{SqlCompatPlugin, SqlResponse};

fn plugin() -> SqlCompatPlugin {
    let db = PksDbBuilder::memory().build().expect("build memory db");
    SqlCompatPlugin::new(std::sync::Arc::new(db))
}

fn run(p: &SqlCompatPlugin, sql: &str) -> SqlResponse {
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    scope_with_auth_sync(Some(Principal::super_admin("alter-col-type-e2e")), None, || {
        rt.block_on(p.execute(sql))
    })
}

#[test]
fn pg_alter_column_type_widening_end_to_end() {
    let p = plugin();
    assert!(run(&p, "CREATE TABLE t_a (id INT PRIMARY KEY, v INT, s VARCHAR(8))").success);
    assert!(run(&p, "INSERT INTO t_a (id, v, s) VALUES (1, 42, 'a'), (2, 84, 'b')").success);
    // PG 方言 ALTER COLUMN TYPE widening
    let r = run(&p, "ALTER TABLE t_a ALTER COLUMN v TYPE FLOAT8");
    assert!(r.success, "alter: {:?}", r.message);
    let r = run(&p, "SELECT id, v FROM t_a ORDER BY id");
    assert!(r.success, "select: {:?}", r.message);
    assert_eq!(r.rows.len(), 2);
    assert_eq!(r.rows[0]["v"], serde_json::json!(42.0));
    assert_eq!(r.rows[1]["v"], serde_json::json!(84.0));
}

#[test]
fn pg_alter_column_type_narrowing_rejected_without_using() {
    let p = plugin();
    assert!(run(&p, "CREATE TABLE t_n (id INT PRIMARY KEY, v FLOAT8)").success);
    assert!(run(&p, "INSERT INTO t_n (id, v) VALUES (1, 1.5)").success);
    let r = run(&p, "ALTER TABLE t_n ALTER COLUMN v TYPE INT4");
    assert!(!r.success, "narrowing 无 USING 应被拒：{:?}", r.message);
    assert!(
        r.message.as_deref().unwrap_or("").contains("USING"),
        "拒绝消息应含 USING：{:?}",
        r.message
    );
    // schema 未变（读回仍是 1.5）
    let r = run(&p, "SELECT v FROM t_n");
    assert!(r.success);
    assert_eq!(r.rows[0]["v"], serde_json::json!(1.5));
}

#[test]
fn mysql_modify_column_type_end_to_end() {
    let p = plugin();
    assert!(run(&p, "CREATE TABLE t_m (id INT PRIMARY KEY, v INT)").success);
    assert!(run(&p, "INSERT INTO t_m (id, v) VALUES (1, 7)").success);
    // MySQL 方言 MODIFY COLUMN 宽化（翻译层同款到 ChangeColumnType）
    let r = run(&p, "ALTER TABLE t_m MODIFY COLUMN v DOUBLE");
    assert!(r.success, "mysql modify: {:?}", r.message);
    let r = run(&p, "SELECT v FROM t_m");
    assert!(r.success);
    // 数值相等（serde_json Number 7 vs 7.0 的 == 走类型形态比较，as_f64 对齐）
    assert_eq!(
        r.rows[0]["v"].as_f64(),
        Some(7.0),
        "MODIFY COLUMN → DOUBLE 后值应为 7.0 形态：{:?}",
        r.rows[0]["v"]
    );
}
