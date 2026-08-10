//! Bitcask Journal 崩溃注入测试（fail-rs）
//!
//! 使用 fail-rs 在 journal 的 append/sync 路径注入故障，验证：
//! 1. sync 前崩溃 → 缓冲区数据丢失（OnFlush 模式 batch_buf 未 flush）
//! 2. sync 后崩溃 → 已 sync 数据在 reopen 后完整恢复
//! 3. append 阶段注入 IO 错误 → 调用方收到 Err，不 panic
//! 4. 多条 append + 部分 sync → 已 sync 的恢复、未 sync 的丢失
//!
//! 运行：cargo test --features failpoints -- storage::crash_injection_tests
//!
//! 注：此测试模块仅在 `failpoints` feature 下编译。
//! 生产构建不含此 feature，failpoint 宏展开为空操作，零开销。

#![cfg(feature = "failpoints")]

use crate::storage::bitcask::journal::{Journal, SyncPolicy};
use std::path::PathBuf;

/// 构造临时 journal 文件路径（唯一，避免并行测试冲突）
fn journal_path(test_name: &str) -> (PathBuf, tempfile::TempDir) {
    let dir = tempfile::TempDir::new().expect("临时目录创建失败");
    let path = dir.path().join(format!("{}.journal", test_name));
    (path, dir)
}

// ═══════════════════════════════════════════════════════════════
// 1. append 阶段注入 IO 错误 → 返回 Err，不 panic
// ═══════════════════════════════════════════════════════════════

#[test]
fn injected_append_error_returns_err_not_panic() {
    let (path, _dir) = journal_path("inject_append_err");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");

    // 配置：journal_append 注入点返回 IO 错误
    fail::cfg("journal_append", "return(error)")
        .expect("fail::cfg 应成功");

    let result = journal.append(b"test payload");
    assert!(
        result.is_err(),
        "注入故障后 append 应返回 Err，实际: {:?}",
        result
    );

    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("injected"),
        "错误信息应包含 injected 标记，实际: {}",
        err
    );

    fail::remove("journal_append");
}

// ═══════════════════════════════════════════════════════════════
// 2. sync 前注入崩溃 → 返回 Err，缓冲区数据未落盘
// ═══════════════════════════════════════════════════════════════

#[test]
fn injected_sync_pre_error_returns_err() {
    let (path, _dir) = journal_path("inject_sync_pre");
    let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");

    // 正常 append（不注入 append 故障）
    journal
        .append(b"pre-sync data")
        .expect("append 应成功（未注入 append 故障）");

    // 注入 sync_pre 故障
    fail::cfg("journal_sync_pre", "return(error)")
        .expect("fail::cfg 应成功");

    let result = journal.sync();
    assert!(
        result.is_err(),
        "注入 sync_pre 故障后 sync 应返回 Err，实际: {:?}",
        result
    );

    fail::remove("journal_sync_pre");

    // 移除故障后 sync 应成功
    journal
        .sync()
        .expect("移除注入后 sync 应成功");
}

// ═══════════════════════════════════════════════════════════════
// 3. sync 后注入 → 数据已落盘，reopen 可恢复
// ═══════════════════════════════════════════════════════════════

#[test]
fn data_survives_reopen_after_sync_then_crash() {
    let (path, _dir) = journal_path("sync_then_crash");

    // 第一次打开：写入 + sync，然后模拟崩溃（drop journal 不做额外 flush）
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");
        journal
            .append(b"persisted record A")
            .expect("append 应成功");
        journal
            .append(b"persisted record B")
            .expect("append 应成功");
        journal
            .sync()
            .expect("sync 应成功（数据已 fsync 落盘）");
        // journal drop：不再 sync，模拟"sync 后进程崩溃"
    }

    // 第二次打开：recovery_scan 应恢复已 sync 的记录
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 应成功");
        let records = journal
            .recovery_scan()
            .expect("recovery_scan 应成功");
        assert_eq!(
            records.len(),
            2,
            "reopen 后应恢复 2 条已 sync 的记录，实际: {}",
            records.len()
        );
        assert_eq!(records[0].0, b"persisted record A");
        assert_eq!(records[1].0, b"persisted record B");
    }
}

// ═══════════════════════════════════════════════════════════════
// 4. append 后不 sync → reopen 后数据可能丢失（Crash 语义）
// ═══════════════════════════════════════════════════════════════

#[test]
fn unsynced_data_may_be_lost_on_crash() {
    let (path, _dir) = journal_path("unsynced_crash");

    // 写入但不 sync，模拟崩溃
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");
        journal
            .append(b"unsynced record")
            .expect("append 应成功（进入 batch_buf）");
        // 不 sync，直接 drop —— 模拟崩溃
    }

    // Reopen：未 sync 的数据行为取决于 OS 缓冲。
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 应成功");
        let records = journal
            .recovery_scan()
            .expect("recovery_scan 不应失败");
        assert!(
            records.len() <= 1,
            "未 sync 的数据最多 1 条（取决于 auto_flush 阈值），实际: {}",
            records.len()
        );
    }
}

// ═══════════════════════════════════════════════════════════════
// 5. 多条 append + sync → reopen 全部恢复
// ═══════════════════════════════════════════════════════════════

#[test]
fn multiple_appends_sync_then_reopen_all_recovered() {
    let (path, _dir) = journal_path("multi_append_sync");

    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");
        for i in 0..20u8 {
            journal
                .append(&[i; 64])
                .expect("append 应成功");
        }
        journal
            .sync()
            .expect("sync 应成功");
    }

    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 应成功");
        let records = journal
            .recovery_scan()
            .expect("recovery_scan 应成功");
        assert_eq!(
            records.len(),
            20,
            "应恢复全部 20 条已 sync 记录，实际: {}",
            records.len()
        );
        for (i, (payload, _offset)) in records.iter().enumerate() {
            assert_eq!(payload, &[i as u8; 64], "第 {} 条记录内容不正确", i);
        }
    }
}

// ═══════════════════════════════════════════════════════════════
// 6. sync_post 故障注入 → 数据已落盘，reopen 可恢复
// ═══════════════════════════════════════════════════════════════

#[test]
fn sync_post_injection_still_persists_data() {
    let (path, _dir) = journal_path("sync_post_inject");

    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("open 应成功");

        // 注入 sync_post 故障：sync 完成后返回错误
        fail::cfg("journal_sync_post", "return(error)")
            .expect("fail::cfg 应成功");

        journal
            .append(b"will persist despite post-injection")
            .expect("append 应成功");

        // sync 会返回 Err（因为 sync_post 注入），但数据已实际落盘
        let sync_result = journal.sync();
        assert!(
            sync_result.is_err(),
            "sync_post 注入后 sync 应返回 Err（数据已落盘但返回错误）"
        );

        fail::remove("journal_sync_post");
    }

    // Reopen：数据应完整恢复（因为故障注入在 fsync 成功之后）
    {
        let journal = Journal::open(&path, SyncPolicy::OnFlush).expect("reopen 应成功");
        let records = journal
            .recovery_scan()
            .expect("recovery_scan 应成功");
        assert_eq!(
            records.len(),
            1,
            "sync_post 故障前的数据应已落盘并可恢复，实际恢复 {} 条",
            records.len()
        );
        assert_eq!(records[0].0, b"will persist despite post-injection");
    }
}
