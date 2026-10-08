//! plan53 §2.2 快车道动工前的锁语义契约固化（2026-10-08）。
//!
//! 快车道（写集无交集跳过表锁排队）会改写 `try_write_for` 的部分行为——
//! 本文件把**现状语义**逐条钉死为回归契约：快车道落地后这些测试要么原样
//! 绿（语义保留），要么**显式修订并注明快车道带来的语义变化**，禁止静默
//! 漂移（TxnTableLock"保留勿动"纪律的行为面落实）。
//!
//! 基线测试在 table_lock.rs `mod tests`（7 项：读写不互阻/自跳过/共享读/
//! autocommit/写写互斥/跨线程释放）；本文件补契约边角：
//! 1. 同事务重入写=超时（现状：不区分持有人——快车道若引入重入计数，
//!    须同步修订本测试并记录）；
//! 2. 写锁超时返回 LockTimeout（不 panic、不部分占用）；
//! 3. guard drop 后立即可再获取（RAII 释放及时性）；
//! 4. 自动提交写与事务写互斥（两类持有人互斥面）。

use crate::table_lock::TxnTableLock;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn reentrant_write_same_txn_times_out() {
    // 现状契约：同一事务二次 try_write 会死等自己释放（不支持重入）→ 超时。
    // 🔗 快车道设计约束：若写集预检在锁前完成，同事务两次写同表在应用层
    // 不应发生（workspace 合并）；锁层保持不可重入即正确。
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for(Some("t1"), Duration::from_secs(1))
        .expect("首次获取应成功");
    let w2 = lock.try_write_for(Some("t1"), Duration::from_millis(100));
    assert!(
        w2.is_err(),
        "同事务重入写现状=超时（不可重入锁）；若快车道引入重入，须显式修订本断言"
    );
}

#[test]
fn write_timeout_leaves_lock_free() {
    // 超时路径：失败方不留下任何状态（不部分占用——下一个写者立即可得）
    let lock = Arc::new(TxnTableLock::new());
    let _w1 = lock
        .try_write_for(Some("t1"), Duration::from_secs(1))
        .unwrap();
    let _ = lock.try_write_for(Some("t2"), Duration::from_millis(50)); // 超时
    // t1 释放后 t3 立即可得（t2 的超时未污染状态）
    drop(_w1);
    let w3 = lock.try_write_for(Some("t3"), Duration::from_millis(100));
    assert!(w3.is_ok(), "超时失败方不得污染锁状态");
}

#[test]
fn guard_drop_releases_immediately() {
    // RAII 及时性：guard drop 后新写者无需等待窗口即可获取
    let lock = Arc::new(TxnTableLock::new());
    {
        let _w = lock.try_write_for(Some("t1"), Duration::from_secs(1)).unwrap();
        // 作用域结束即释放
    }
    let w2 = lock.try_write_for(Some("t2"), Duration::from_millis(50));
    assert!(w2.is_ok(), "guard drop 后应立即可再获取（RAII 释放无延迟）");
}

#[test]
fn autocommit_and_txn_writers_mutually_exclusive() {
    // 两类写持有人互斥：事务写持锁时自动提交写超时；反之亦然
    let lock = Arc::new(TxnTableLock::new());
    let _tw = lock
        .try_write_for(Some("t1"), Duration::from_secs(1))
        .unwrap();
    let aw = lock.try_write_for(None, Duration::from_millis(50));
    assert!(aw.is_err(), "事务写持锁期间自动提交写必须等待/超时");
    drop(_tw);
    // 反向：自动提交写持锁时事务写超时
    let _aw = lock.try_write_for(None, Duration::from_secs(1)).unwrap();
    let tw = lock.try_write_for(Some("t2"), Duration::from_millis(50));
    assert!(tw.is_err(), "自动提交写持锁期间事务写必须等待/超时");
}

#[test]
fn mixed_readers_writers_concurrent_reads_ok() {
    // 混合面：事务写 + 自动提交读共存（读写不互阻的跨类型形态）
    let lock = Arc::new(TxnTableLock::new());
    let _tw = lock
        .try_write_for(Some("t1"), Duration::from_secs(1))
        .unwrap();
    let ar = lock.try_read_for(Duration::from_millis(50), None);
    assert!(ar.is_ok(), "自动提交读不被事务写阻塞");
    let tr = lock.try_read_for(Duration::from_millis(50), Some("t2"));
    assert!(tr.is_ok(), "他事务读不被事务写阻塞");
}
