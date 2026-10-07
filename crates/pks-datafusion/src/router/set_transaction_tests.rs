//! plan61 P1.1：SET TRANSACTION ISOLATION LEVEL 端到端（route 层）。
//!
//! 行为契约（替换原 no-op 收编，2026-10-08）：
//! 1. 合法隔离级 → 落 executor 会话默认态，`execute` 返回 Ok（可继续走
//!    后续语句）；
//! 2. READ UNCOMMITTED / 未知值 → **拒绝**（Err）而非静默接受——静默即
//!    客户端以为生效了（诚实拒绝纪律）；
//! 3. begin 响应回显生效隔离级（客户端确认通道）。

use crate::router::PksSqlRouter;
use pks_engine::PksDb;
use pks_common::backend_utils::IsolationLevel;
use std::sync::Arc;

async fn router() -> PksSqlRouter {
    let db = Arc::new(PksDb::open_memory().expect("open_memory"));
    PksSqlRouter::new(db)
}

#[tokio::test]
async fn set_transaction_isolation_level_lands() {
    let r = router().await;
    // 合法三级全部落态成功
    for kw in ["read committed", "repeatable read", "serializable"] {
        let sql = format!("SET TRANSACTION ISOLATION LEVEL {kw}");
        r.execute(&sql).await.unwrap_or_else(|e| panic!("SET {kw} 应成功: {e}"));
        let got = r.db.executor.current_isolation_level();
        assert_eq!(
            got,
            IsolationLevel::from_sql_keyword(kw).unwrap(),
            "SET {kw} 应落会话态"
        );
    }
}

#[tokio::test]
async fn set_transaction_read_uncommitted_rejected() {
    let r = router().await;
    // 脏读无实现 ⇒ 拒绝（原 no-op 会静默 Ok——那是撒谎）
    let err = r
        .execute("SET TRANSACTION ISOLATION LEVEL READ UNCOMMITTED")
        .await
        .expect_err("READ UNCOMMITTED 必须拒绝（引擎无脏读实现）");
    let msg = err.to_string();
    assert!(
        msg.contains("unsupported isolation level"),
        "拒绝消息应指明隔离级不支持: {msg}"
    );
    // 被拒后会话态保持默认（不接受半吊子写入）
    assert_eq!(
        r.db.executor.current_isolation_level(),
        IsolationLevel::RepeatableRead
    );
}

#[tokio::test]
async fn set_transaction_session_prefix_accepted() {
    let r = router().await;
    // PG/MySQL 惯用 SET SESSION CHARACTERISTICS / SET SESSION TRANSACTION 形态
    r.execute("SET SESSION TRANSACTION ISOLATION LEVEL READ COMMITTED")
        .await
        .expect("SET SESSION TRANSACTION 应成功");
    assert_eq!(
        r.db.executor.current_isolation_level(),
        IsolationLevel::ReadCommitted
    );
}
