//! crash_recovery 模块补课（BATCH14-⚪-4.3 遗留建议落地）：
//! 端到端验证 `recover_pending_txns` 的 undo 回放。
//!
//! 不注入假对象——`recover_pending_txns(&self)` 无注入缝，改走公开 API 驱动
//! 真实 engine + 真实 journal（对应 crash_recovery.rs 头部建议 #1）。
//!
//! 崩溃模拟 = 显式 `flush()` 后直接 drop（不 commit/rollback）。flush 保证
//! 幻影行/被覆盖新值已进引擎 journal——重启时 `recover_runtime_state` 会无差别
//! 重放使其可见，`open_path` 末尾的 `recover_pending_txns`（open.rs 自动调用）
//! 必须 undo。断言的是"undo 修复了已持久化的脏写"，不是"数据从未落盘"。
//!
//! 覆盖：
//! 1. 未提交 insert（幻影行）→ 重开不可见
//! 2. 未提交 update → 重开回到已提交旧值
//! 3. 未提交 delete → 重开旧值复活
//! 4. 已提交 update → 重开保持新值（Committed 不误伤）
//! 5. 恢复后二次重开幂等（undo 已回写 RolledBack 终态，重放无害）
//!
//! 剩余建议（登记，非阻塞）：
//! - commit_impl 的 WAL 顺序（mark_committed 先于 flush）需在两步之间打
//!   failpoint 才能真挡回归（BATCH14-🔴-1 原始病灶）
//! - update_many_with_txn_impl 并发 10 线程同 key 的 no-lost-update
//!
//! 运行：cargo test -p pks-bitcask --test crash_recovery_undo_tests --test-threads=2

use std::collections::HashMap;

use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::storage_backend::StorageBackend;

fn str_val(s: &str) -> serde_json::Value {
    serde_json::Value::String(s.to_string())
}

fn one_col(v: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("v".to_string(), str_val(v));
    m
}

/// 读某行第一列（v），断言辅助：行缺失返回 None。
fn read_v(backend: &BitcaskBackend, table: &str, key: i64) -> Option<String> {
    let row = backend.get(table, key).unwrap()?;
    let v = row.values[0].as_str()?;
    Some(v.to_string())
}

/// 用例 1：未提交 insert 的幻影行，崩溃重开后必须被 undo（不可见）。
#[test]
fn uncommitted_insert_undone_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("undo_insert.pksdb");

    {
        let backend = BitcaskBackend::open_path(&path).unwrap();
        backend.begin("txn-phantom").unwrap();
        backend
            .insert_with_txn("t", 1, one_col("phantom"), Some("txn-phantom"))
            .unwrap();
        // 关键：显式 flush 让幻影行真正落盘（否则重开测的是"数据从未持久化"）
        backend.flush().unwrap();
        // drop = 崩溃：不 commit、不 rollback
    }

    let backend = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&backend, "t", 1),
        None,
        "未提交 insert 的幻影行在恢复后必须不可见"
    );
}

/// 用例 2：未提交 update 覆盖已提交旧值，崩溃重开后必须还原旧值。
#[test]
fn uncommitted_update_restored_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("undo_update.pksdb");

    {
        let backend = BitcaskBackend::open_path(&path).unwrap();
        backend.insert("t", 1, one_col("v1")).unwrap();
        backend.flush().unwrap();

        backend.begin("txn-upd").unwrap();
        backend
            .update_with_txn("t", 1, one_col("v2"), Some("txn-upd"))
            .unwrap();
        backend.flush().unwrap();
        // 崩溃：update 已落盘但事务未提交
    }

    let backend = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&backend, "t", 1),
        Some("v1".to_string()),
        "未提交 update 恢复后必须回到已提交旧值 v1"
    );
}

/// 用例 3：未提交 delete，崩溃重开后旧值必须复活。
#[test]
fn uncommitted_delete_restored_on_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("undo_delete.pksdb");

    {
        let backend = BitcaskBackend::open_path(&path).unwrap();
        backend.insert("t", 1, one_col("alive")).unwrap();
        backend.flush().unwrap();

        backend.begin("txn-del").unwrap();
        backend.delete_with_txn("t", 1, Some("txn-del")).unwrap();
        backend.flush().unwrap();
        // 崩溃：删除已落盘但事务未提交
    }

    let backend = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&backend, "t", 1),
        Some("alive".to_string()),
        "未提交 delete 恢复后旧值必须复活"
    );
}

/// 用例 4：已提交 update 崩溃重开后保持新值（BATCH14-🔴-1 的语义面：
/// Committed 事务绝不可被 undo）。注意这验证不了 commit_impl 内部的
/// WAL 顺序本身——顺序回归需要 mark_committed/flush 之间打 failpoint，
/// 见模块头"剩余建议"。
#[test]
fn committed_update_survives_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("committed_survives.pksdb");

    {
        let backend = BitcaskBackend::open_path(&path).unwrap();
        backend.insert("t", 1, one_col("v1")).unwrap();
        backend.flush().unwrap();

        backend.begin("txn-ok").unwrap();
        backend
            .update_with_txn("t", 1, one_col("v2"), Some("txn-ok"))
            .unwrap();
        backend.commit("txn-ok").unwrap();
    }

    let backend = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&backend, "t", 1),
        Some("v2".to_string()),
        "已提交事务恢复后必须保持新值，绝不可被 undo"
    );
}

/// 用例 5：恢复具备幂等性——第一次重开完成 undo（undo 回写 RolledBack 终态），
/// 二次重开不得产生任何可见差异。
#[test]
fn recovery_is_idempotent_across_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("idempotent.pksdb");

    {
        let backend = BitcaskBackend::open_path(&path).unwrap();
        backend.insert("t", 1, one_col("v1")).unwrap();
        backend.flush().unwrap();
        backend.begin("txn-x").unwrap();
        backend
            .update_with_txn("t", 1, one_col("dirty"), Some("txn-x"))
            .unwrap();
        backend.flush().unwrap();
        // 崩溃
    }

    // 第一次重开：执行 undo
    let first = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(read_v(&first, "t", 1), Some("v1".to_string()));
    drop(first);

    // 第二次重开：undo 已是终态，重放必须无害
    let second = BitcaskBackend::open_path(&path).unwrap();
    assert_eq!(
        read_v(&second, "t", 1),
        Some("v1".to_string()),
        "二次重开必须幂等（RolledBack 终态不被重复处理）"
    );
}
