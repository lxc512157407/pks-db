//! plan53 §2.2 快车道端到端（2026-10-08）：router 层真实事务并发。
//!
//! 契约（与锁层单测 table_lock_fastlane_tests 互补——那测锁原语，这测
//! acquire_write_lock_keys 接线后的真实 insert 事务路径）：
//! 1. T1 持表写锁（insert key=1）未提交时，T2 insert 同表不同 key=2
//!    **不再被表锁阻塞**（快车道命中，限时内完成）；
//! 2. T1 提交后两行各自落库（快车道不丢写）。
//!
//! 事务控制走 router 路径（plugin 无状态拒绝事务——设计如此）。
//! harness 同 savepoint_tests（PksSqlRouter + scope_principal async 版）。

use pks_auth::{Principal, scope_with_auth};
use pks_datafusion::PksSqlRouter;
use pks_engine::PksDb;
use std::sync::Arc;
use std::time::Duration;

fn router() -> Arc<PksSqlRouter> {
    let db = PksDb::open_memory().expect("memory db");
    Arc::new(PksSqlRouter::new(std::sync::Arc::new(db)))
}

async fn run(r: &PksSqlRouter, sql: &str) -> Result<String, String> {
    scope_with_auth(Some(Principal::super_admin("fastlane-e2e")), None, async {
        r.execute(sql)
            .await
            .map(|resp| format!("{resp:?}"))
            .map_err(|e| e.to_string())
    })
    .await
}

#[tokio::test]
async fn fastlane_insert_disjoint_keys_concurrent() {
    let r = router();
    run(&r, "CREATE TABLE t_fl (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    // T1：BEGIN + insert key=1（持久持表写锁到 COMMIT）
    run(&r, "BEGIN").await.expect("begin");
    run(&r, "INSERT INTO t_fl (id, v) VALUES (1, 10)")
        .await
        .expect("t1 insert");
    // T2（并发任务）：insert 同表不同 key=2。
    // 旧语义：表锁排队 → 阻塞到 T1 提交（或 5s 超时）。
    // 快车道：key 无交集 → 立即成功。
    let r2 = Arc::clone(&r);
    let started = std::time::Instant::now();
    let t2 = tokio::spawn(async move { run(&r2, "INSERT INTO t_fl (id, v) VALUES (2, 20)").await })
        .await
        .expect("t2 task join");
    t2.expect("t2 insert 应成功（快车道不排队）");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "T2 应即时完成（快车道），实测 {elapsed:?}"
    );
    run(&r, "COMMIT").await.expect("t1 commit");
    let rows = run(&r, "SELECT id FROM t_fl ORDER BY id")
        .await
        .expect("final");
    assert!(
        rows.contains('1') && rows.contains('2'),
        "两事务各自行最终落库：{rows}"
    );
}
