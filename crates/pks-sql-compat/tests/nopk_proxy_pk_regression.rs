//! plan61 P0.2：代理主键 SQL 建表层接线回归（2026-10-08）。
//!
//! 无 PK 建表 → 自动注入 `_pks_seq` 列（I64）→ INSERT 走 nopk 高水位分配
//! → 列值与物理 Row.key 恒一致（SQL 面可 SELECT/WHERE 定位行）。
//! 有 PK 表不注入（显式主键语义不变）。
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

fn run(plugin: &SqlCompatPlugin, sql: &str) -> SqlResponse {
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    scope_with_auth_sync(Some(Principal::super_admin("nopk-proxy-pk-test")), None, || {
        rt.block_on(plugin.execute(sql))
    })
}

fn row_field<'a>(row: &'a serde_json::Value, name: &str) -> Option<&'a serde_json::Value> {
    row.as_object().and_then(|o| o.get(name))
}

#[test]
fn nopk_table_gets_visible_proxy_pk() {
    let p = plugin();
    // 建表（无 PK：业务键 email 降普通列）
    let r = run(&p, "CREATE TABLE nopk_users (name VARCHAR(64), email VARCHAR(128))");
    assert!(r.success, "无 PK 建表应成功：{:?}", r.message);

    // INSERT 三行（不带 _pks_seq）
    let r = run(
        &p,
        "INSERT INTO nopk_users (name, email) VALUES ('a', 'a@x'), ('b', 'b@x'), ('c', 'c@x')",
    );
    assert!(r.success, "INSERT 应成功：{:?}", r.message);

    // SQL 面可见性：SELECT _pks_seq 三行、互异、递增
    let r = run(&p, "SELECT _pks_seq FROM nopk_users ORDER BY _pks_seq");
    assert!(r.success, "SELECT _pks_seq 应成功：{:?}", r.message);
    let seqs: Vec<i64> = r
        .rows
        .iter()
        .filter_map(|row| row_field(row, "_pks_seq").and_then(|v| v.as_i64()))
        .collect();
    assert_eq!(seqs.len(), 3, "三行的代理键都应可见：{seqs:?}");
    assert!(
        seqs.windows(2).all(|w| w[0] < w[1]),
        "代理键应严格递增：{seqs:?}"
    );

    // WHERE 定位：按代理键过滤命中恰一行且内容正确
    let target = seqs[1];
    let r = run(
        &p,
        &format!("SELECT name FROM nopk_users WHERE _pks_seq = {target}"),
    );
    assert!(r.success, "WHERE _pks_seq 查询应成功：{:?}", r.message);
    assert_eq!(r.rows.len(), 1, "代理键点查应命中一行");
    assert_eq!(
        row_field(&r.rows[0], "name").and_then(|v| v.as_str()),
        Some("b"),
        "WHERE _pks_seq 定位的行内容应正确"
    );
}

#[test]
fn pk_table_not_injected() {
    let p = plugin();
    let r = run(&p, "CREATE TABLE with_pk (id BIGINT PRIMARY KEY, v INT)");
    assert!(r.success, "有 PK 建表应成功：{:?}", r.message);
    let r = run(&p, "INSERT INTO with_pk (id, v) VALUES (1, 10)");
    assert!(r.success, "INSERT 应成功：{:?}", r.message);
    let r = run(&p, "SELECT * FROM with_pk");
    assert!(r.success);
    assert!(
        row_field(&r.rows[0], "_pks_seq").is_none(),
        "有 PK 表不应注入代理列：{:?}",
        r.rows[0]
    );
}
