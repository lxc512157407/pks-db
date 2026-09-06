//! Index 基本操作单元测试

use std::sync::atomic::Ordering;

use super::hash::hash_key;
use super::hash_index::{Index, ReplaceResult};
use super::shard::NUM_SHARDS;
use super::slot::{STATE_EMPTY, STATE_OCCUPIED};

#[test]
fn test_basic_insert_get() {
    let index = Index::new();
    let key = b"test_key";
    let h = index.hash(key); // OrphanResurrection：Index 现用随机种子（防碰撞 DoS），须走 index.hash 而非裸 hash_key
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
fn test_index_replace() {
    let index = Index::new();
    let key = b"mykey";
    assert!(matches!(
        index.replace(key, 100, |_| None),
        ReplaceResult::Inserted
    ));
    let result = index.replace(key, 200, |off| {
        if off == 100 {
            Some(b"mykey".to_vec())
        } else {
            None
        }
    });
    assert!(matches!(result, ReplaceResult::Replaced(100)));
    assert_eq!(index.get(key), Some(200));
}

#[test]
fn test_index_remove() {
    let index = Index::new();
    let key = b"rmkey";
    index.replace(key, 55, |_| None);
    assert_eq!(index.get(key), Some(55));
    let old = index.remove(key, |_v| true);
    assert_eq!(old, Some(55));
    assert_eq!(index.get(key), None);
}

#[test]
fn test_index_clear() {
    let index = Index::new();
    for i in 0..50 {
        let key = format!("clear-key-{:04}", i);
        index.replace(key.as_bytes(), i * 10, |_| None);
    }
    assert!(index.len() > 0);
    index.clear();
    for i in 0..50 {
        let key = format!("clear-key-{:04}", i);
        assert_eq!(index.get(key.as_bytes()), None);
    }
    assert_eq!(index.len(), 0);
}

#[test]
fn test_index_len() {
    let index = Index::new();
    assert_eq!(index.len(), 0);
    for i in 0..5 {
        let key = format!("len-key-{}", i);
        index.replace(key.as_bytes(), i * 100, |_| None);
    }
    assert_eq!(index.len(), 5);
    let key0 = format!("len-key-{}", 0);
    index.replace(key0.as_bytes(), 999, |off| {
        if off == 0 {
            Some(format!("len-key-{}", 0).into_bytes())
        } else {
            None
        }
    });
    assert_eq!(index.len(), 5);
    index.remove(b"len-key-1", |_v| true);
    assert_eq!(index.len(), 4);
}

#[test]
fn test_index_empty_operations() {
    let index = Index::new();
    assert_eq!(index.len(), 0);
    assert_eq!(index.get(b"nonexistent"), None);
    assert_eq!(index.remove(b"nonexistent", |_v| true), None);
}

#[test]
fn test_index_num_shards() {
    let index = Index::new();
    assert_eq!(index.num_shards(), 64);
}

#[test]
fn test_index_collect_all_offsets() {
    let index = Index::new();
    let mut expected = Vec::new();
    for i in 0..200 {
        let key = format!("collect-{:04}", i);
        let offset = i as u64 * 10;
        index.replace(key.as_bytes(), offset, |_| None);
        expected.push(offset);
    }
    let mut collected = index.collect_all_offsets();
    collected.sort_unstable();
    expected.sort_unstable();
    assert_eq!(collected, expected);
    index.remove(b"collect-0000", |_v| true);
    index.remove(b"collect-0050", |_v| true);
    index.remove(b"collect-0199", |_v| true);
    let mut c2 = index.collect_all_offsets();
    c2.sort_unstable();
    assert_eq!(c2.len(), 197);
    assert!(!c2.contains(&0));
    assert!(!c2.contains(&500));
    assert!(!c2.contains(&1990));
}

#[test]
fn test_index_len_after_various_ops() {
    let index = Index::new();
    assert_eq!(index.len(), 0);
    for i in 0..20 {
        let key = format!("varlen-{:04}", i);
        index.replace(key.as_bytes(), i as u64, |_| None);
    }
    assert_eq!(index.len(), 20);
    for i in [0, 5, 10, 15, 19] {
        index.remove(format!("varlen-{:04}", i).as_bytes(), |_v| true);
    }
    assert_eq!(index.len(), 15);
    for i in [0, 5, 10] {
        let key = format!("varlen-{:04}", i);
        index.replace(key.as_bytes(), i as u64 + 1000, |_| None);
    }
    assert_eq!(index.len(), 18);
    index.clear();
    assert_eq!(index.len(), 0);
}

#[test]
fn test_index_reinsert_after_remove() {
    let index = Index::new();
    let key = b"reinsert";
    index.replace(key, 100, |_| None);
    assert_eq!(index.get(key), Some(100));
    index.remove(key, |_v| true);
    assert_eq!(index.get(key), None);
    let result = index.replace(key, 200, |_| None);
    assert!(matches!(result, ReplaceResult::Inserted));
    assert_eq!(index.get(key), Some(200));
    assert_eq!(index.len(), 1);
}

#[test]
fn test_index_empty_remove() {
    let index = Index::new();
    assert_eq!(index.remove(b"anything", |_v| true), None);
    assert_eq!(index.remove(b"", |_v| true), None);
    assert_eq!(index.len(), 0);
    index.replace(b"after-remove", 42, |_| None);
    assert_eq!(index.get(b"after-remove"), Some(42));
}

#[test]
fn test_index_nonexistent_key() {
    let index = Index::new();
    for i in 0..100 {
        let key = format!("existing-{}", i);
        index.replace(key.as_bytes(), i as u64, |_| None);
    }
    assert_eq!(index.get(b"no-such-key"), None);
    assert_eq!(index.get(b""), None);
    assert_eq!(index.get(b"a"), None);
    assert_eq!(index.get(b"xxxxxxxxxxxxxxxxxxxxxxxxxxxx"), None);
    for i in 0..100 {
        assert_eq!(index.get(format!("nonexistent-{}", i).as_bytes()), None);
    }
}

#[test]
fn test_index_duplicate_key_overwrite() {
    let index = Index::new();
    let key = b"dup-key";
    index.replace(key, 10, |_| None);
    assert_eq!(index.len(), 1);
    for new_offset in [20, 30, 40, 50] {
        let prev = new_offset - 10;
        let result = index.replace(key, new_offset, |off| {
            if off == prev {
                Some(b"dup-key".to_vec())
            } else {
                None
            }
        });
        assert!(matches!(result, ReplaceResult::Replaced(_)));
    }
    assert_eq!(index.len(), 1);
    assert_eq!(index.get(key), Some(50));
}

#[test]
fn test_index_key_shard_index_distribution() {
    let index = Index::new();
    let mut counts = vec![0usize; index.num_shards()];
    for i in 0..10000 {
        let key = format!("shard-dist-{:08}", i);
        let si = index.key_shard_index(key.as_bytes());
        assert!(si < index.num_shards());
        counts[si] += 1;
    }
    for (i, &count) in counts.iter().enumerate() {
        assert!(count > 0, "shard {} got 0 keys, distribution is broken", i);
    }
}

/// SLT index/delete/10000 漏删实锤复现：5121 条连续 i64 key 写入后，
/// collect_all_offsets 漏收部分条目（slt sweep：n=5121 时范围扫漏 58 行，
/// 5120 行时不漏）。key 按引擎真实形态 = pk.to_le_bytes()。
#[test]
fn test_collect_all_offsets_5121_no_loss() {
    let index = Index::new();
    // key_verifier 返回 None（模拟偏移处无旧 key）——纯插入路径
    for pk in 0..5121i64 {
        let key = pk.to_le_bytes();
        index.replace(&key, pk as u64 + 1, |_| None);
    }
    let offsets = index.collect_all_offsets();
    assert_eq!(
        offsets.len(),
        5121,
        "collect_all_offsets 应收齐 5121 条；实际 {} 条（漏 {}）",
        offsets.len(),
        5121 - offsets.len()
    );
}

/// replace_batch 路径复现：SLT 单行 INSERT 也走 insert_many → replace_batch。
/// 5121 条经 batch 路径写入后 collect_all_offsets 必须收齐。
#[test]
fn test_collect_all_offsets_5121_batch_no_loss() {
    let index = Index::new();
    for pk in 0..5121i64 {
        let key = pk.to_le_bytes();
        // batch 形态：单元素 slice（与 executor 单行 INSERT 一致）
        index.replace_batch(&[(&key, pk as u64 + 1)], |_| None);
    }
    let offsets = index.collect_all_offsets();
    assert_eq!(
        offsets.len(),
        5121,
        "batch 路径 5121 条 collect_all_offsets 实收 {}（漏 {}）",
        offsets.len(),
        5121 - offsets.len()
    );
}
