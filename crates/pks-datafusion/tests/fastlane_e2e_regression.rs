//! plan53 §2.2 快车道端到端（2026-10-08）：router 层真实事务并发。
//!
//! 契约（与锁层单测 table_lock_fastlane_tests、executor 层接线测试
//! update_delete_fastlane_tests 互补——那测锁原语与 execute_* 接线，这测
//! SQL 全链路）：
//! 1. T1 持表写锁（INSERT/UPDATE key=1）未提交时，T2（**独立会话、独立
//!    事务**）写同表不同 key 不再被表锁阻塞（快车道命中，限时内完成）；
//! 2. T1/T2 提交后各自写落库（快车道不丢写）。
//!
//! ⚠️ 会话纪律（2026-10-08 修正，防假阳性）：live txn id 挂在 **router
//! 实例**的 `active_txn_id` 上（route.rs），同 router 的后续语句被自动注入
//! 同一事务 id——同一 router 的"并发"语句走**重入短路**（holds_write_lock
//! 直返，不过锁仲裁）。测快车道必须**双 router 共享同一 PksDb**（独立会话、
//! 独立事务 id），否则测的是重入而非快车道。
//! 历史教训：初版单 router 复用，T2 实为同事务重入，0.04s 是重入耗时，
//! 对快车道契约零证据（本文件改写并双会话化后才是有效证据）。
//!
//! 事务控制走 router 路径（plugin 无状态拒绝事务——设计如此）。
//! harness 同 savepoint_tests（PksSqlRouter + scope_with_auth async 版）。

use pks_auth::{Principal, scope_with_auth};
use pks_datafusion::PksSqlRouter;
use pks_engine::PksDb;
use std::sync::Arc;
use std::time::Duration;

/// 双 router 共享同一 db：两个独立"会话"（各自 active_txn_id），底层
/// 执行器/锁表单例共享——快车道仲裁的真实场地。
fn two_sessions() -> (Arc<PksSqlRouter>, Arc<PksSqlRouter>) {
    let db = Arc::new(PksDb::open_memory().expect("memory db"));
    (
        Arc::new(PksSqlRouter::new(Arc::clone(&db))),
        Arc::new(PksSqlRouter::new(Arc::clone(&db))),
    )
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
    let (r1, r2) = two_sessions();
    run(&r1, "CREATE TABLE t_fl (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    // T1（会话 1）：BEGIN + insert key=1（持久持表写锁到 COMMIT）
    run(&r1, "BEGIN").await.expect("begin");
    run(&r1, "INSERT INTO t_fl (id, v) VALUES (1, 10)")
        .await
        .expect("t1 insert");
    // T2（会话 2，独立事务）：insert 同表不同 key=2。
    // 旧语义：表锁排队 → 阻塞到 T1 提交（或 5s 超时）。
    // 快车道：key 无交集 → 立即成功。
    let r2c = Arc::clone(&r2);
    let started = std::time::Instant::now();
    let t2 = tokio::spawn(async move {
        run(&r2c, "BEGIN").await?;
        let ins = run(&r2c, "INSERT INTO t_fl (id, v) VALUES (2, 20)").await?;
        run(&r2c, "COMMIT").await?;
        Ok::<String, String>(ins)
    })
    .await
    .expect("t2 task join");
    t2.expect("t2 独立事务 insert 应成功（快车道不排队）");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "T2 应即时完成（快车道），实测 {elapsed:?}"
    );
    run(&r1, "COMMIT").await.expect("t1 commit");
    let rows = run(&r1, "SELECT id FROM t_fl ORDER BY id")
        .await
        .expect("final");
    assert!(
        rows.contains('1') && rows.contains('2'),
        "两事务各自行最终落库：{rows}"
    );
}

#[tokio::test]
async fn fastlane_update_delete_disjoint_keys_concurrent() {
    let (r1, r2) = two_sessions();
    run(&r1, "CREATE TABLE t_fud (id INT PRIMARY KEY, v INT)")
        .await
        .expect("create");
    for id in 1..=3 {
        run(&r1, &format!("INSERT INTO t_fud (id, v) VALUES ({id}, {})", id * 10))
            .await
            .expect("seed");
    }
    // T1（会话 1）：BEGIN + UPDATE id=1（写集 {1}，持锁到 COMMIT）
    run(&r1, "BEGIN").await.expect("begin");
    run(&r1, "UPDATE t_fud SET v=11 WHERE id=1")
        .await
        .expect("t1 update");
    // T2（会话 2，独立事务）：UPDATE id=2 + DELETE id=3——均与 {1} 无交集
    // → 快车道命中，不等 T1 提交。
    let r2c = Arc::clone(&r2);
    let started = std::time::Instant::now();
    let t2 = tokio::spawn(async move {
        run(&r2c, "BEGIN").await?;
        run(&r2c, "UPDATE t_fud SET v=22 WHERE id=2").await?;
        run(&r2c, "DELETE FROM t_fud WHERE id=3").await?;
        run(&r2c, "COMMIT").await?;
        Ok::<(), String>(())
    })
    .await
    .expect("t2 task join");
    t2.expect("t2 独立事务 UPDATE/DELETE 应成功（快车道不排队）");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(4),
        "T2 应即时完成（快车道），实测 {elapsed:?}"
    );
    run(&r1, "COMMIT").await.expect("t1 commit");
    let v1 = run(&r1, "SELECT v FROM t_fud WHERE id=1")
        .await
        .expect("v1");
    assert!(v1.contains("11"), "T1 的更新落库：{v1}");
    let v2 = run(&r1, "SELECT v FROM t_fud WHERE id=2")
        .await
        .expect("v2");
    assert!(v2.contains("22"), "T2 的更新落库：{v2}");
    let cnt = run(&r1, "SELECT count(*) FROM t_fud").await.expect("count");
    assert!(cnt.contains('2'), "DELETE id=3 后共 2 行：{cnt}");
}
