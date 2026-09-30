//! savepoint_tests — SAVEPOINT / ROLLBACK TO / RELEASE 经 SQL 路由（缺口 #8，2026-09-30 补齐）。
//!
//! 验证：在活跃事务内，SAVEPOINT 系列语句经 router 正确路由到 executor 的保存点栈，
//! 且 DML 写缓冲挂到事务工作集（ROLLBACK TO 可撤销保存点之后的写，RELEASE 销毁嵌套点）。

#![cfg(test)]
use super::*;
use crate::auth::{Principal, scope_principal};
use std::sync::Arc;

fn super_admin() -> Principal {
    Principal::super_admin("root")
}

#[tokio::test]
async fn savepoint_sql_routes_and_rolls_back_buffered_writes() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_sp (id INTEGER, v INTEGER)")
        .await
        .expect("create table");

    let result = scope_principal(Some(super_admin()), async {
        // 开启跨请求事务：router 经 TxnSessionRegistry 分配 txn_id 并记录到本实例
        router.execute("BEGIN").await.expect("begin");
        // 事务内插入 id=1（缓冲到工作集，不落盘）
        router
            .execute("INSERT INTO t_sp (id, v) VALUES (1, 10)")
            .await
            .expect("insert 1");
        // 建立保存点
        router.execute("SAVEPOINT s1").await.expect("savepoint s1");
        // 保存点之后插入 id=2（缓冲）
        router
            .execute("INSERT INTO t_sp (id, v) VALUES (2, 20)")
            .await
            .expect("insert 2");
        // 回滚到保存点：撤销 id=2 的写
        router
            .execute("ROLLBACK TO SAVEPOINT s1")
            .await
            .expect("rollback to s1");
        // 释放保存点（连同其后嵌套点一并销毁）
        router
            .execute("RELEASE SAVEPOINT s1")
            .await
            .expect("release s1");
        // 提交：仅 id=1 落盘
        router.execute("COMMIT").await
    })
    .await
    .expect("commit");
    let _ = result;

    // 落盘校验：仅逻辑 id=1 存在，逻辑 id=2 已被回滚。
    // ⚠️ 必须比较「逻辑 id 列」而非物理 `row.key`：存储 `row.key` 是自增物理定位
    // （首行恒为 0），**不等于**逻辑 id 列值；此前误用 key 导致断言恒失败。
    let rows = db.storage().scan("t_sp").expect("scan");
    let logical_ids: Vec<i64> = rows
        .iter()
        .filter_map(|r| {
            r.field_names
                .iter()
                .position(|f| f == "id")
                .and_then(|i| r.values.get(i))
                .and_then(compact_value_to_json)
                .and_then(|v| v.as_i64())
        })
        .collect();
    assert!(logical_ids.contains(&1), "id=1 committed: {logical_ids:?}");
    assert!(
        !logical_ids.contains(&2),
        "id=2 rolled back by savepoint: {logical_ids:?}"
    );
}

/// 从存储 `Row` 提取逻辑 `id` 列的值（i64），取不到则返回 None。
fn compact_value_to_json(
    cv: &crate::storage::pks_backend::CompactValue,
) -> Option<serde_json::Value> {
    crate::pks_provider::compact_value_to_json(cv)
}

#[tokio::test]
async fn savepoint_release_destroys_nested_savepoints_via_sql() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    router
        .execute("CREATE TABLE t_sp2 (id INTEGER)")
        .await
        .expect("create table");

    scope_principal(Some(super_admin()), async {
        router.execute("BEGIN").await.expect("begin");
        router
            .execute("INSERT INTO t_sp2 (id) VALUES (1)")
            .await
            .expect("insert 1");
        router.execute("SAVEPOINT a").await.expect("savepoint a");
        router
            .execute("INSERT INTO t_sp2 (id) VALUES (2)")
            .await
            .expect("insert 2");
        router.execute("SAVEPOINT b").await.expect("savepoint b");
        // RELEASE a → b 一并销毁（嵌套在其内）
        router.execute("RELEASE SAVEPOINT a").await.expect("release a");
        // 回滚到 b 应失败（已被销毁）
        let rb = router.execute("ROLLBACK TO SAVEPOINT b").await;
        assert!(rb.is_err(), "savepoint b 已随 RELEASE a 销毁，回滚应失败");
        router.execute("COMMIT").await.expect("commit");
    })
    .await;
}

#[tokio::test]
async fn savepoint_without_active_txn_is_rejected_via_sql() {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    // 无 BEGIN：SAVEPOINT 应被清晰拒绝（fail-closed）
    let r = router.execute("SAVEPOINT orphan").await;
    assert!(r.is_err(), "无活跃事务时 SAVEPOINT 必须被拒绝");
}
