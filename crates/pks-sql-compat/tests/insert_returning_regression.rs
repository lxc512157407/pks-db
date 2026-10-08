//! plan61 §六.1：INSERT ... RETURNING 回归（2026-10-08）。
//!
//! 行为契约（plugin 路径，回读式实现）：
//! 1. 显式 PK 值：逐行精确回读（单行/多行 VALUES、RETURNING * 与列单投影）；
//! 2. 自增/省缺 PK：水位线回读（插入前 max(pk)，插入后 pk > watermark）；
//! 3. 真落库：RETURNING 之后表内可查到行（插入真实发生，非只返回）。
//! harness 同 lib.rs ddl 测试模块（内存库 + 超管 scope + block_on）。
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
    scope_with_auth_sync(Some(Principal::super_admin("insert-returning-test")), None, || {
        rt.block_on(p.execute(sql))
    })
}

#[test]
fn insert_returning_explicit_pk_single_row() {
    let p = plugin();
    let r = run(&p, "CREATE TABLE t_ir (id INT PRIMARY KEY, v VARCHAR(10))");
    assert!(r.success, "create failed: {:?}", r.message);

    // 单行显式 PK + 列单投影
    let r = run(&p, "INSERT INTO t_ir (id, v) VALUES (7, 'seven') RETURNING id, v");
    assert!(r.success, "insert returning failed: {:?}", r.message);
    assert_eq!(r.rows.len(), 1, "1 行回读：{:?}", r.rows);
    assert_eq!(r.rows[0]["id"], serde_json::json!(7));
    assert_eq!(r.rows[0]["v"], serde_json::json!("seven"));

    // 真落库验证
    let r = run(&p, "SELECT id, v FROM t_ir WHERE id = 7");
    assert!(r.success && r.rows.len() == 1, "RETURNING 后行应真实存在");
}

#[test]
fn insert_returning_explicit_pk_multi_row_wildcard() {
    let p = plugin();
    let r = run(&p, "CREATE TABLE t_ir2 (id INT PRIMARY KEY, v VARCHAR(10))");
    assert!(r.success, "create failed: {:?}", r.message);

    // 多行 VALUES + RETURNING *（通配符投影）
    let r = run(
        &p,
        "INSERT INTO t_ir2 (id, v) VALUES (1, 'a'), (2, 'b'), (3, 'c') RETURNING *",
    );
    assert!(r.success, "multi-row failed: {:?}", r.message);
    assert_eq!(r.rows.len(), 3, "3 行全回读：{:?}", r.rows.len());
    let mut ids: Vec<i64> = r
        .rows
        .iter()
        .filter_map(|row| row.get("id").and_then(|v| v.as_i64()))
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, vec![1, 2, 3], "回读应含全部插入键");
}

#[test]
fn insert_returning_auto_increment_watermark() {
    let p = plugin();
    // AUTO_INCREMENT PK：INSERT 不给 id，水位线回读自增分配的行
    let r = run(
        &p,
        "CREATE TABLE t_ir3 (id INT PRIMARY KEY AUTO_INCREMENT, v VARCHAR(10))",
    );
    assert!(r.success, "create failed: {:?}", r.message);
    // 先插两行推高自增水位
    assert!(run(&p, "INSERT INTO t_ir3 (v) VALUES ('x')").success);
    assert!(run(&p, "INSERT INTO t_ir3 (v) VALUES ('y')").success);

    // RETURNING 插入：水位线只回读本次新行（不含先前两行）
    let r = run(&p, "INSERT INTO t_ir3 (v) VALUES ('z') RETURNING id, v");
    assert!(r.success, "auto-inc returning failed: {:?}", r.message);
    assert_eq!(r.rows.len(), 1, "只回读本次插入的 1 行：{:?}", r.rows);
    assert_eq!(r.rows[0]["v"], serde_json::json!("z"));
    let got_id = r.rows[0]["id"].as_i64().expect("自增 id 应回读");
    assert!(got_id >= 3, "自增 id 应≥3（前两行占用 1、2）：{got_id}");
}

#[test]
fn insert_returning_select_source_rejected_honestly() {
    let p = plugin();
    assert!(run(&p, "CREATE TABLE t_ir4 (id INT PRIMARY KEY, v VARCHAR(10))").success);
    assert!(run(&p, "CREATE TABLE t_ir5 (id INT PRIMARY KEY, v VARCHAR(10))").success);
    assert!(run(&p, "INSERT INTO t_ir5 (id, v) VALUES (1, 'src')").success);

    // INSERT..SELECT + RETURNING：plugin 路径诚实拒绝（指引 router 路径），
    // 而非 select 拦截路径静默丢 RETURNING 只报 inserted。
    let r = run(
        &p,
        "INSERT INTO t_ir4 (id, v) SELECT id, v FROM t_ir5 RETURNING id",
    );
    assert!(
        !r.success,
        "INSERT..SELECT + RETURNING 在 plugin 路径应诚实拒绝：{:?}",
        r.message
    );
    assert!(
        r.message.as_deref().unwrap_or("").contains("not supported"),
        "拒绝消息应说明不支持：{:?}",
        r.message
    );
}
