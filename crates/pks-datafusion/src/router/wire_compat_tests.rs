//! plan64 收尾批测试：验证修正后落地的三个真缺口——
//! ① SQL 文本级 PREPARE/EXECUTE/DEALLOCATE（会话级注册表）
//! ② LISTEN/NOTIFY/UNLISTEN（挂 ObserverSystem 订阅线，SSE 出口复用）
//! ③ pg_advisory_lock 族 UDF（进程级锁表，PG 函数名/键形态）

#![cfg(test)]

use crate::engine::PksDb;
use crate::protocol::DsqpResponse;
use crate::router::{PksSqlRouter, RouteResult, RouterError};
use std::sync::Arc;

use pks_auth::principal_context;
use pks_auth::Principal;

async fn exec(router: &PksSqlRouter, sql: &str) -> Result<RouteResult, RouterError> {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("wire-compat")),
        None,
        router.execute(sql),
    )
    .await
}

async fn exec_rows(router: &PksSqlRouter, sql: &str) -> Vec<serde_json::Value> {
    principal_context::scope_with_auth(
        Some(Principal::super_admin("wire-compat")),
        None,
        router.execute_rows(sql),
    )
    .await
    .expect("exec_rows")
}

/// ① PREPARE/EXECUTE/DEALLOCATE 全周期
#[tokio::test]
async fn sql_prepare_execute_deallocate_lifecycle() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));
    exec(&router, "CREATE TABLE t_p (a INT PRIMARY KEY, b TEXT)")
        .await
        .expect("create");
    exec(&router, "INSERT INTO t_p (a, b) VALUES (1, 'x')")
        .await
        .expect("seed");

    // PREPARE 零参形态 → EXECUTE 出数据
    exec(&router, "PREPARE get1 AS SELECT a, b FROM t_p WHERE a = 1")
        .await
        .expect("prepare");
    let rows = exec_rows(&router, "EXECUTE get1").await;
    assert_eq!(rows.len(), 1, "EXECUTE 必须重放注册语句");
    assert_eq!(rows[0].get("a").and_then(|v| v.as_i64()), Some(1));

    // 未注册名 → 诚实报错
    let err = exec(&router, "EXECUTE no_such_stmt").await;
    assert!(err.is_err(), "EXECUTE 未注册名必须报错");

    // DEALLOCATE 后 EXECUTE 报错
    exec(&router, "DEALLOCATE get1").await.expect("deallocate");
    assert!(exec(&router, "EXECUTE get1").await.is_err());

    // 带占位符 PREPARE → 挂账④：现在支持参数代入
    exec(&router, "PREPARE p2 AS SELECT * FROM t_p WHERE a = $1")
        .await
        .expect("prepare with placeholder");
    let rows = exec_rows(&router, "EXECUTE p2(1)").await;
    assert_eq!(rows.len(), 1, "EXECUTE 带参必须代入占位符");
    assert_eq!(rows[0].get("a").and_then(|v| v.as_i64()), Some(1));
    // 参数不足 → 诚实报错
    assert!(
        exec(&router, "EXECUTE p2").await.is_err(),
        "占位语句无参 EXECUTE 必须报错"
    );
    // 字符串参数（引号转义路径）
    exec(&router, "PREPARE p3 AS SELECT * FROM t_p WHERE b = $1")
        .await
        .expect("prepare str");
    let rows = exec_rows(&router, "EXECUTE p3('x')").await;
    assert_eq!(rows.len(), 1, "字符串参数代入");
}

/// 挂账①：事务内 NOTIFY 随 COMMIT 投递、ROLLBACK 丢弃（PG 语义）
#[tokio::test]
async fn notify_transactional_semantics() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    let out = exec(&router, "LISTEN ch1").await.expect("listen");
    let RouteResult::Dsqp(resp) = &out else { panic!() };
    let sub_id = resp.data[0]
        .get("subscription_id")
        .and_then(|v| v.as_u64())
        .expect("subscription_id");

    // 事务内 NOTIFY → 提交前不投
    exec(&router, "BEGIN").await.expect("begin");
    exec(&router, "NOTIFY ch1, 'committed'").await.expect("notify in txn");
    assert_eq!(
        db.executor.observers.drain_push_events(sub_id).len(),
        0,
        "事务内 NOTIFY 不得在提交前投递"
    );
    exec(&router, "COMMIT").await.expect("commit");
    let events = db.executor.observers.drain_push_events(sub_id);
    assert_eq!(events.len(), 1, "COMMIT 后必须投递缓冲的 NOTIFY");
    assert_eq!(
        events[0].data.get("payload").and_then(|v| v.as_str()),
        Some("committed")
    );

    // ROLLBACK 丢弃
    exec(&router, "BEGIN").await.expect("begin2");
    exec(&router, "NOTIFY ch1, 'rolled-back'").await.expect("notify2");
    exec(&router, "ROLLBACK").await.expect("rollback");
    assert_eq!(
        db.executor.observers.drain_push_events(sub_id).len(),
        0,
        "ROLLBACK 后缓冲的 NOTIFY 必须丢弃"
    );
}

/// 挂账②：跨主体锁争用（他人已持 → try 失败；仅持有者可释放）
#[tokio::test]
async fn advisory_lock_cross_owner_contention() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 主体 A（wire-compat）持锁
    let r = exec_rows(&router, "SELECT pg_try_advisory_lock(99) AS ok").await;
    assert_eq!(r[0].get("ok").and_then(|v| v.as_i64()), Some(1));

    // 主体 B（另一身份）try 同锁 → 争用失败
    let rows_b = principal_context::scope_with_auth(
        Some(Principal::super_admin("other-user")),
        None,
        router.execute_rows("SELECT pg_try_advisory_lock(99) AS ok"),
    )
    .await
    .expect("exec as B");
    assert_eq!(
        rows_b[0].get("ok").and_then(|v| v.as_i64()),
        Some(0),
        "他人已持锁时 try 必须失败（跨主体争用）"
    );
    // 主体 B 释放他人的锁 → 拒绝
    let rows_b = principal_context::scope_with_auth(
        Some(Principal::super_admin("other-user")),
        None,
        router.execute_rows("SELECT pg_advisory_unlock(99) AS ok"),
    )
    .await
    .expect("unlock as B");
    assert_eq!(
        rows_b[0].get("ok").and_then(|v| v.as_i64()),
        Some(0),
        "非持有者释放必须失败"
    );
    // 原主体释放成功
    let r = exec_rows(&router, "SELECT pg_advisory_unlock(99) AS ok").await;
    assert_eq!(r[0].get("ok").and_then(|v| v.as_i64()), Some(1));
}

/// ② LISTEN/NOTIFY 语义：NOTIFY 的事件到达 LISTEN 的 push 队列
#[tokio::test]
async fn sql_listen_notify_delivers_events() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // LISTEN 返回 subscription_id
    let out = exec(&router, "LISTEN my_channel").await.expect("listen");
    let RouteResult::Dsqp(resp) = &out else {
        panic!("LISTEN 必须走 DSQP 出口");
    };
    let sub_id = resp.data[0]
        .get("subscription_id")
        .and_then(|v| v.as_u64())
        .expect("subscription_id");

    // 另一会话 NOTIFY（router 相同实例即可——通道语义是进程级）
    exec(&router, "NOTIFY my_channel, 'hello-payload'")
        .await
        .expect("notify");

    // push 队列收到事件，payload 在 data.payload
    let events = db.executor.observers.drain_push_events(sub_id);
    assert_eq!(events.len(), 1, "NOTIFY 后 LISTEN 队列应有 1 事件");
    assert_eq!(
        events[0].data.get("payload").and_then(|v| v.as_str()),
        Some("hello-payload"),
        "payload 必须随事件携带"
    );

    // UNLISTEN 后队列清理
    exec(&router, "UNLISTEN my_channel").await.expect("unlisten");
    assert_eq!(
        db.executor.observers.has_push_events(sub_id),
        0,
        "UNLISTEN 后 push 队列应移除"
    );
}

/// ③ pg_advisory_lock 族：锁互斥语义（进程级）
#[tokio::test]
async fn pg_advisory_lock_family_semantics() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    let router = PksSqlRouter::new(Arc::clone(&db));

    // 单键形态：首次获取成功
    let r = exec_rows(&router, "SELECT pg_advisory_lock(42) AS ok").await;
    assert_eq!(r[0].get("ok").and_then(|v| v.as_i64()), Some(1));
    // 同锁幂等成功（PG 同会话语义）
    let r = exec_rows(&router, "SELECT pg_try_advisory_lock(42) AS ok").await;
    assert_eq!(r[0].get("ok").and_then(|v| v.as_i64()), Some(1));
    // is_locked 探测
    let r = exec_rows(&router, "SELECT pg_advisory_is_locked(42) AS locked").await;
    assert_eq!(r[0].get("locked").and_then(|v| v.as_i64()), Some(1));
    // 释放后再 try 成功
    exec_rows(&router, "SELECT pg_advisory_unlock(42) AS ok").await;
    let r = exec_rows(&router, "SELECT pg_advisory_is_locked(42) AS locked").await;
    assert_eq!(r[0].get("locked").and_then(|v| v.as_i64()), Some(0));
    // 双键形态
    let r = exec_rows(
        &router,
        "SELECT pg_try_advisory_lock(1, 2) AS ok, pg_advisory_unlock(1, 2) AS released",
    )
    .await;
    assert_eq!(r[0].get("ok").and_then(|v| v.as_i64()), Some(1));
    assert_eq!(r[0].get("released").and_then(|v| v.as_i64()), Some(1));
}
