//! TxnJournal WAL 故障注入测试（fail-rs，crate 内嵌——TxnJournal API 为 pub(crate)）。
//!
//! 覆盖两个注入点（2026-08-28 混沌收尾）：
//! 1. `txn_wal_append`：append_frame 唯一写路径——begin/append_undo/
//!    mark_committed/mark_rolled_back 全部经此。
//! 2. `txn_wal_compact`：compact 原子替换入口。
//!
//! 断言核心："失败不残留 + 重试成功 + 重启重放一致"。

#![cfg(feature = "failpoints")]

use super::TxnJournal;
use tempfile::TempDir;

/// fail-rs 的 fail::cfg 是进程级全局注册表：并行测试会互相武装/解除
/// 对方注入点（实证：compact 测试 setup 撞上 append 测试的武装）。
/// 与 journal_failpoints_tests 同款修复——静态互斥锁强制串行。
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 注入点 1：begin_txn 写入失败 → 调用方得 Err + 重启重放无残留未决事务
#[test]
fn test_txn_wal_append_begin_failure() {
    let _fp_guard = failpoint_lock();
    let dir = TempDir::new().unwrap();
    let mut journal = TxnJournal::open(dir.path());
    assert!(journal.enabled());

    fail::cfg("txn_wal_append", "return").unwrap();
    let result = journal.begin_txn("txn-1");
    fail::cfg("txn_wal_append", "off").unwrap();

    assert!(result.is_err(), "注入 append 失败必须返回 Err");

    // 注入关闭后：写成功 + 重启重放一致（失败的 begin 不得残留为未决事务）
    journal.begin_txn("txn-1").expect("begin 恢复");
    journal.mark_committed("txn-1").expect("commit 恢复");
    let size_before = journal.wal_size();

    let reopened = TxnJournal::open(dir.path());
    assert!(
        reopened.pending_undo().is_empty(),
        "失败的 begin 不得残留为未决事务"
    );
    assert_eq!(reopened.wal_size(), size_before, "重放后 WAL 大小应一致");
}

/// 注入点 2：compact 入口失败 → 旧 WAL 完整 + 重试成功
#[test]
fn test_txn_wal_compact_failure_recovers() {
    let _fp_guard = failpoint_lock();
    let dir = TempDir::new().unwrap();
    let mut journal = TxnJournal::open(dir.path());

    // 构造一个已提交事务（Begin + Undo + Commit 三帧）
    journal.begin_txn("txn-a").unwrap();
    journal
        .append_undo("txn-a", "k1".into(), b"old1".to_vec())
        .unwrap();
    journal.mark_committed("txn-a").unwrap();
    let size_before = journal.wal_size();

    fail::cfg("txn_wal_compact", "return").unwrap();
    let result = journal.compact();
    fail::cfg("txn_wal_compact", "off").unwrap();

    assert!(result.is_err(), "注入 compact 失败必须返回 Err");

    // 关键：旧 WAL 完整可读（compact 失败不得动原文件）
    let mut reopened = TxnJournal::open(dir.path());
    assert!(
        reopened.pending_undo().is_empty(),
        "compact 失败不得丢失 commit 记录"
    );
    assert_eq!(reopened.wal_size(), size_before);

    // 重试 compact 成功且大小不增（纯整理）
    reopened.compact().expect("compact 重试成功");
    assert!(reopened.wal_size() <= size_before, "compact 后大小不得增长");
}

/// 组合：append+compact 双注入连续失败 → 全关后完全可用
#[test]
fn test_txn_wal_combined_failures_then_full_recovery() {
    let _fp_guard = failpoint_lock();
    let dir = TempDir::new().unwrap();
    let mut journal = TxnJournal::open(dir.path());

    fail::cfg("txn_wal_append", "return").unwrap();
    fail::cfg("txn_wal_compact", "return").unwrap();
    let _ = journal.begin_txn("x");
    let _ = journal.compact();
    fail::cfg("txn_wal_append", "off").unwrap();
    fail::cfg("txn_wal_compact", "off").unwrap();

    journal.begin_txn("x").unwrap();
    journal.append_undo("x", "k".into(), b"v".to_vec()).unwrap();
    journal.mark_committed("x").unwrap();

    let reopened = TxnJournal::open(dir.path());
    assert!(reopened.pending_undo().is_empty(), "最终无未决事务");
}
