//! lib.rs 的 load_auto_id_from_file / save_auto_id_to_file 持久化往返
//! （Plan41 R9：全仓此前零覆盖——新 JSON 格式 / 旧单值迁移 / 坏格式拒）。
use super::{load_auto_id_from_file, save_auto_id_to_file};
use crate::DsqpExecutor;
use crate::storage::pks_backend::StorageBackend;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    use crate::storage::bitcask_backend::BitcaskBackend;
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory().expect("open_memory"));
    DsqpExecutor::new(storage)
}

/// save → load 往返：per-table 计数器经 JSON map 持久化后恢复，
/// 重启后 next_auto_id 不回卷。
#[test]
fn auto_id_save_load_roundtrip_no_rollback() {
    let exec = make_executor();
    // 模拟两张表各自递增过
    exec.recover_auto_id_for_table("t1", 100);
    exec.recover_auto_id_for_table("t2", 5);
    let next_before = exec.next_auto_id("t1");

    let dir = tempfile::tempdir().expect("tempdir");
    save_auto_id_to_file(&exec, dir.path()).expect("save");

    // "重启"：新 executor 从文件恢复。
    // save 落盘的是 next_before 消耗后的当前值（101），recover 推到 max+1（102），
    // 恢复后下一次 next ≥ 102——不回卷到已分配过的 id。
    let exec2 = make_executor();
    assert!(load_auto_id_from_file(&exec2, dir.path()), "文件存在且合法 → true");
    assert!(
        exec2.next_auto_id("t1") > next_before,
        "恢复后 t1 计数器不回卷（next > 已分配过的 {next_before}）"
    );
    // t2 也独立恢复（max=5 → next ≥ 6）
    assert!(exec2.next_auto_id("t2") >= 6, "t2 恢复后 next ≥ 6");
}

/// 旧格式（单值 u64 字符串）迁移：迁移为 _default 表的回退值。
#[test]
fn auto_id_legacy_single_value_migrates_to_default() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("auto_id.dat"), "42").expect("write");

    let exec = make_executor();
    assert!(load_auto_id_from_file(&exec, dir.path()), "旧格式合法 → true");
    // _default 表恢复为 42 → next ≥ 43
    assert!(
        exec.next_auto_id("_default") >= 43,
        "旧格式迁移到 _default，next ≥ 43"
    );
}

/// 文件不存在 → false（首次启动，非错误）。
#[test]
fn auto_id_missing_file_false() {
    let dir = tempfile::tempdir().expect("tempdir");
    let exec = make_executor();
    assert!(!load_auto_id_from_file(&exec, dir.path()));
}

/// 坏格式（既非 JSON map 也非 u64）→ false。
#[test]
fn auto_id_corrupt_file_false() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("auto_id.dat"), "garbage-not-json-or-number")
        .expect("write");
    let exec = make_executor();
    assert!(
        !load_auto_id_from_file(&exec, dir.path()),
        "坏格式必须 false（不 panic）"
    );
}

/// save 空计数器（未递增过任何表）→ 空 map 文件，load true。
#[test]
fn auto_id_empty_counters_roundtrip() {
    let exec = make_executor(); // 未 recover 过任何表
    let dir = tempfile::tempdir().expect("tempdir");
    save_auto_id_to_file(&exec, dir.path()).expect("save empty");
    let exec2 = make_executor();
    assert!(load_auto_id_from_file(&exec2, dir.path()), "空 map 也是合法 JSON");
}
