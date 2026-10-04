//! G-15 深语义：会话级临时表（TEMPORARY TABLE）测试。
//!
//! 契约（每一条都对着"曾经静默建成持久表"这个真实事故）：
//! 1. 临时表在本会话内可用（INSERT/SELECT 走 DSQP 与 DataFusion 两条路径都行）；
//! 2. 会话结束（close_session / Drop）物理表真消失——不是"还在但看不见"；
//! 3. 临时表**遮蔽**同名持久表（本会话解析到临时表，其它会话解析到持久表）；
//! 4. `DROP TABLE` 删的是本会话的临时表，持久表不受影响，且别名同步摘除
//!    （否则逻辑名映射到已删物理表，重建同名临时表会撞"表已存在"）。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

/// 以 super_admin 身份执行（绕过匿名鉴权，聚焦临时表语义本身）。
async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("temp-table")),
        async { router.execute(sql).await },
    )
    .await
}

/// 执行并返回 JSON 行（统一 DSQP / DataFusion 两条路径的结果形态）。
async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    scope_principal(
        Some(Principal::super_admin("temp-table")),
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

/// 建临时表 (id, v) 并插一行。
async fn make_temp(router: &PksSqlRouter, id: i64, v: i64) {
    exec(
        router,
        "CREATE TEMPORARY TABLE tmp (id INTEGER, v INTEGER)",
    )
    .await
    .expect("create temporary table");
    exec(router, &format!("INSERT INTO tmp (id, v) VALUES ({id}, {v})"))
        .await
        .expect("insert into temp table");
}

#[tokio::test]
async fn temp_table_is_usable_within_session() {
    let (db, router) = new_pair();
    make_temp(&router, 1, 10).await;

    // 物理名必须是会话私有的（逻辑名 tmp 本身不落库——否则就是"伪装的持久表"）
    assert!(
        !db.table_exists("tmp"),
        "临时表不得占用逻辑名（逻辑名留给同名持久表）"
    );
    let physical = router.temp_physical_name("tmp");
    assert!(db.table_exists(&physical), "物理表 {physical} 应存在");
    assert_eq!(router.temp_table_names(), vec!["tmp".to_string()]);

    // DSQP 路径（简单 SELECT）+ 数据正确
    let got = rows(&router, "SELECT * FROM tmp").await;
    assert_eq!(got.len(), 1, "临时表单行可见: {got:?}");
    assert_eq!(got[0]["v"], json!(10), "临时表行值: {got:?}");
}

#[tokio::test]
async fn temp_table_disappears_after_session_close() {
    let (db, router) = new_pair();
    make_temp(&router, 1, 10).await;
    let physical = router.temp_physical_name("tmp");

    router.close_session();
    assert!(
        !db.table_exists(&physical),
        "会话结束后物理表必须真消失（不是'还在但看不见'）"
    );
    assert!(router.temp_table_names().is_empty(), "别名必须清空");
    // 逻辑名回到"无表"状态——SELECT 应报错而非返回旧数据
    assert!(
        exec(&router, "SELECT * FROM tmp").await.is_err(),
        "会话结束后临时表不可再访问"
    );
}

#[tokio::test]
async fn temp_table_shadows_persistent_table_of_same_name() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    // 会话 A：先建持久表 tmp，再建同名临时表 → 本会话内临时表胜出
    let a = PksSqlRouter::new(Arc::clone(&db));
    exec(&a, "CREATE TABLE tmp (id INTEGER, v INTEGER)")
        .await
        .expect("create persistent");
    exec(&a, "INSERT INTO tmp (id, v) VALUES (1, 100)")
        .await
        .expect("insert persistent");
    make_temp(&a, 1, 999).await;

    let in_session = rows(&a, "SELECT * FROM tmp").await;
    assert_eq!(in_session.len(), 1, "临时表遮蔽持久表: {in_session:?}");
    assert_eq!(in_session[0]["v"], json!(999), "本会话读到临时表行");

    // 会话 B：另一个 router（另一个会话）看不到也没登记该临时表 → 读持久表
    let b = PksSqlRouter::new(Arc::clone(&db));
    let other = rows(&b, "SELECT * FROM tmp").await;
    assert_eq!(other.len(), 1, "其它会话读持久表: {other:?}");
    assert_eq!(other[0]["v"], json!(100), "跨会话临时表不可见");

    // 会话 A 结束后，持久表完好（临时表的清理不得误伤持久表）
    drop(a);
    assert!(db.table_exists("tmp"), "持久表必须存活");
    let after = rows(&b, "SELECT * FROM tmp").await;
    assert_eq!(after[0]["v"], json!(100), "持久表数据未受影响");
}

#[tokio::test]
async fn drop_temp_table_removes_alias_and_keeps_persistent() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create persistent");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 100)")
        .await
        .expect("insert persistent");
    // 同名临时表
    exec(&router, "CREATE TEMPORARY TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create temp shadowing persistent");
    let physical = router.temp_physical_name("t");
    assert!(db.table_exists(&physical));

    // DROP TABLE t 删的是本会话的临时表
    exec(&router, "DROP TABLE t").await.expect("drop temp");
    assert!(!db.table_exists(&physical), "临时表物理表已删");
    assert!(router.temp_table_names().is_empty(), "别名必须同步摘除");
    assert!(db.table_exists("t"), "持久表不得被 DROP 误伤");

    // 别名已摘 → 逻辑名回落到持久表
    let got = rows(&router, "SELECT * FROM t").await;
    assert_eq!(got.len(), 1, "DROP 临时表后读到持久表: {got:?}");
    assert_eq!(got[0]["v"], json!(100));

    // 别名已摘 → 同名临时表可重建（不撞"表已存在"）
    exec(&router, "CREATE TEMPORARY TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("重建同名临时表必须成功——别名泄漏会撞已删物理名");
}

#[tokio::test]
async fn temp_table_write_goes_to_temp_not_persistent() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create persistent");
    exec(&router, "INSERT INTO t (id, v) VALUES (1, 1)")
        .await
        .expect("insert persistent");
    exec(&router, "CREATE TEMPORARY TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create temp");

    // UPDATE / DELETE 也必须落在临时表上（名称解析对写路径同样生效）
    exec(&router, "INSERT INTO t (id, v) VALUES (2, 2)")
        .await
        .expect("insert into temp");
    exec(&router, "UPDATE t SET v = 22 WHERE id = 2")
        .await
        .expect("update temp");
    exec(&router, "DELETE FROM t WHERE id = 2")
        .await
        .expect("delete from temp");

    let physical = router.temp_physical_name("t");
    assert!(
        db.storage()
            .scan(&physical)
            .expect("scan temp")
            .is_empty(),
        "UPDATE/DELETE 必须作用在临时表上"
    );
    // 持久表的那一行原封不动
    let persistent = db.storage().scan("t").expect("scan persistent");
    assert_eq!(persistent.len(), 1, "持久表行数不变");
}

#[tokio::test]
async fn session_id_is_stable_per_router_and_sanitized() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let r1 = PksSqlRouter::new(Arc::clone(&db)).with_session_id("conn-42");
    let r2 = PksSqlRouter::new(Arc::clone(&db)).with_session_id("conn-43");
    assert_eq!(r1.session_id(), "conn_42", "非法字符净化为下划线");
    assert_ne!(r1.session_id(), r2.session_id());
    // 不同会话的同名临时表互不冲突（各自物理名）
    assert_ne!(r1.temp_physical_name("t"), r2.temp_physical_name("t"));
}

#[tokio::test]
async fn no_temp_tables_means_zero_rewrite() {
    // 无临时表时名称解析必须原样返回（AST 缓存快路径与行为零变化）
    let (_db, router) = new_pair();
    let sql = "SELECT * FROM t WHERE id = 1";
    let parsed = crate::sql_compat::parser::parse_sql(sql).expect("parse");
    let (out_sql, out_ast) = router.resolve_temp_names(sql, parsed);
    assert_eq!(out_sql, sql, "无临时表时 SQL 文本不得被改写");
    assert_eq!(out_ast[0].to_string(), sql, "无临时表时 AST 不得被改写");
}

/// 红绿举证（env `G15_RED_VERIFY=1` 时跑反向探针）：**撤掉名称解析后断言失败**，
/// 证明上面的临时表测试是 load-bearing 的，而不是"建了持久表也能过"的空转。
///
/// 撤法：清空会话别名映射——等价于"没有名称解析"，此时逻辑名 `tmp` 不再指向
/// 会话私有物理表，查询必须失败（表不存在）。
#[tokio::test]
async fn temp_table_resolution_is_load_bearing() {
    let (_db, router) = new_pair();
    make_temp(&router, 1, 10).await;

    // 绿：解析生效
    let got = rows(&router, "SELECT * FROM tmp").await;
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["v"], json!(10));

    if std::env::var("G15_RED_VERIFY").is_ok() {
        // 红：撤掉解析
        router.temp_tables.lock().clear();
        let res = exec(&router, "SELECT * FROM tmp").await;
        assert!(
            res.is_err(),
            "撤掉名称解析后逻辑名查询必须失败——否则说明测试根本没验证解析（空转）"
        );
    }
}
