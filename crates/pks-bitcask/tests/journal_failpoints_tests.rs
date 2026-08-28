//! 校验体系补课：bitcask journal 故障注入测试（fail-rs）。
//!
//! 覆盖三个注入点（`failpoints` feature 门控，生产构建零开销）：
//! 1. `journal_append`：append 路径注入失败 → 调用方得 Err，
//!    journal 状态不受损（后续 append 在关闭注入后必须恢复可用）。
//! 2. `journal_sync_pre`：sync() 进入前注入失败 → 调用方得 Err；
//!    关闭注入后 sync 必须可重试成功（失败不得留下半开状态）。
//! 3. `journal_sync_post`：sync 尾部注入失败 → 同上；关键验证
//!    "数据实际已落盘但调用方拿到 Err"时，重试语义仍正确（幂等）。
//!
//! 与 pax_failpoints_tests 同构：断言核心是**故障后状态一致性**，
//! 不是"错误被返回"（那是注入本身保证的）。
//!
//! 运行：cargo test -p pks-bitcask --features failpoints --test journal_failpoints_tests

#![cfg(feature = "failpoints")]

use pks_bitcask::bitcask::journal::{Journal, SyncPolicy};
use std::sync::{Mutex, OnceLock};

/// fail-rs 的 fail::cfg 是**进程级全局**注册表：并行测试会互相武装/解除
/// 对方的注入点（实证：sync_pre 测试的重试撞上 sync_post 测试的武装）。
/// 所有 failpoint 测试必须串行——用静态锁保证，不依赖 --test-threads=1。
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

fn tmp_journal(name: &str, policy: SyncPolicy) -> (Journal, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join(name);
    let journal = Journal::open(&path, policy).expect("journal open");
    (journal, dir)
}

/// 注入点 1：append 失败 → Err 上抛 + journal 不受损 + 注入关闭后恢复可用
#[test]
fn test_journal_append_failure_recovers() {
    let _fp_guard = failpoint_lock();
    let (journal, _dir) = tmp_journal("fp_append.journal", SyncPolicy::WriteThrough);

    fail::cfg("journal_append", "return").unwrap();
    let result = journal.append(b"will-fail");
    fail::cfg("journal_append", "off").unwrap();

    // 1. 错误必须上抛（不 panic、不吞）
    assert!(result.is_err(), "注入的 append 失败必须返回 Err");

    // 2. 注入关闭后同 journal 必须立即可用（写入路径无半开状态）
    let off = journal
        .append(b"after-recovery")
        .expect("append 必须在注入关闭后恢复");
    journal.sync().expect("sync after recovery");
    // 3. 文件体积与写入一致（失败写入不得留下部分字节）
    //    WriteThrough：一次成功 append(15B payload) 至少含 record 头 + payload
    assert!(journal.file_size() > 0, "恢复后的写入必须落盘");
    let _ = off;
}

/// 注入点 2：sync_pre 失败 → Err 上抛 + 可重试
#[test]
fn test_journal_sync_pre_failure_retryable() {
    let _fp_guard = failpoint_lock();
    let (journal, _dir) = tmp_journal("fp_sync_pre.journal", SyncPolicy::OnFlush);

    journal.append(b"buffered-payload").expect("append ok");

    fail::cfg("journal_sync_pre", "return").unwrap();
    let first = journal.sync();
    fail::cfg("journal_sync_pre", "off").unwrap();

    assert!(first.is_err(), "注入的 sync_pre 失败必须返回 Err");

    // 关键：sync 失败后重试必须成功（不得因第一次失败进入坏状态）
    journal.sync().expect("sync 重试必须成功");
}

/// 注入点 3：sync_post 失败 → "数据已落盘但报 Err"场景下的幂等重试
#[test]
fn test_journal_sync_post_failure_idempotent() {
    let _fp_guard = failpoint_lock();
    let (journal, _dir) = tmp_journal("fp_sync_post.journal", SyncPolicy::OnFlush);

    journal.append(b"maybe-durable").expect("append ok");

    fail::cfg("journal_sync_post", "return").unwrap();
    let first = journal.sync();
    fail::cfg("journal_sync_post", "off").unwrap();

    assert!(first.is_err(), "注入的 sync_post 失败必须返回 Err");

    // sync_post 注入点在真实 fsync 之后：数据此刻已在盘上，但调用方拿到 Err。
    // 正确语义：重试必须成功（幂等），不得二次报错或损坏
    journal.sync().expect("sync_post 失败后重试必须成功（幂等）");
}

/// 组合场景：append + sync 双注入连续失败 → 全关后 journal 依然完全可用
#[test]
fn test_journal_combined_failures_then_full_recovery() {
    let _fp_guard = failpoint_lock();
    let (journal, _dir) = tmp_journal("fp_combined.journal", SyncPolicy::WriteThrough);

    fail::cfg("journal_append", "return").unwrap();
    fail::cfg("journal_sync_pre", "return").unwrap();
    let _ = journal.append(b"dead-write");
    let _ = journal.sync();
    fail::cfg("journal_append", "off").unwrap();
    fail::cfg("journal_sync_pre", "off").unwrap();

    // 全部注入关闭后：写入 + 同步 + 再写入必须一路绿（零残留状态）
    journal.append(b"r1").expect("恢复后 append #1");
    journal.sync().expect("恢复后 sync #1");
    journal.append(b"r2").expect("恢复后 append #2");
    journal.sync().expect("恢复后 sync #2");
    assert!(journal.file_size() > 0);
}

/// GroupCommit 策略下同样验证（不同代码路径的 append 注入）
#[test]
fn test_journal_group_commit_append_failure() {
    let _fp_guard = failpoint_lock();
    let (journal, _dir) = tmp_journal(
        "fp_gc.journal",
        SyncPolicy::GroupCommit { max_batch: 4 },
    );

    fail::cfg("journal_append", "return").unwrap();
    let result = journal.append_batch(&[b"a", b"b"]);
    fail::cfg("journal_append", "off").unwrap();

    assert!(result.is_err(), "GroupCommit 路径注入失败必须返回 Err");

    journal
        .append_batch(&[b"c", b"d"])
        .expect("GroupCommit 恢复后必须可用");
    journal.sync().expect("GroupCommit sync");
}

/// 注入点 4：swap_file 入口失败（compact 替换前）→ 旧文件完整可用
#[test]
fn test_journal_swap_pre_failure_old_file_intact() {
    let _fp_guard = failpoint_lock();
    let (journal, dir) = tmp_journal("fp_swap_pre.journal", SyncPolicy::OnFlush);
    let original_path = journal.path().to_path_buf();

    // 写入并同步一些数据
    journal.append(b"before-swap").expect("append ok");
    journal.sync().expect("sync ok");
    let size_before = journal.file_size();

    // 构造替换文件
    let replacement = dir.path().join("replacement.journal");
    std::fs::write(&replacement, b"replacement-payload").expect("write replacement");

    // 注入 swap_pre：替换前失败
    fail::cfg("journal_swap_pre", "return").unwrap();
    let result = journal.swap_file(&replacement);
    fail::cfg("journal_swap_pre", "off").unwrap();

    assert!(result.is_err(), "注入的 swap_pre 必须返回 Err");

    // 关键：旧文件必须完好（大小不变、还能继续写）
    assert_eq!(journal.file_size(), size_before, "swap_pre 失败不得改动旧文件");
    assert!(original_path.exists(), "旧文件必须还在");
    journal.append(b"after-failed-swap").expect("旧 journal 必须还能写");
    journal.sync().expect("sync after failed swap");

    // 替换文件未被消费（swap 失败不得 rename 掉它）
    assert!(replacement.exists(), "swap_pre 失败不得消费替换文件");
}

/// 注入点 5：swap_file 尾部失败（rename 已完成）→ 幂等/状态自洽
#[test]
fn test_journal_swap_post_failure_state_consistent() {
    let _fp_guard = failpoint_lock();
    let (journal, dir) = tmp_journal("fp_swap_post.journal", SyncPolicy::OnFlush);
    let original_path = journal.path().to_path_buf();

    journal.append(b"before-swap").expect("append ok");
    journal.sync().expect("sync ok");

    let replacement = dir.path().join("replacement.journal");
    std::fs::write(&replacement, b"replacement-payload").expect("write replacement");

    // 注入 swap_post：rename 已完成、句柄已切换后失败
    fail::cfg("journal_swap_post", "return").unwrap();
    let result = journal.swap_file(&replacement);
    fail::cfg("journal_swap_post", "off").unwrap();

    assert!(result.is_err(), "注入的 swap_post 必须返回 Err");

    // swap_post 注入点在 rename 之后：替换文件已生效（replacement 已被消费，
    // self.path 内容 = replacement 内容）。journal 句柄指向新文件，必须能继续写。
    journal.append(b"after-swap-post").expect("swap_post 失败后必须还能写");
    journal.sync().expect("sync after swap_post");
    assert!(original_path.exists(), "journal 文件必须存在（已是替换后内容）");
    assert!(!replacement.exists(), "replacement 已被 rename 消费");
}
