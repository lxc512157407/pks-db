//! G-08 深语义：触发器体的 OLD.<col> / NEW.<col> 引用。
//!
//! 此前只有 INSERT ... VALUES 的 NEW 可用（值从 VALUES 文本里抠），
//! UPDATE/DELETE 的 OLD/NEW **挂账**——根因是执行器不回吐行数据。本模块的
//! 做法是"写执行前先把行读出来"：OLD = 变更前、NEW = 变更后的行，都在 DML
//! 落库前经一条 SELECT 取到（UPDATE 的 NEW 直接让引擎求值新表达式，不在
//! router 里手算），再按行替换触发器体里的引用。
//!
//! 契约：
//! 1. UPDATE 触发器能读到 OLD（变更前）与 NEW（变更后），且两者不同；
//! 2. DELETE 触发器能读到 OLD（被删行），无 NEW；
//! 3. INSERT 触发器 NEW 行为不变（回归）；
//! 4. 拿不到行上下文时**不伪造**——语句级触发，引用原样保留由下游报错。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use serde_json::json;
use std::sync::Arc;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    scope_principal(
        Some(Principal::super_admin("trigger-old-new")),
        async { router.execute(sql).await },
    )
    .await
}

async fn rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    scope_principal(
        Some(Principal::super_admin("trigger-old-new")),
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

/// 建主表 t(id, v) + 审计表 audit(old_v, new_v)，并插一行 (1, 10)。
async fn setup(router: &PksSqlRouter) {
    exec(router, "CREATE TABLE t (id INTEGER, v INTEGER)")
        .await
        .expect("create t");
    exec(router, "CREATE TABLE audit (old_v INTEGER, new_v INTEGER)")
        .await
        .expect("create audit");
    exec(router, "INSERT INTO t (id, v) VALUES (1, 10)")
        .await
        .expect("seed");
}

#[tokio::test]
async fn update_trigger_sees_old_and_new() {
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(
        &router,
        "CREATE TRIGGER trg AFTER UPDATE ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (OLD.v, NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "UPDATE t SET v = 99 WHERE id = 1")
        .await
        .expect("update");

    let got = rows(&router, "SELECT old_v, new_v FROM audit").await;
    assert_eq!(got.len(), 1, "触发器应写 1 行审计: {got:?}");
    assert_eq!(got[0]["old_v"], json!(10), "OLD.v 必须是**变更前**的 10: {got:?}");
    assert_eq!(got[0]["new_v"], json!(99), "NEW.v 必须是**变更后**的 99: {got:?}");
}

#[tokio::test]
async fn update_trigger_new_evaluates_expression_assignment() {
    // NEW 的值由引擎自己求值（SET v = v + 5），router 不手算表达式
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(
        &router,
        "CREATE TRIGGER trg AFTER UPDATE ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (OLD.v, NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "UPDATE t SET v = v + 5 WHERE id = 1")
        .await
        .expect("update");

    let got = rows(&router, "SELECT old_v, new_v FROM audit").await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["old_v"], json!(10), "OLD=10: {got:?}");
    assert_eq!(got[0]["new_v"], json!(15), "NEW 应是表达式求值结果 15: {got:?}");
}

#[tokio::test]
async fn delete_trigger_sees_old_row() {
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(
        &router,
        "CREATE TRIGGER trg AFTER DELETE ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (OLD.v, NULL); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "DELETE FROM t WHERE id = 1").await.expect("delete");

    let got = rows(&router, "SELECT old_v, new_v FROM audit").await;
    assert_eq!(got.len(), 1, "DELETE 触发器应写 1 行: {got:?}");
    assert_eq!(got[0]["old_v"], json!(10), "OLD.v 是被删行的值 10: {got:?}");
    assert_eq!(got[0]["new_v"], serde_json::Value::Null, "DELETE 无 NEW: {got:?}");
}

#[tokio::test]
async fn insert_trigger_new_still_works() {
    // 回归：INSERT 的 NEW 是既有能力，改造不得破坏
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(
        &router,
        "CREATE TRIGGER trg AFTER INSERT ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (NULL, NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "INSERT INTO t (id, v) VALUES (2, 20)")
        .await
        .expect("insert");

    let got = rows(&router, "SELECT old_v, new_v FROM audit").await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["new_v"], json!(20), "NEW.v = 20: {got:?}");
}

#[tokio::test]
async fn before_update_trigger_sees_pre_state() {
    // BEFORE 触发器：OLD 必须仍是变更前的值（写执行前捕获）
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(
        &router,
        "CREATE TRIGGER trg BEFORE UPDATE ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (OLD.v, NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "UPDATE t SET v = 77 WHERE id = 1")
        .await
        .expect("update");

    let got = rows(&router, "SELECT old_v, new_v FROM audit").await;
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0]["old_v"], json!(10), "BEFORE 触发器的 OLD 仍是 10: {got:?}");
    assert_eq!(got[0]["new_v"], json!(77), "BEFORE 触发器的 NEW 已是 77: {got:?}");
}

#[tokio::test]
async fn multi_row_update_fires_per_row() {
    // 两行同批 UPDATE：OLD/NEW 逐行对齐，不得串值
    let (_db, router) = new_pair();
    setup(&router).await;
    exec(&router, "INSERT INTO t (id, v) VALUES (2, 20)")
        .await
        .expect("seed 2");
    exec(
        &router,
        "CREATE TRIGGER trg AFTER UPDATE ON t FOR EACH ROW BEGIN INSERT INTO audit (old_v, new_v) VALUES (OLD.v, NEW.v); END",
    )
    .await
    .expect("create trigger");

    exec(&router, "UPDATE t SET v = v * 2").await.expect("update all");

    let got = rows(&router, "SELECT old_v, new_v FROM audit ORDER BY old_v").await;
    assert_eq!(got.len(), 2, "两行各触发一次: {got:?}");
    let pairs: Vec<(i64, i64)> = got
        .iter()
        .map(|r| (r["old_v"].as_i64().unwrap(), r["new_v"].as_i64().unwrap()))
        .collect();
    assert_eq!(
        pairs,
        vec![(10, 20), (20, 40)],
        "OLD/NEW 必须逐行对齐，不得串值: {got:?}"
    );
}
