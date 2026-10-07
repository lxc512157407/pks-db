use super::*;
use super::*;
use crate::distributed::types::{NodeId, RaftLogEntry};
use crate::storage::wal::WalEntry;
use crate::storage::wal::{TxnId, WalLsn, WalOpType};
use tempfile::TempDir;

fn make_test_entry(index: u64, term: u64, table: &str, key: i64) -> RaftLogEntry {
    let wal_entry = WalEntry::new(
        WalLsn(index), // lsn
        TxnId(0),      // txn_id
        WalLsn(0),     // prev_lsn
        WalOpType::Insert,
        table.to_string(),
        key,
        vec![1, 2, 3, 4], // data
    );
    RaftLogEntry {
        term,
        index,
        shard_id: 0,
        wal_entry,
        membership: None,
    }
}

#[test]
fn log_store_append_and_recover_index() {
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();
    assert_eq!(store.next_index(), 1);

    let entries = vec![
        make_test_entry(1, 1, "users", 100),
        make_test_entry(2, 1, "users", 101),
        make_test_entry(3, 2, "orders", 200),
    ];
    store.append_entries(&entries, true).unwrap(); // wait_fsync = true
    drop(store);

    // 重新打开，验证 next_index 恢复
    let store2 = RaftLogStore::open(dir.path()).unwrap();
    assert_eq!(store2.next_index(), 4);
}

#[test]
fn log_store_recover_complete_entries() {
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();

    let entries = vec![
        make_test_entry(1, 1, "users", 100),
        make_test_entry(2, 1, "orders", 200),
    ];
    store.append_entries(&entries, true).unwrap();
    drop(store);

    // 重新打开，验证完整数据恢复
    let store2 = RaftLogStore::open(dir.path()).unwrap();
    let recovered = store2.recover_all_entries().unwrap();

    assert_eq!(recovered.len(), 2);
    assert_eq!(recovered[0].index, 1);
    assert_eq!(recovered[0].term, 1);
    assert_eq!(recovered[0].wal_entry.table, "users");
    assert_eq!(recovered[0].wal_entry.key, 100);
    assert_eq!(recovered[0].wal_entry.data, vec![1, 2, 3, 4]);
    assert!(recovered[0].wal_entry.verify_checksum());

    assert_eq!(recovered[1].index, 2);
    assert_eq!(recovered[1].wal_entry.table, "orders");
    assert_eq!(recovered[1].wal_entry.key, 200);
}

#[test]
fn log_store_empty() {
    let dir = TempDir::new().unwrap();
    let store = RaftLogStore::open(dir.path()).unwrap();
    assert_eq!(store.next_index(), 1);
}

#[test]
fn log_store_truncate() {
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();

    let entries = vec![
        make_test_entry(1, 1, "a", 1),
        make_test_entry(2, 1, "b", 2),
        make_test_entry(3, 2, "c", 3),
    ];
    store.append_entries(&entries, true).unwrap();

    // 截断 index 2 及之后
    store.truncate(2).unwrap();
    drop(store);

    let store2 = RaftLogStore::open(dir.path()).unwrap();
    assert_eq!(store2.next_index(), 2);

    let recovered = store2.recover_all_entries().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].index, 1);
    assert_eq!(recovered[0].wal_entry.table, "a");
}

#[test]
fn log_store_async_fsync() {
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();

    // 异步 fsync（不等完成）
    let entries = vec![make_test_entry(1, 1, "async_test", 42)];
    store.append_entries(&entries, false).unwrap(); // wait_fsync = false

    // 等待后台 fsync 完成
    std::thread::sleep(Duration::from_millis(200));

    drop(store);

    // 重新打开验证数据已持久化
    let store2 = RaftLogStore::open(dir.path()).unwrap();
    let recovered = store2.recover_all_entries().unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].wal_entry.table, "async_test");
    assert_eq!(recovered[0].wal_entry.key, 42);
}

#[test]
fn log_store_synced_index_tracking() {
    let dir = TempDir::new().unwrap();
    let mut store = RaftLogStore::open(dir.path()).unwrap();

    assert_eq!(store.synced_index(), 0);

    let entries = vec![make_test_entry(5, 1, "test", 1)];
    store.append_entries(&entries, true).unwrap(); // 同步等待

    assert_eq!(store.synced_index(), 5);
}

#[test]
fn wal_entry_roundtrip_serialization() {
    let original = WalEntry::new(
        WalLsn(42),
        TxnId(100),
        WalLsn(30),
        WalOpType::Update,
        "test_table".to_string(),
        -123,
        vec![0xAA, 0xBB, 0xCC],
    );

    let mut buf = Vec::new();
    RaftLogStore::encode_wal_entry(&mut buf, &original);

    let (decoded, consumed) = RaftLogStore::decode_wal_entry(&buf).unwrap();
    assert_eq!(consumed, buf.len());

    assert_eq!(decoded.lsn, WalLsn(42));
    assert_eq!(decoded.txn_id, TxnId(100));
    assert_eq!(decoded.prev_lsn, WalLsn(30));
    assert_eq!(decoded.op_type, WalOpType::Update);
    assert_eq!(decoded.table, "test_table");
    assert_eq!(decoded.key, -123);
    assert_eq!(decoded.data, vec![0xAA, 0xBB, 0xCC]);
    assert_eq!(decoded.checksum, original.checksum);
    assert!(decoded.verify_checksum());
}

#[test]
fn state_store_save_and_load() {
    let dir = TempDir::new().unwrap();
    let store = RaftStateStore::open(dir.path()).unwrap();

    store.save(5, Some(NodeId(42))).unwrap();
    let (term, voted) = store.load().unwrap();
    assert_eq!(term, 5);
    assert_eq!(voted, Some(NodeId(42)));
}

#[test]
fn state_store_empty() {
    let dir = TempDir::new().unwrap();
    let store = RaftStateStore::open(dir.path()).unwrap();
    let (term, voted) = store.load().unwrap();
    assert_eq!(term, 0);
    assert_eq!(voted, None);
}

// CR-2026-09-08-P2：损坏日志文件的 header 可声称 entry_len 高达 u32::MAX（4GB）。
// 读侧必须报错拒绝，而非按声称长度分配内存（DOS 防御，与写侧 encode_entry 同口径）。
#[test]
fn read_rejects_corrupted_oversized_entry_len() {
    let dir = TempDir::new().unwrap();
    let mut raw = Vec::new();
    raw.extend_from_slice(&1u64.to_le_bytes()); // index
    raw.extend_from_slice(&1u64.to_le_bytes()); // term
    raw.extend_from_slice(&u32::MAX.to_le_bytes()); // entry_len：声称 4GB（损坏）
    raw.extend_from_slice(&[0u8; 8]); // 残尾（真实文件远短于声称长度）
    std::fs::write(dir.path().join("raft_log.dat"), &raw).unwrap();

    // open 阶段读既有索引（read_existing → read_all_entries）即触发上限检查，
    // 检查先于按声称长度的内存分配。
    let open_result = RaftLogStore::open(dir.path());
    assert!(
        open_result.is_err(),
        "超限 entry_len 的损坏文件必须被拒绝打开，而非分配 4GB 内存"
    );
}
