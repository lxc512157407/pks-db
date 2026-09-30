//! sequence_tests — SEQUENCE（可编程性 #9 分期第一子项，2026-09-30）。
//!
//! 验证：CREATE SEQUENCE / DROP SEQUENCE 生效，nextval() 递增且 currval() 反映最近取值。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use datafusion::arrow::array::Int64Array;

fn super_admin() -> Principal {
    Principal::super_admin("root")
}

/// 取结果集首行首列的 i64 值（nextval/currval 的返回形态）。
fn first_i64(r: &RouteResult) -> i64 {
    match r {
        RouteResult::DataFusion(batches) => {
            let b = batches.first().expect("至少一个 batch");
            let arr = b
                .column(0)
                .as_any()
                .downcast_ref::<Int64Array>()
                .expect("Int64 列");
            arr.value(0)
        }
        _ => panic!("期望 DataFusion 结果集"),
    }
}

async fn exec(router: &PksSqlRouter, sql: &str) -> RouteResult {
    scope_principal(Some(super_admin()), async { router.execute(sql).await })
        .await
        .unwrap_or_else(|e| panic!("执行失败 `{sql}`: {e}"))
}

#[tokio::test]
async fn sequence_nextval_increments_by_one() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE SEQUENCE s1").await;

    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s1')").await), 1);
    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s1')").await), 2);
    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s1')").await), 3);
}

#[tokio::test]
async fn sequence_custom_start_and_increment() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 选项顺序按 PostgreSQL 语法（sqlparser 依此解析）：INCREMENT BY 在 START WITH 之前
    exec(&router, "CREATE SEQUENCE s2 INCREMENT BY 5 START WITH 10").await;

    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s2')").await), 10);
    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s2')").await), 15);
    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s2')").await), 20);
}

#[tokio::test]
async fn sequence_currval_reflects_last_nextval() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE SEQUENCE s3 START 100").await;

    // 未取过 nextval 就调 currval 应报错（不静默返回 0）
    let before = scope_principal(Some(super_admin()), async {
        router.execute("SELECT currval('s3')").await
    })
    .await;
    assert!(before.is_err(), "未取过 nextval 时 currval 必须报错");

    assert_eq!(first_i64(&exec(&router, "SELECT nextval('s3')").await), 100);
    assert_eq!(first_i64(&exec(&router, "SELECT currval('s3')").await), 100);
}

#[tokio::test]
async fn sequence_drop_and_duplicate_errors() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE SEQUENCE s4").await;

    // 重名创建应报错
    let dup = scope_principal(Some(super_admin()), async {
        router.execute("CREATE SEQUENCE s4").await
    })
    .await;
    assert!(dup.is_err(), "重复 CREATE SEQUENCE 必须报错");

    // 删除后再用应报错（序列已不存在）
    exec(&router, "DROP SEQUENCE s4").await;
    let gone = scope_principal(Some(super_admin()), async {
        router.execute("SELECT nextval('s4')").await
    })
    .await;
    assert!(gone.is_err(), "DROP 后 nextval 必须报错");

    // 不存在的序列 DROP 应报错；IF EXISTS 应幂等通过
    let noexist = scope_principal(Some(super_admin()), async {
        router.execute("DROP SEQUENCE s4").await
    })
    .await;
    assert!(noexist.is_err(), "DROP 不存在的序列必须报错");
    let ifexists = scope_principal(Some(super_admin()), async {
        router.execute("DROP SEQUENCE IF EXISTS s4").await
    })
    .await;
    assert!(ifexists.is_ok(), "DROP SEQUENCE IF EXISTS 应幂等通过");
}
