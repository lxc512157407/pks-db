//! Saga 执行器 WAL 持久化集成测试
//!
//! 迁移自 `src/storage/saga/executor.rs` 内嵌测试（铁律 16：测试代码与正式代码分离）。
//! 覆盖 bincode 二进制 WAL 的写入/恢复往返、saga 完成过滤、二进制格式校验。
//!
//! 注：saga::executor 是私有模块，测试通过 `crate::storage::saga` re-export 的
//! `SagaExecutor` / `SagaJournalEntry` public API 访问（铁律 17 方案 1）。

use crate::storage::saga::{SagaExecutor, SagaJournalEntry, SagaResult, SagaStepResult};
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

// ==================== 从 saga_executor_coverage_tests.rs 合并的测试 ====================

/// 构建一个成功的步骤结果。
fn ok_step(name: &str, rows: u64) -> SagaStepResult {
    SagaStepResult {
        name: name.to_string(),
        success: true,
        rows_affected: rows,
        error: None,
    }
}

/// 构建一个失败的步骤结果。
fn fail_step(name: &str, err: &str) -> SagaStepResult {
    SagaStepResult {
        name: name.to_string(),
        success: false,
        rows_affected: 0,
        error: Some(err.to_string()),
    }
}

/// 构建一个 journal 条目。
fn make_entry(saga_id: &str, step: &str, idx: usize, ok: bool) -> SagaJournalEntry {
    SagaJournalEntry {
        saga_id: saga_id.to_string(),
        step_name: step.to_string(),
        step_index: idx,
        success: ok,
        timestamp: 1000,
    }
}

// ========================================================================
// success
// ========================================================================

/// success 创建全成功结果：total=completed，无 failed_step/error，compensated=false。
#[test]
fn success_all_steps_completed() {
    let steps = vec![ok_step("s1", 1), ok_step("s2", 2)];
    let result = SagaExecutor::success(steps);

    assert_eq!(result.total_steps, 2);
    assert_eq!(result.completed_steps, 2);
    assert!(result.failed_step.is_none());
    assert!(result.error.is_none());
    assert!(!result.compensated);
    assert_eq!(result.step_results.len(), 2);
}

/// success 空步骤列表：total=completed=0。
#[test]
fn success_empty_steps() {
    let result = SagaExecutor::success(vec![]);
    assert_eq!(result.total_steps, 0);
    assert_eq!(result.completed_steps, 0);
    assert!(result.step_results.is_empty());
}

/// failure_with_compensation 合并步骤结果和补偿结果。
#[test]
fn failure_merges_compensation_results() {
    let steps = vec![ok_step("s1", 1), fail_step("s2", "timeout")];
    let comps = vec![ok_step("compensate_s1", 1)];
    let result = SagaExecutor::failure_with_compensation(
        steps,
        "s2".to_string(),
        "timeout".to_string(),
        comps,
    );

    assert_eq!(result.total_steps, 3); // 2 steps + 1 compensation
    assert_eq!(result.completed_steps, 1); // only s1 succeeded
    assert_eq!(result.failed_step.as_deref(), Some("s2"));
    assert_eq!(result.error.as_deref(), Some("timeout"));
    assert!(result.compensated);
    assert_eq!(result.step_results.len(), 3);
}

/// failure_with_compensation 无补偿时 compensated=false。
#[test]
fn failure_no_compensation() {
    let steps = vec![ok_step("s1", 1), fail_step("s2", "err")];
    let result =
        SagaExecutor::failure_with_compensation(steps, "s2".to_string(), "err".to_string(), vec![]);

    assert!(!result.compensated);
    assert_eq!(result.total_steps, 2);
    assert_eq!(result.completed_steps, 1);
}

/// write_journal_entry 写入后 recover_incomplete 能读回，字段一致。
#[test]
fn journal_write_and_recover_round_trip() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    // 用唯一路径避免全局 JOURNAL_FILE_CACHE 跨测试污染
    let path = tmp.path().join("journal_r1.jrl");

    let entry = make_entry("saga-1", "step-0", 0, true);
    SagaExecutor::write_journal_entry(&path, &entry).expect("写入日志失败");

    let recovered = SagaExecutor::recover_incomplete(&path).expect("读取日志失败");
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].saga_id, "saga-1");
    assert_eq!(recovered[0].step_name, "step-0");
    assert_eq!(recovered[0].step_index, 0);
    assert!(recovered[0].success);
}

/// 多条日志写入后按顺序读回。
#[test]
fn journal_multiple_entries_preserved_in_order() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("journal_multi.jrl");

    for i in 0..5 {
        let entry = make_entry("saga-2", &format!("step-{i}"), i, false);
        SagaExecutor::write_journal_entry(&path, &entry).expect("追加失败");
    }

    let recovered = SagaExecutor::recover_incomplete(&path).expect("读取失败");
    assert_eq!(recovered.len(), 5);
    for (i, entry) in recovered.iter().enumerate() {
        assert_eq!(entry.step_index, i);
    }
}

/// 同一文件多次写入使用缓存的文件句柄（追加模式）。
#[test]
fn journal_cached_handle_appends() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("journal_cache.jrl");

    // 第一次写入（打开并缓存句柄）
    SagaExecutor::write_journal_entry(&path, &make_entry("s1", "a", 0, true)).expect("写入失败");
    // 第二次写入（应使用缓存句柄追加）
    SagaExecutor::write_journal_entry(&path, &make_entry("s1", "b", 1, true)).expect("写入失败");

    let recovered = SagaExecutor::recover_incomplete(&path).expect("读取失败");
    assert_eq!(recovered.len(), 2);
}

/// mark_saga_complete 写入完成标记后，该 saga 的条目被 recover 过滤掉。
#[test]
fn mark_complete_filters_saga_entries() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("journal_complete.jrl");

    // 写入 saga-A 的两个步骤
    SagaExecutor::write_journal_entry(&path, &make_entry("saga-A", "step-0", 0, true))
        .expect("写入失败");
    SagaExecutor::write_journal_entry(&path, &make_entry("saga-A", "step-1", 1, true))
        .expect("写入失败");
    // 写入 saga-B 的一个步骤
    SagaExecutor::write_journal_entry(&path, &make_entry("saga-B", "step-0", 0, true))
        .expect("写入失败");
    // 标记 saga-A 完成
    SagaExecutor::mark_saga_complete(&path, "saga-A").expect("标记完成失败");

    let recovered = SagaExecutor::recover_incomplete(&path).expect("读取失败");
    // saga-A 的 2 条被过滤，只留 saga-B 的 1 条
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].saga_id, "saga-B");
}

/// 未标记完成的 saga 条目全部保留。
#[test]
fn recover_without_complete_marker_keeps_all() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("journal_nocomplete.jrl");

    SagaExecutor::write_journal_entry(&path, &make_entry("s1", "a", 0, true)).expect("写入失败");

    let recovered = SagaExecutor::recover_incomplete(&path).expect("读取失败");
    assert_eq!(recovered.len(), 1);
}

/// recover_incomplete 对不存在的文件返回空 Vec（NotFound 分支）。
#[test]
fn recover_nonexistent_file_returns_empty() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("does_not_exist.jrl");
    let recovered = SagaExecutor::recover_incomplete(&path).expect("应返回 Ok(空)");
    assert!(recovered.is_empty());
}

/// recover_incomplete 对损坏的长度前缀返回错误。
#[test]
fn recover_corrupted_length_prefix_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("corrupt_len.jrl");
    // 只写 2 字节（不足 4 字节长度前缀）→ UnexpectedEof → break → 空结果
    // 但如果写 4 字节坏长度但无 body → 读取 body 失败
    std::fs::write(&path, [0xFF, 0xFF, 0xFF, 0xFF]).expect("写入失败");
    let result = SagaExecutor::recover_incomplete(&path);
    assert!(result.is_err(), "超大长度前缀应返回错误");
}

/// recover_incomplete 对超大长度前缀返回错误（MAX_ENTRY_SIZE 检查）。
#[test]
fn recover_oversized_entry_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("oversized.jrl");
    // 写入 4 字节长度 = 0x10000000（256MB+），超出 MAX_ENTRY_SIZE
    let len_bytes = (0x1000_0001u32).to_le_bytes();
    std::fs::write(&path, len_bytes).expect("写入失败");
    let result = SagaExecutor::recover_incomplete(&path);
    assert!(result.is_err());
    let err = result.unwrap_err().to_string();
    assert!(
        err.contains("exceeds limit") || err.contains("corrupted"),
        "错误信息应提及超限/损坏,实际: {err}"
    );
}

/// recover_incomplete 对损坏的记录体（反序列化失败）返回错误。
#[test]
fn recover_corrupted_body_returns_error() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("corrupt_body.jrl");
    // 4 字节长度=4 + 4 字节垃圾数据（无法反序列化为 SagaJournalEntry）
    let mut data = vec![4u8, 0, 0, 0]; // len=4
    data.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]); // 垃圾 body
    std::fs::write(&path, &data).expect("写入失败");
    let result = SagaExecutor::recover_incomplete(&path);
    assert!(result.is_err());
}

/// 撕裂长度前缀（半个前缀）→ fail-loud Err（50f4b9fd 语义：拒绝静默丢数据，
/// "recovery requires manual inspection"）。旧契约"忽略截断尾部返回已读条目"
/// 已废弃——静默忽略可能丢掉写中断的最后一条记录。
#[test]
fn recover_stops_on_truncated_tail() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("truncated.jrl");

    // 先写一条合法记录
    SagaExecutor::write_journal_entry(&path, &make_entry("s1", "a", 0, true)).expect("写入失败");
    // 追加 2 字节垃圾（不足 4 字节长度前缀）→ torn prefix → Err（fail-loud）
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("打开失败");
    use std::io::Write;
    f.write_all(&[0xAB, 0xCD]).expect("追加垃圾失败");

    let err = SagaExecutor::recover_incomplete(&path)
        .expect_err("撕裂前缀必须显式报错（50f4b9fd fail-loud 契约）");
    let msg = err.to_string();
    assert!(msg.contains("torn length prefix"), "错误应指明撕裂：{msg}");
    // 干净 EOF（无追加）仍应 Ok 返回全部记录——对照锚
    let clean = SagaExecutor::recover_incomplete(
        &{
            let p2 = tmp.path().join("clean.jrl");
            SagaExecutor::write_journal_entry(&p2, &make_entry("s1", "a", 0, true))
                .expect("写入失败");
            p2
        },
    )
    .expect("干净 journal 应 Ok");
    assert_eq!(clean.len(), 1);
}

/// write_journal_entry 对无法打开的路径返回错误。
#[test]
fn write_journal_invalid_path_returns_error() {
    // 使用一个不存在的目录作为父路径 → open 失败
    let path = std::path::Path::new("Z:\\nonexistent_dir_12345\\journal.jrl");
    let entry = make_entry("s1", "a", 0, true);
    let result = SagaExecutor::write_journal_entry(path, &entry);
    assert!(result.is_err());
}

/// SagaJournalEntry 可通过 serde 序列化/反序列化往返。
#[test]
fn journal_entry_serde_round_trip() {
    let entry = make_entry("saga-x", "step-y", 42, false);
    let json = serde_json::to_string(&entry).expect("序列化失败");
    let decoded: SagaJournalEntry = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(decoded.saga_id, "saga-x");
    assert_eq!(decoded.step_name, "step-y");
    assert_eq!(decoded.step_index, 42);
    assert!(!decoded.success);
}

/// SagaResult 可通过 serde 序列化/反序列化往返。
#[test]
fn saga_result_serde_round_trip() {
    let result = SagaExecutor::failure_with_compensation(
        vec![ok_step("a", 1)],
        "a".to_string(),
        "boom".to_string(),
        vec![ok_step("comp", 1)],
    );
    let json = serde_json::to_string(&result).expect("序列化失败");
    let decoded: SagaResult = serde_json::from_str(&json).expect("反序列化失败");
    // SagaResult 未实现 PartialEq，逐字段断言
    assert_eq!(decoded.total_steps, result.total_steps);
    assert_eq!(decoded.completed_steps, result.completed_steps);
    assert_eq!(decoded.failed_step, result.failed_step);
    assert_eq!(decoded.error, result.error);
    assert_eq!(decoded.compensated, result.compensated);
    assert_eq!(decoded.step_results.len(), result.step_results.len());
}

/// SagaStepResult 含 error 字段的序列化往返。
#[test]
fn step_result_with_error_serde_round_trip() {
    let step = fail_step("bad", "disk full");
    let json = serde_json::to_string(&step).expect("序列化失败");
    let decoded: SagaStepResult = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(decoded.name, "bad");
    assert!(!decoded.success);
    assert_eq!(decoded.error.as_deref(), Some("disk full"));
}

/// mark_saga_complete 写入的条目 step_name 为 __completed__，step_index 为 usize::MAX。
#[test]
fn mark_complete_entry_has_special_marker() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("marker.jrl");
    SagaExecutor::mark_saga_complete(&path, "saga-M").expect("标记失败");

    // 直接读原始文件验证二进制格式：[len][postcard data]
    let bytes = std::fs::read(&path).expect("读取失败");
    assert!(bytes.len() > 4, "文件应包含长度前缀+数据");
    let len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    assert_eq!(bytes.len(), 4 + len, "文件长度应等于 4+记录长度");

    // 反序列化验证特殊字段
    let entry: SagaJournalEntry =
        crate::storage::binary_codec::pks_codec::deserialize(&bytes[4..]).expect("反序列化失败");
    assert_eq!(entry.step_name, "__completed__");
    assert_eq!(entry.step_index, usize::MAX);
    assert!(entry.success);
    assert_eq!(entry.saga_id, "saga-M");
}

/// 空 filters HashMap 的 SagaStepResult 仍可正确构造。
#[test]
fn empty_step_result_construction() {
    let step = SagaStepResult {
        name: "noop".to_string(),
        success: true,
        rows_affected: 0,
        error: None,
    };

    assert_eq!(step.name, "noop");
    assert!(step.success);
    assert_eq!(step.rows_affected, 0);
    assert!(step.error.is_none());
}
