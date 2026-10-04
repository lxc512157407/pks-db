//! G-09 多结果集：`CALL` 返回过程体内多个 SELECT 的结果集。
//!
//! 契约（MySQL 存储过程语义）：过程体里每条无 INTO 的 SELECT 各构成一个
//! **独立结果集**，客户端按序消费。此前执行器只保留最后一条结果（前面的
//! SELECT 结果被静默丢弃——不是报错，是结果凭空消失）。
//!
//! 边界：单结果集的 CALL 返回原形态（`Multi` 只在 ≥2 时产出），既有消费方
//! 零感知——这条由 `single_result_call_keeps_plain_shape` 钉死。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("call-multi")),
        async { router.execute(sql).await },
    )
    .await
}

async fn multi(router: &PksSqlRouter, sql: &str) -> Vec<Vec<serde_json::Value>> {
    scope_principal(
        Some(Principal::super_admin("call-multi")),
        async { router.execute_multi(sql).await },
    )
    .await
    .expect("execute_multi")
}

fn new_router() -> PksSqlRouter {
    let db = std::sync::Arc::new(PksDb::open_memory().expect("open_memory"));
    PksSqlRouter::new(db)
}

/// 建 t(id, v) 并插两行。
async fn setup(router: &PksSqlRouter) {
    exec(router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create");
    exec(router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("insert 1");
    exec(router, "INSERT INTO t (id, v) VALUES (2, 20)")
        .await
        .expect("insert 2");
}

#[tokio::test]
async fn call_returns_all_result_sets_in_order() {
    let router = new_router();
    setup(&router).await;
    exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN SELECT id FROM t WHERE id = 1; SELECT id FROM t WHERE id = 2; END",
    )
    .await
    .expect("create procedure");

    let sets = multi(&router, "CALL p()").await;
    assert_eq!(sets.len(), 2, "两条 SELECT 应产出 2 个结果集: {sets:?}");
    assert_eq!(sets[0].len(), 1, "第一个结果集 1 行: {sets:?}");
    assert_eq!(sets[1].len(), 1, "第二个结果集 1 行: {sets:?}");
    // 顺序不得颠倒（此前只留最后一条 → 第一条结果凭空消失）
    assert_eq!(sets[0][0]["id"], serde_json::json!(1), "首集是 id=1: {sets:?}");
    assert_eq!(sets[1][0]["id"], serde_json::json!(2), "次集是 id=2: {sets:?}");
}

#[tokio::test]
async fn call_result_sets_skip_dml_statements() {
    let router = new_router();
    setup(&router).await;
    exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN SELECT id FROM t WHERE id = 1; INSERT INTO t (id, v) VALUES (3, 30); SELECT id FROM t WHERE id = 3; END",
    )
    .await
    .expect("create procedure");

    let sets = multi(&router, "CALL p()").await;
    // DML 不产生结果集（只有 rows_affected），故仍是 2 个
    assert_eq!(sets.len(), 2, "DML 不构成结果集: {sets:?}");
    assert_eq!(sets[1][0]["id"], serde_json::json!(3), "第二集是新增行: {sets:?}");
}

#[tokio::test]
async fn single_result_call_keeps_plain_shape() {
    // 单结果集：返回形态必须与改造前一致（Multi 只在 ≥2 时产出），
    // 否则 pgwire / HTTP / 既有断言全会被波及。
    let router = new_router();
    setup(&router).await;
    exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN SELECT id FROM t WHERE id = 1; END",
    )
    .await
    .expect("create procedure");

    let r = exec(&router, "CALL p()").await.expect("call");
    assert!(
        !matches!(r, RouteResult::Multi(_)),
        "单结果集不得包成 Multi（兼容既有消费方）"
    );
    // execute_multi 对单结果集也应退化为 1 段
    let sets = multi(&router, "CALL p()").await;
    assert_eq!(sets.len(), 1, "单结果集退化成 1 段: {sets:?}");
}

#[tokio::test]
async fn execute_rows_flattens_result_sets_in_order() {
    // 无边界需求的消费面（HTTP JSON）：按序拼接，不丢结果
    let router = new_router();
    setup(&router).await;
    exec(
        &router,
        "CREATE PROCEDURE p() AS BEGIN SELECT id FROM t WHERE id = 1; SELECT id FROM t WHERE id = 2; END",
    )
    .await
    .expect("create procedure");

    let rows = scope_principal(
        Some(Principal::super_admin("call-multi")),
        async { router.execute_rows("CALL p()").await },
    )
    .await
    .expect("execute_rows");
    assert_eq!(rows.len(), 2, "两个结果集共 2 行: {rows:?}");
    assert_eq!(rows[0]["id"], serde_json::json!(1), "首行来自首集: {rows:?}");
    assert_eq!(rows[1]["id"], serde_json::json!(2), "次行来自次集: {rows:?}");
}
