//! Saga 执行器 WAL 持久化集成测试
//!
//! 迁移自 `src/storage/saga/executor.rs` 内嵌测试（铁律 16：测试代码与正式代码分离）。
//! 覆盖 bincode 二进制 WAL 的写入/恢复往返、saga 完成过滤、二进制格式校验。
//!
//! 注：saga::executor 是私有模块，测试通过 `pks_db::storage::saga` re-export 的
//! `SagaExecutor` / `SagaJournalEntry` public API 访问（铁律 17 方案 1）。

use pks_db::storage::saga::{SagaExecutor, SagaJournalEntry};
use std::path::PathBuf;

/// 构造独立的临时 WAL 路径（带 pid 防并发冲突）
fn temp_wal_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("pks_saga_wal_{}_{}_.log", tag, std::process::id()))
}

/// WAL 写入 + 恢复往返测试（P3.1：保证 bincode 序列化/反序列化一致性）
#[test]
fn saga_wal_roundtrips_write_and_recover() {
    let path = temp_wal_path("test");
    let _ = std::fs::remove_file(&path);

    // 写入 2 条步骤日志
    let entry1 = SagaJournalEntry {
        saga_id: "saga-1".into(),
        step_name: "step1".into(),
        step_index: 0,
        success: true,
        timestamp: 1000,
    };
    let entry2 = SagaJournalEntry {
        saga_id: "saga-1".into(),
        step_name: "step2".into(),
        step_index: 1,
        success: true,
        timestamp: 2000,
    };
    SagaExecutor::write_journal_entry(&path, &entry1).unwrap();
    SagaExecutor::write_journal_entry(&path, &entry2).unwrap();

    // 恢复：应得到 2 条未完成条目
    let recovered = SagaExecutor::recover_incomplete(&path).unwrap();
    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[0].step_name, "step1");
    assert_eq!(recovered[1].step_name, "step2");

    let _ = std::fs::remove_file(&path);
}

/// mark_saga_complete 后，recover 应过滤掉已完成 saga（崩溃恢复正确性）
#[test]
fn saga_wal_complete_filters_recovered_entries() {
    let path = temp_wal_path("complete");
    let _ = std::fs::remove_file(&path);

    let entry = SagaJournalEntry {
        saga_id: "saga-x".into(),
        step_name: "step1".into(),
        step_index: 0,
        success: true,
        timestamp: 100,
    };
    SagaExecutor::write_journal_entry(&path, &entry).unwrap();
    SagaExecutor::mark_saga_complete(&path, "saga-x").unwrap();

    // 恢复：saga-x 已完成，应返回空
    let recovered = SagaExecutor::recover_incomplete(&path).unwrap();
    assert!(recovered.is_empty(), "已完成 saga 不应出现在恢复列表");

    let _ = std::fs::remove_file(&path);
}

/// WAL 文件必须是二进制格式（铁律 1：操作层禁止 JSON 文本序列化）
#[test]
fn saga_wal_uses_binary_format_not_json() {
    let path = temp_wal_path("binary");
    let _ = std::fs::remove_file(&path);

    let entry = SagaJournalEntry {
        saga_id: "saga-b".into(),
        step_name: "step1".into(),
        step_index: 0,
        success: true,
        timestamp: 42,
    };
    SagaExecutor::write_journal_entry(&path, &entry).unwrap();

    let raw = std::fs::read(&path).unwrap();
    // 二进制 WAL：前 4 字节是长度前缀（bincode 记录长度）
    let len = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
    assert!(len > 0 && (len as usize + 4) <= raw.len());
    // 不应以 JSON 文本开头（'{' 或 '['）
    assert_ne!(raw[4], b'{', "WAL 不应是 JSON 格式");
    assert_ne!(raw[4], b'[', "WAL 不应是 JSON 格式");

    let _ = std::fs::remove_file(&path);
}
