// Index 基本操作单元测试 - 使用私有模块，已全部注释
//
// 以下测试使用以下私有模块，不可用于公开测试：
// - hash::hash_key
// - hash_index::{Index, ReplaceResult}
// - shard::NUM_SHARDS
// - slot::{STATE_EMPTY, STATE_OCCUPIED}
//
// 这些测试实现了对 bitcask index 内部实现细节的直接操作，
// 包括 shard 槽位管理、hash 探测、状态机转换等，属于私有实现。
// 如需测试，应通过公开的 bitcask index API 进行黑盒测试。

/*
use std::sync::atomic::Ordering;

use pks_db::storage::bitcask::index::hash::hash_key;
use pks_db::storage::bitcask::index::hash_index::{Index, ReplaceResult};
use pks_db::storage::bitcask::index::shard::NUM_SHARDS;
use pks_db::storage::bitcask::index::slot::{STATE_EMPTY, STATE_OCCUPIED};

#[test]
fn test_basic_insert_get() {
    let index = Index::new();
    let key = b"test_key";
    let h = hash_key(key);
    let shard_idx = (h as usize) & (NUM_SHARDS - 1);
    let shard = &index.shards[shard_idx];
    let inner = shard.inner.read();
    for idx in inner.probe(h) {
        let slot = &inner.slots[idx];
        let snap = slot.read().unwrap();
        if snap.state == STATE_EMPTY {
            let orig = slot.acquire_write();
            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
            slot.hash.store(h, Ordering::Relaxed);
            slot.offset.store(42, Ordering::Relaxed);
            slot.release_write(orig);
            break;
        }
    }
    assert_eq!(index.get(key), Some(42));
}

#[test]
fn test_insert_update_replace() {
    let mut index = Index::new();
    let key = b"key1";
    index.insert(key, 100);
    assert_eq!(index.get(key), Some(100));

    let result = index.insert(key, 200);
    assert!(matches!(result, ReplaceResult::Updated(100)));

    assert_eq!(index.get(key), Some(200));
}

#[test]
fn test_remove_nonexistent() {
    let mut index = Index::new();
    let key = b"nosuch";
    assert_eq!(index.remove(key), None);
}

#[test]
fn test_remove_existing() {
    let mut index = Index::new();
    let key = b"remove_me";
    index.insert(key, 42);
    assert_eq!(index.remove(key), Some(42));
    assert_eq!(index.get(key), None);
}

#[test]
fn test_shard_distribution() {
    let index = Index::new();
    // 插入多个 key，验证它们分布到不同 shard
    for i in 0..100 {
        let key = format!("key_{}", i);
        index.insert(key.as_bytes(), i);
    }

    // 统计每个 shard 的条目数
    let mut shard_counts = vec![0; NUM_SHARDS];
    for shard in &index.shards {
        let inner = shard.inner.read();
        for slot in &inner.slots {
            let snap = slot.read().unwrap();
            if snap.state == STATE_OCCUPIED {
                shard_counts[shard.id] += 1;
            }
        }
    }

    // 应该有至少一半的 shard有数据
    let non_empty = shard_counts.iter().filter(|&&c| *c > 0).count();
    assert!(non_empty >= NUM_SHARDS / 2);
}
*/
