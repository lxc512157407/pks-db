use super::*;

use crate::distributed::shard_router::ShardId;

use crate::storage::wal::{TxnId, WalLsn, WalOpType};

use tempfile::TempDir;



/// append_entries 空输入 → Ok（契约允许）

#[test]

fn append_empty_entries_ok() {

    let dir = TempDir::new().unwrap();

    let mut store = RaftLogStore::open(dir.path()).unwrap();

    store.append_entries(&[], false).expect("empty append");

    assert_eq!(store.next_index(), 1);

}



/// open_for_shard：shard_id → 不同文件名

#[test]

fn open_for_shard_naming() {

    let dir = TempDir::new().unwrap();

    let store0 = RaftLogStore::open_for_shard(dir.path(), ShardId(0)).unwrap();

    assert_eq!(store0.next_index(), 1);

    // shard_id=1 用 raft_log_1.dat

    let store1 = RaftLogStore::open_for_shard(dir.path(), ShardId(1)).unwrap();

    assert_eq!(store1.next_index(), 1);

}



/// term_for_index：未写入的 index → None

#[test]

fn term_for_index_none_when_not_written() {

    let dir = TempDir::new().unwrap();

    let store = RaftLogStore::open(dir.path()).unwrap();

    assert_eq!(store.term_for_index(1), None);

    assert_eq!(store.term_for_index(999), None);

}



/// term_for_index：快照边界内返回快照 term

#[test]

fn term_for_index_snapshot_boundary() {

    let dir = TempDir::new().unwrap();

    let mut store = RaftLogStore::open(dir.path()).unwrap();

    // 写入 1 条，然后设快照边界

    let entries = vec![make_test_entry(1, 1, "t", 1)];

    store.append_entries(&entries, true).unwrap();

    store.set_last_included(1, 5);

    // index=1 在快照内 → 返回快照 term=5

    assert_eq!(store.term_for_index(1), Some(5));

    // index=2 不在快照内 → None

    assert_eq!(store.term_for_index(2), None);

}



/// set_last_included：持久化到 raft_snapshot_meta.dat

#[test]

fn snapshot_meta_persisted() {

    let dir = TempDir::new().unwrap();

    let store = RaftLogStore::open(dir.path()).unwrap();

    store.set_last_included(10, 7);

    // 重启后读取

    drop(store);

    let store2 = RaftLogStore::open(dir.path()).unwrap();

    assert_eq!(store2.last_included_index(), 10);

    assert_eq!(store2.term_for_index(5), Some(7));

}



/// recover_all_entries：恢复全部已持久化条目

#[test]

fn recover_all_entries() {

    let dir = TempDir::new().unwrap();

    let mut store = RaftLogStore::open(dir.path()).unwrap();

    let entries = vec![

        make_test_entry(1, 1, "t1", 1),

        make_test_entry(2, 2, "t2", 2),

    ];

    store.append_entries(&entries, true).unwrap();

    drop(store);

    let store2 = RaftLogStore::open(dir.path()).unwrap();

    let recovered = store2.recover_all_entries().expect("recover");

    assert_eq!(recovered.len(), 2);

    assert_eq!(recovered[0].index, 1);

    assert_eq!(recovered[1].wal_entry.table, "t2");

}



/// config：update_config 生效

#[test]

fn config_update() {

    let dir = TempDir::new().unwrap();

    let mut store = RaftLogStore::open(dir.path()).unwrap();

    let old = store.config().clone();

    let mut new_cfg = old.clone();

    new_cfg.max_batch_size = 99;

    store.update_config(new_cfg.clone());

    assert_eq!(store.config().max_batch_size, 99);

}



fn make_test_entry(index: u64, term: u64, table: &str, key: i64) -> RaftLogEntry {

    use crate::storage::wal::WalEntry;

    let wal_entry = WalEntry::new(

        WalLsn(index),

        TxnId(0),

        WalLsn(0),

        WalOpType::Insert,

        table.to_string(),

        key,

        vec![1, 2, 3],

    );

    RaftLogEntry {

        term,

        index,

        shard_id: 0,

        wal_entry,

        membership: None,

    }

}

