//! G-12 深语义：CREATE SCHEMA + schema 限定名解析测试。
//!
//! 契约（每条都对着"限定名被 leaf_name 静默剥掉"这个真实事故）：
//! 1. `CREATE TABLE s.t` 落物理名 `s__t`，与裸表 `t`、**另**一个 schema 的
//!    `u.t` 三者互不相同（此前三者会互相覆盖成同一张裸表 `t`）；
//! 2. `SELECT/INSERT/UPDATE/DELETE` 的限定名解析到对应物理表；
//! 3. `public.t` ↔ `t`（默认 schema，PG 语义）；
//! 4. `information_schema.*` 不被编码（它是系统视图命名空间）；
//! 5. `DROP TABLE s.t` 删的是 `s__t`，不误伤裸表 `t`；
//! 6. `DROP SCHEMA s`：RESTRICT（默认）非空即拒、CASCADE 连带删表；
//!    删 `public` 被拒（裸表都住在那里）。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::sync::Arc;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("schema-test")),
        async { router.execute(sql).await },
    )
    .await
}

async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    scope_principal(
        Some(Principal::super_admin("schema-test")),
        async { router.execute_rows(sql).await },
    )
    .await
    .expect("execute_rows")
}

fn new_pair() -> (Arc<PksDb>, PksSqlRouter) {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    (db, router)
}

#[tokio::test]
async fn qualified_name_maps_to_distinct_physical_table() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE s.t (id INTEGER, v INTEGER)")
        .await
        .expect("create s.t");
    exec(&router, "CREATE TABLE u.t (id INTEGER, v INTEGER)")
        .await
        .expect("create u.t");
    exec(&router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create t");

    // 三张表必须各自独立——此前 `leaf_name` 会把三者都建成裸表 t（互相覆盖）
    assert!(db.table_exists("s__t"), "s.t → 物理名 s__t");
    assert!(db.table_exists("u__t"), "u.t → 物理名 u__t");
    assert!(db.table_exists("t"), "裸表 t 仍存在");
}

#[tokio::test]
async fn qualified_dml_routes_to_its_own_table() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE s.t (id INTEGER, v INTEGER)")
        .await
        .expect("create s.t");
    exec(&router, "CREATE TABLE u.t (id INTEGER, v INTEGER)")
        .await
        .expect("create u.t");

    exec(&router, "INSERT INTO s.t (id, v) VALUES (1, 111)")
        .await
        .expect("insert s.t");
    exec(&router, "INSERT INTO u.t (id, v) VALUES (2, 222)")
        .await
        .expect("insert u.t");

    // 各自读到自己的行——若解析退化成裸表，这里会互相串数据或报无表
    let got_s = rows(&router, "SELECT * FROM s.t").await;
    assert_eq!(got_s.len(), 1, "s.t 一行: {got_s:?}");
    assert_eq!(got_s[0]["v"], json!(111), "s.t 值: {got_s:?}");

    let got_u = rows(&router, "SELECT * FROM u.t").await;
    assert_eq!(got_u.len(), 1, "u.t 一行: {got_u:?}");
    assert_eq!(got_u[0]["v"], json!(222), "u.t 值: {got_u:?}");
    let _ = db;
}

#[tokio::test]
async fn update_and_delete_under_schema() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE s.t (id INTEGER, v INTEGER)")
        .await
        .expect("create s.t");
    exec(&router, "INSERT INTO s.t (id, v) VALUES (1, 10)")
        .await
        .expect("insert");
    exec(&router, "UPDATE s.t SET v = 99 WHERE id = 1")
        .await
        .expect("update s.t");
    let got = rows(&router, "SELECT * FROM s.t").await;
    assert_eq!(got[0]["v"], json!(99), "UPDATE 落在 s__t: {got:?}");

    exec(&router, "DELETE FROM s.t WHERE id = 1")
        .await
        .expect("delete s.t");
    let got = rows(&router, "SELECT * FROM s.t").await;
    assert!(got.is_empty(), "DELETE 落在 s__t: {got:?}");
    let _ = db;
}

#[tokio::test]
async fn public_schema_is_the_default_namespace() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create t");
    // `public.t` 与裸表 `t` 必须是同一张（PG 语义），不能另建 `public__t`
    exec(&router, "INSERT INTO public.t (id, v) VALUES (1, 7)")
        .await
        .expect("insert public.t");
    assert!(
        !db.table_exists("public__t"),
        "public 是默认 schema，不参与物理名编码"
    );
    let got = rows(&router, "SELECT * FROM t").await;
    assert_eq!(got[0]["v"], json!(7), "public.t 与 t 同源: {got:?}");
}

#[tokio::test]
async fn information_schema_is_not_encoded() {
    let (_db, router) = new_pair();
    // 解析不改 information_schema —— 改了就变成查一张不存在的物理表
    let (sql_text, ast) = router.resolve_schema_names(
        "SELECT * FROM information_schema.tables",
        crate::sql_compat::parser::parse_sql("SELECT * FROM information_schema.tables")
            .expect("parse"),
    );
    assert!(
        sql_text.contains("information_schema.tables") && !sql_text.contains("__"),
        "系统命名空间不参与编码: {sql_text}"
    );
    assert_eq!(ast.len(), 1);
}

#[tokio::test]
async fn drop_qualified_table_does_not_touch_bare_table() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE s.t (id INTEGER)")
        .await
        .expect("create s.t");
    exec(&router, "CREATE TABLE t (id INTEGER)")
        .await
        .expect("create t");
    exec(&router, "DROP TABLE s.t").await.expect("drop s.t");
    assert!(!db.table_exists("s__t"), "s__t 已删");
    assert!(db.table_exists("t"), "裸表 t 不得被 DROP TABLE s.t 误伤");
}

#[tokio::test]
async fn drop_schema_restrict_and_cascade() {
    let (db, router) = new_pair();
    exec(&router, "CREATE SCHEMA s").await.expect("create schema");
    exec(&router, "CREATE TABLE s.t (id INTEGER)")
        .await
        .expect("create s.t");
    assert!(router.list_schemas().contains(&"s".to_string()));

    // RESTRICT（默认）：非空即拒，不静默连删
    let e = exec(&router, "DROP SCHEMA s")
        .await
        .expect_err("非空 schema 必须被拒");
    let msg = e.to_string();
    assert!(msg.contains("not empty"), "错误须点明非空: {msg}");
    assert!(db.table_exists("s__t"), "被拒后表仍在");

    // CASCADE：连带删表
    exec(&router, "DROP SCHEMA s CASCADE")
        .await
        .expect("drop schema cascade");
    assert!(!db.table_exists("s__t"), "CASCADE 连删 s__t");
    assert!(
        !router.list_schemas().contains(&"s".to_string()),
        "schema 已从注册表移除"
    );
}

#[tokio::test]
async fn drop_public_schema_is_rejected() {
    let (_db, router) = new_pair();
    let e = exec(&router, "DROP SCHEMA public CASCADE")
        .await
        .expect_err("默认 schema 不得删除");
    assert!(
        e.to_string().contains("default schema"),
        "错误须点明默认 schema: {}",
        e
    );
}

#[tokio::test]
async fn create_schema_duplicate_and_if_not_exists() {
    let (_db, router) = new_pair();
    exec(&router, "CREATE SCHEMA s").await.expect("first create");
    let e = exec(&router, "CREATE SCHEMA s")
        .await
        .expect_err("重复建 schema 须报错");
    assert!(e.to_string().contains("already exists"), "{e}");
    exec(&router, "CREATE SCHEMA IF NOT EXISTS s")
        .await
        .expect("IF NOT EXISTS 容忍重复");
}

#[tokio::test]
async fn unqualified_names_are_untouched() {
    let (_db, router) = new_pair();
    // 裸名/带小数点的字面量都不该被改写（改写 = 静默换表）
    for sql in [
        "SELECT * FROM t WHERE v > 1.5",
        "SELECT * FROM t WHERE s = 'a.b'",
        "SELECT t.col FROM t",
    ] {
        let (text, _) =
            router.resolve_schema_names(sql, crate::sql_compat::parser::parse_sql(sql).expect("p"));
        assert_eq!(text, sql, "裸名语句不得被改写: {sql}");
    }
}

/// 红绿举证：撤掉限定名解析后，`SELECT * FROM s.t` 必须拿不到 s 的数据
/// （证明上面那些断言是 load-bearing 而非空转）。
#[tokio::test]
async fn red_probe_without_schema_resolution() {
    let (db, router) = new_pair();
    exec(&router, "CREATE TABLE s.t (id INTEGER, v INTEGER)")
        .await
        .expect("create s.t");
    exec(&router, "INSERT INTO s.t (id, v) VALUES (1, 42)")
        .await
        .expect("insert");
    // 绕过解析：直接查裸名 t（无解析时它就是"别的表"，应查不到）
    let leaked = exec(&router, "SELECT * FROM t").await;
    assert!(
        leaked.is_err(),
        "裸名 t 与 s.t 必须是不同的表（撤解析后不得仍见 s 的数据）"
    );
    assert!(db.table_exists("s__t"));
}
