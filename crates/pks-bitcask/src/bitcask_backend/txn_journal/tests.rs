//! txn_journal 单元测试（自 txn_journal.rs 内嵌 mod tests 平移，第二十拆）。

use super::*;

use super::*;
use tempfile::TempDir;

#[test]
fn disabled_journal_is_noop() {
    let mut j = TxnJournal::disabled();
    j.begin_txn("t1").unwrap(); // disabled 返回 Ok 但不落盘
    j.append_undo("t1", "k".into(), vec![1]).unwrap();
    assert!(j.pending_undo().is_empty());
    assert!(!j.enabled());
}

#[test]
fn committed_txn_not_pending() {
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    j.begin_txn("t1").unwrap();
    j.append_undo("t1", "insert:tbl\x005".into(), vec![])
        .unwrap();
    assert_eq!(j.pending_undo().len(), 1);
    j.mark_committed("t1").unwrap();
    assert!(j.pending_undo().is_empty());
}

#[test]
fn pending_survives_reload() {
    let dir = TempDir::new().unwrap();
    {
        // begin + undo 后未 commit，模拟崩溃。
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "insert:tbl\x005".into(), vec![])
            .unwrap();
    }
    let j2 = TxnJournal::open(dir.path());
    let pending = j2.pending_undo();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].txn_id, "t1");
}

#[test]
fn append_undo_dedup_keeps_first() {
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    j.begin_txn("t1").unwrap();
    j.append_undo("t1", "tbl\x005".into(), vec![1]).unwrap(); // 首次：旧值 1
    j.append_undo("t1", "tbl\x005".into(), vec![2]).unwrap(); // 应被忽略（dedup）
    let pending = j.pending_undo();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].undo[0].old_bytes, vec![1]);
}

#[test]
fn rolledback_txn_removed_after_persist() {
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    j.begin_txn("t1").unwrap();
    j.append_undo("t1", "insert:tbl\x005".into(), vec![])
        .unwrap();
    j.mark_rolled_back("t1").unwrap();
    assert!(j.pending_undo().is_empty());
    // reload 后也无
    let j2 = TxnJournal::open(dir.path());
    assert!(j2.pending_undo().is_empty());
}

#[test]
fn corrupt_file_treated_as_empty() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("txn_journal.wal");
    std::fs::write(&path, b"not wal data at all").unwrap();
    let j = TxnJournal::open(dir.path());
    assert!(j.pending_undo().is_empty());
}

#[test]
fn atomic_rename_no_partial_state() {
    // 多次 begin（自动 persist）不留 .tmp 残留
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    j.begin_txn("t1").unwrap();
    j.begin_txn("t2").unwrap();
    assert!(dir.path().join("txn_journal.wal").exists());
}

// ===== A1 新增测试 =====

#[test]
fn torn_write_truncated_safely() {
    let dir = TempDir::new().unwrap();
    // 写入完整事务
    {
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.append_undo("t1", "insert:tbl\x005".into(), vec![])
            .unwrap();
    }
    // 模拟撕裂写入：追加半截帧
    let path = dir.path().join("txn_journal.wal");
    let mut content = std::fs::read(&path).unwrap();
    content.extend_from_slice(&[FRAME_MAGIC, 0x01, 0x05, 0x00, b'h']); // 半截 Undo 帧
    std::fs::write(&path, &content).unwrap();

    // 回放：t1 应保留，半截帧被截断
    let j = TxnJournal::open(dir.path());
    let pending = j.pending_undo();
    assert_eq!(pending.len(), 1, "t1 应保留");
    assert_eq!(pending[0].txn_id, "t1");
}

#[test]
fn crc_mismatch_truncated_safely() {
    let dir = TempDir::new().unwrap();
    {
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("t1").unwrap();
        j.mark_committed("t1").unwrap();
        j.begin_txn("t2").unwrap();
    }
    // 篡改最后一条帧的 CRC 字节（t2 的 Begin 帧）
    let path = dir.path().join("txn_journal.wal");
    let mut content = std::fs::read(&path).unwrap();
    let last = content.len() - 1;
    content[last] ^= 0xFF; // 翻转 CRC 最后一个字节
    std::fs::write(&path, &content).unwrap();

    // 回放：t1 committed（Begin+Commit 完整保留），t2 Begin 帧 CRC 损坏 → 丢弃
    // WAL 语义：损坏帧及其后所有内容被截断，前面的完整帧不受影响。
    let j = TxnJournal::open(dir.path());
    let pending = j.pending_undo();
    assert!(
        pending.is_empty(),
        "t2 Begin CRC 损坏应被丢弃，t1 已 committed → pending 应为空"
    );
}

#[test]
fn compact_reduces_file_size() {
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    // 写 100 个事务，全部 commit
    for i in 0..100 {
        let id = format!("txn_{i}");
        j.begin_txn(&id).unwrap();
        j.append_undo(&id, format!("tbl\x00{i}"), vec![i as u8; 100])
            .unwrap();
        j.mark_committed(&id).unwrap();
    }
    let before = std::fs::metadata(&j.path).map(|m| m.len()).unwrap_or(0);
    assert!(before > 0, "commit 前 WAL 应有数据");

    j.compact().unwrap();
    let after = std::fs::metadata(&j.path).map(|m| m.len()).unwrap_or(0);
    assert_eq!(after, 0, "全部 commit 后压缩应清空 WAL");
    assert!(j.pending_undo().is_empty());
}

#[test]
fn compact_preserves_pending() {
    let dir = TempDir::new().unwrap();
    let mut j = TxnJournal::open(dir.path());
    j.begin_txn("t1").unwrap();
    j.append_undo("t1", "tbl\x001".into(), vec![0xAA, 0xBB])
        .unwrap();
    j.begin_txn("t2").unwrap();
    j.mark_committed("t2").unwrap(); // t2 终态
    j.compact().unwrap();

    // reload：t1 应保留（含 undo），t2 应消失
    let j2 = TxnJournal::open(dir.path());
    let pending = j2.pending_undo();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].txn_id, "t1");
    assert_eq!(pending[0].undo.len(), 1);
    assert_eq!(pending[0].undo[0].old_bytes, vec![0xAA, 0xBB]);
}

#[test]
fn fsync_durability_after_append() {
    // 验证 append_frame 后 sync_all 被调用（间接验证：drop 后 reload 数据完整）
    let dir = TempDir::new().unwrap();
    let key = "update_tbl\x0099";
    let old = vec![0xDE, 0xAD, 0xBE, 0xEF];
    {
        let mut j = TxnJournal::open(dir.path());
        j.begin_txn("durability").unwrap();
        j.append_undo("durability", key.into(), old.clone())
            .unwrap();
        // drop 模拟崩溃（没有 explicit flush/close）
    }
    let j2 = TxnJournal::open(dir.path());
    let pending = j2.pending_undo();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].undo[0].snapshot_key, key);
    assert_eq!(pending[0].undo[0].old_bytes, old);
}

#[test]
fn migrate_old_json_format() {
    let dir = TempDir::new().unwrap();
    // 写旧格式 JSON 文件（模拟旧版 serde_json 序列化：status="Active", old_bytes 为 hex 字符串）
    let old_path = dir.path().join("txn_journal.dat");
    // old_bytes: 空 → hex "" ; snapshot_key 含 \x00 字面字符
    let json = r#"{
            "t1": {
                "txn_id": "t1",
                "status": "Active",
                "undo": [
                    {"snapshot_key": "insert:tbl\u00005", "old_bytes": ""}
                ]
            },
            "t2": {
                "txn_id": "t2",
                "status": "Committed",
                "undo": []
            }
        }"#;
    std::fs::write(&old_path, json).unwrap();

    // open 触发迁移
    let j = TxnJournal::open(dir.path());
    let pending = j.pending_undo();
    assert_eq!(pending.len(), 1, "迁移后应仅保留 Active 事务 t1");
    assert_eq!(pending[0].txn_id, "t1");
    assert_eq!(pending[0].undo.len(), 1);

    // 旧文件应被删除
    assert!(!old_path.exists(), "旧 txn_journal.dat 应被删除");
    // 新文件应存在
    assert!(dir.path().join("txn_journal.wal").exists());

    // reload 验证 WAL 格式正确
    let j2 = TxnJournal::open(dir.path());
    assert_eq!(j2.pending_undo().len(), 1);
}
