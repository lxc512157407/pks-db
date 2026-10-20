//! plan64 切片5 测试：ANALYZE 表级/列级统计全链。
//!
//! 覆盖：① ANALYZE 单表/全库收集正确性（min/max/null/distinct）；
//! ② 落盘/重启恢复（table_stats.json）；③ DROP TABLE 级联清理；
//! ④ DF provider statistics() 列级填充（经 SessionContext 注册面验证）。

#![cfg(test)]

use crate::engine::PksDb;
use crate::router::PksSqlRouter;
use std::sync::Arc;

use pks_auth::principal_context;
use pks_auth::Principal;

async fn exec(router: &PksSqlRouter, sql: &str) {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("analyze-test")),
        None,
        router.execute(sql),
    )
    .await
    .expect("exec");
}

#[tokio::test]
async fn analyze_collects_and_reports() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_a (a INT PRIMARY KEY, b TEXT, c INT)").await;
    exec(&router, "INSERT INTO t_a (a, b, c) VALUES (1, 'x', 10)").await;
    exec(&router, "INSERT INTO t_a (a, b, c) VALUES (2, 'y', 20)").await;
    exec(&router, "INSERT INTO t_a (a, b, c) VALUES (3, 'x', 30)").await;
    // c 列放一个 NULL（b 缺位即 NULL）
    exec(&router, "INSERT INTO t_a (a, b) VALUES (4, 'z')").await;

    let n = db.analyze_table("t_a").expect("analyze");
    assert_eq!(n, 4, "rows_analyzed = 4");

    let ts = db.table_stats("t_a").expect("stats present");
    assert_eq!(ts.row_count, 4);
    let b = ts.columns.get("b").expect("b stats");
    assert_eq!(b.distinct_count, 3, "b distinct = {{x,y,z}}");
    assert_eq!(b.null_count, 0);
    assert_eq!(b.min, Some(serde_json::json!("x")));
    let c = ts.columns.get("c").expect("c stats");
    assert_eq!(c.null_count, 1, "row4 缺 c → 1 null");
    assert_eq!(c.distinct_count, 3, "c distinct = {{10,20,30}}");
    let a = ts.columns.get("a").expect("a stats");
    assert_eq!(a.min, Some(serde_json::json!(1)));
    assert_eq!(a.max, Some(serde_json::json!(4)));
}

#[tokio::test]
async fn analyze_drop_cascades_and_persists() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db = Arc::new(PksDb::open_path(dir.path()).expect("open_path"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_p (a INT PRIMARY KEY)").await;
    exec(&router, "INSERT INTO t_p (a) VALUES (1)").await;
    db.analyze_table("t_p").expect("analyze");
    assert!(db.table_stats("t_p").is_some());
    assert!(dir.path().join("table_stats.json").exists(), "落盘 table_stats.json");

    // 重启恢复
    drop(db);
    let db2 = Arc::new(PksDb::open_path(dir.path()).expect("reopen"));
    assert!(
        db2.table_stats("t_p").is_some(),
        "重启后统计必须恢复（table_stats.json）"
    );

    // DROP 级联清理
    let router2 = PksSqlRouter::new(Arc::clone(&db2));
    exec(&router2, "DROP TABLE t_p").await;
    assert!(db2.table_stats("t_p").is_none(), "DROP TABLE 必须清统计");
}

#[tokio::test]
async fn analyze_sql_statement_routes() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_s (a INT PRIMARY KEY, b TEXT)").await;
    exec(&router, "INSERT INTO t_s (a, b) VALUES (1, 'q')").await;
    exec(&router, "ANALYZE t_s").await;
    assert!(db.table_stats("t_s").is_some(), "SQL ANALYZE 语句必须落到 engine 统计注册表");
}

#[tokio::test]
async fn analyze_feeds_df_provider_statistics() {
    use datafusion::common::stats::Precision;
    use datafusion::catalog::TableProvider;

    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_df (a INT PRIMARY KEY, b TEXT)").await;
    exec(&router, "INSERT INTO t_df (a, b) VALUES (1, 'x')").await;
    exec(&router, "INSERT INTO t_df (a, b) VALUES (2, 'y')").await;

    // 直构 provider（与 PksSessionContext::with_session 的 register 面同参数形态）
    let entity = Arc::new(db.get_entity("t_df").expect("entity").clone());
    let mk_provider = || {
        Arc::new(crate::datafusion::PksTableProvider::with_stats(
            db.storage(),
            "t_df",
            Arc::clone(&entity),
            Some(Arc::clone(&db.table_stats)),
        )) as Arc<dyn TableProvider>
    };

    let before = mk_provider().statistics().expect("stats before");
    db.analyze_table("t_df").expect("analyze");
    let after = mk_provider().statistics().expect("stats after");

    assert!(matches!(before.num_rows, Precision::Exact(2)));
    assert!(
        matches!(before.column_statistics[1].distinct_count, Precision::Absent),
        "ANALYZE 前列级必须 Absent"
    );
    match &after.column_statistics[1].distinct_count {
        Precision::Exact(2) => {}
        other => panic!("ANALYZE 后 b 列 distinct_count 应 Exact(2)，got {other:?}"),
    }
    assert!(
        matches!(after.column_statistics[1].null_count, Precision::Exact(0)),
        "b 列无 NULL"
    );
}
