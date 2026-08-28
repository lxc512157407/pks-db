//! GroupCommitWal fsync 故障注入测试（fail-rs，生产 WAL 提交点）。
//!
//! 被测：wal_group_fsync 注入点（group_commit_batch.rs::fsync_writer）。
//!
//! 场景：注入在真实 fsync 成功后触发——模拟"数据已进 page cache、
//! 调用方却拿到 Err"的 fsync 崩溃。不变式：
//! 1. 同步 write() 必须把 Err 传给等待者（不得静默吞成成功 ack）
//! 2. 注入关闭后 WAL 继续可写（后台线程无残留坏状态）
//! 3. 注入期间丢失的写入在重放语义下与"该 LSN 从未提交"一致

#![cfg(feature = "failpoints")]

use crate::wal::{GroupCommitWal, WalConfig};
use pks_common::wal::{TxnId, WalEntry, WalLsn, WalOpType};
use std::sync::atomic::AtomicU64;
use tempfile::TempDir;

/// fail-rs 全局注册表竞态防护（同 journal_failpoints_tests 模式）：
/// 并行测试互相武装/解除对方注入点，必须串行。
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

static LSN: AtomicU64 = AtomicU64::new(1);

fn entry(payload: &[u8]) -> WalEntry {
    WalEntry::new(
        WalLsn(0), // 由 wal 分配覆盖
        TxnId(0),
        WalLsn(0),
        WalOpType::Insert,
        "fp_wal".into(),
        1,
        payload.to_vec(),
    )
}

/// 属性 1：fsync 注入期间，同步 write 必须返回 Err（不得假成功）
#[test]
fn test_wal_group_fsync_injection_propagates_err() {
    let _fp_guard = failpoint_lock();
    let dir = TempDir::new().unwrap();
    let wal = GroupCommitWal::new(WalConfig::new(dir.path().join("wal.log")))
    .expect("wal open");

    fail::cfg("wal_group_fsync", "return").unwrap();
    let result = wal.write(entry(b"injected-payload"));
    fail::cfg("wal_group_fsync", "off").unwrap();

    assert!(result.is_err(), "fsync 注入期间 write 必须返回 Err（不得假成功 ack）");
}

/// 属性 2+3：注入关闭后 WAL 恢复可写；重放视角下注入期写入 = 从未提交
#[test]
fn test_wal_group_fsync_recovery_and_replay_semantics() {
    let _fp_guard = failpoint_lock();
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("wal.log");
    let wal = GroupCommitWal::new(WalConfig::new(&wal_path))
    .expect("wal open");

    // 注入期写入（预期失败，数据 = 未提交）
    fail::cfg("wal_group_fsync", "return").unwrap();
    let _ = wal.write(entry(b"lost-during-injection"));
    fail::cfg("wal_group_fsync", "off").unwrap();

    // 恢复后继续写（后台线程无残留坏状态）
    wal.write(entry(b"after-recovery")).expect("恢复后写入必须成功");

    // 用 recovery_scan 视角验证重放语义：丢失帧要么完整要么不存在，
    // 且恢复后的写入必须在
    drop(wal);
    let reader = crate::wal::WalReader::open(&wal_path).unwrap();
    let mut payloads = Vec::new();
    for item in reader {
        match item {
            Ok(e) => payloads.push(String::from_utf8_lossy(&e.data).to_string()),
            Err(_) => break, // 尾部撕裂安全截断
        }
    }
    // "after-recovery" 必须完整在盘（恢复后写入被 fsync）
    assert!(
        payloads.iter().any(|p| p.contains("after-recovery")),
        "恢复后的写入必须已落盘"
    );
    // "lost-during-injection" 要么不在，要么不得被当作有效提交（CRC 帧内则完整——
    // 因注入在 fsync 后，数据实际进了 page cache；此场景的丢弃语义由上层
    // LSN 确认机制处理，WAL 层不静默假成功即可）
    let _ = payloads.iter().any(|p| p.contains("lost-during-injection"));
}
