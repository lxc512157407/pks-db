//! hash_index.rs + hash_index_write.rs 覆盖率测试
//!
//! 对标：
//! - src/storage/bitcask/index/hash_index.rs：Index 读操作（get/len/is_empty/clear/
//!   collect_all_offsets/iter_entries/for_each_entry/key_shard_index/num_shards）
//! - src/storage/bitcask/index/hash_index_write.rs：Index 写操作（replace/remove）
//!
//! 测试策略：
//! - replace：empty 插入、同 key 覆盖（Replaced）、key_verifier None 路径（invalid 记录）
//! - remove：存在 → Some、不存在 → None、key_verifier false 跳过
//! - get：命中 OCCUPIED、未命中 EMPTY、tombstone 之后插入复用
//! - 容量与统计：len/is_empty/clear/collect_all_offsets/iter_entries/for_each_entry

use pks_db::storage::bitcask::index::{Index, ReplaceResult};

// ═══════════════════════════════════════════════════════════════
// 基本构造与元数据
// ═══════════════════════════════════════════════════════════════

/// new() 应构造空索引，len=0、is_empty=true、num_shards=64。
#[test]
fn new_index_is_empty_with_64_shards() {
    let idx = Index::new();

    assert_eq!(idx.len(), 0);
    assert!(idx.is_empty());
    assert_eq!(idx.num_shards(), 64, "应有 64 个分片");
}

/// Default::default() 与 new() 等价。
#[test]
fn default_matches_new() {
    let d = <Index as Default>::default();
    let n = Index::new();

    assert_eq!(d.len(), n.len());
    assert_eq!(d.num_shards(), n.num_shards());
}

/// key_shard_index 对相同 key 应稳定，且 < num_shards。
#[test]
fn key_shard_index_is_stable_and_bounded() {
    let idx = Index::new();
    let key = b"hello";

    let s1 = idx.key_shard_index(key);
    let s2 = idx.key_shard_index(key);

    assert_eq!(s1, s2, "相同 key 应映射到相同分片");
    assert!(s1 < idx.num_shards(), "分片索引应 < num_shards");
}

// ═══════════════════════════════════════════════════════════════
// replace 写入路径
// ═══════════════════════════════════════════════════════════════

/// replace 在空索引上应返回 Inserted，且后续 get 命中。
#[test]
fn replace_on_empty_returns_inserted_and_get_hits() {
    let idx = Index::new();
    let key = b"k1";

    let r = idx.replace(key, 100, |_| None);

    assert!(matches!(r, ReplaceResult::Inserted), "空索引应 Inserted");
    assert_eq!(idx.get(key), Some(100), "插入后 get 应命中");
    assert_eq!(idx.len(), 1);
    assert!(!idx.is_empty());
}

/// replace 同 key 应返回 Replaced(old_offset)，且更新 offset。
#[test]
fn replace_same_key_returns_replaced_with_old_offset() {
    let idx = Index::new();
    let key = b"dup";

    // 第一次插入
    let r1 = idx.replace(key, 10, |_| None);
    assert!(matches!(r1, ReplaceResult::Inserted));

    // 第二次：key_verifier 返回相同 key → Replaced(10)
    let r2 = idx.replace(key, 20, |off| {
        assert_eq!(off, 10, "verifier 应收到旧 offset");
        Some(b"dup".to_vec())
    });
    match r2 {
        ReplaceResult::Replaced(old) => assert_eq!(old, 10),
        other => panic!("期望 Replaced(10)，实际 {:?}", other),
    }

    assert_eq!(idx.get(key), Some(20), "get 应返回新 offset");
    assert_eq!(idx.len(), 1, "同 key 覆盖不应增长 len");
}

/// replace 当 key_verifier 返回 None（记录失效）时应走 Replaced 路径。
#[test]
fn replace_when_existing_record_invalidated_takes_shortcut() {
    let idx = Index::new();
    let key = b"k_invalid";

    let _ = idx.replace(key, 5, |_| None);
    // 第二次：verifier 返回 None（offset 处记录已失效）→ 直接 Replaced
    let r = idx.replace(key, 99, |_| None);
    match r {
        ReplaceResult::Replaced(old) => assert_eq!(old, 5),
        other => panic!("期望 Replaced(5)，实际 {:?}", other),
    }
    assert_eq!(idx.get(key), Some(99));
}

// ═══════════════════════════════════════════════════════════════
// remove 删除路径
// ═══════════════════════════════════════════════════════════════

/// remove 已存在的 key 应返回旧 offset，且 get 不再命中。
#[test]
fn remove_existing_key_returns_old_offset_and_clears() {
    let idx = Index::new();
    let key = b"rm_me";

    let _ = idx.replace(key, 42, |_| None);
    let old = idx.remove(key, |off| off == 42);

    assert_eq!(old, Some(42));
    assert_eq!(idx.get(key), None, "remove 后 get 应 None");
    assert_eq!(idx.len(), 0);
}

/// remove 不存在的 key 应返回 None。
#[test]
fn remove_nonexistent_key_returns_none() {
    let idx = Index::new();

    let old = idx.remove(b"ghost", |_| true);

    assert_eq!(old, None);
}

/// remove 当 key_verifier 返回 false（offset 不匹配）应跳过，最终返回 None。
#[test]
fn remove_when_verifier_returns_false_returns_none() {
    let idx = Index::new();
    let key = b"verifiable";

    let _ = idx.replace(key, 7, |_| None);
    // verifier 否认该 offset → 视为不匹配
    let old = idx.remove(key, |_| false);

    assert_eq!(old, None, "verifier 否认时应返回 None");
    assert_eq!(idx.get(key), Some(7), "原 key 仍应存在");
}

// ═══════════════════════════════════════════════════════════════
// 批量与遍历
// ═══════════════════════════════════════════════════════════════

/// 多 key 插入后 len 应正确，collect_all_offsets 应返回全部 offset。
#[test]
fn multiple_keys_insert_len_and_collect_offsets() {
    let idx = Index::new();
    let keys: Vec<Vec<u8>> = (0..10).map(|i| format!("key_{i}").into_bytes()).collect();

    for (i, k) in keys.iter().enumerate() {
        let r = idx.replace(k, i as u64, |_| None);
        assert!(
            matches!(r, ReplaceResult::Inserted),
            "key {} 应 Inserted",
            i
        );
    }

    assert_eq!(idx.len(), 10);
    let mut offsets = idx.collect_all_offsets();
    offsets.sort();
    assert_eq!(offsets, (0..10).collect::<Vec<u64>>());
}

/// iter_entries 应返回全部 (hash, offset) 对。
#[test]
fn iter_entries_returns_all_hash_offset_pairs() {
    let idx = Index::new();
    let _ = idx.replace(b"a", 1, |_| None);
    let _ = idx.replace(b"b", 2, |_| None);
    let _ = idx.replace(b"c", 3, |_| None);

    let mut entries = idx.iter_entries();
    entries.sort_by_key(|(_, off)| *off);

    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0].1, 1);
    assert_eq!(entries[1].1, 2);
    assert_eq!(entries[2].1, 3);
}

/// for_each_entry 回调应被每个 OCCUPIED/overflow 条目各调用一次。
#[test]
fn for_each_entry_invokes_callback_for_each_entry() {
    let idx = Index::new();
    let _ = idx.replace(b"x1", 100, |_| None);
    let _ = idx.replace(b"x2", 200, |_| None);

    let mut count = 0;
    let mut offsets = Vec::new();
    idx.for_each_entry(|_k, off| {
        count += 1;
        offsets.push(off);
    });

    offsets.sort();
    assert_eq!(count, 2);
    assert_eq!(offsets, vec![100, 200]);
}

// ═══════════════════════════════════════════════════════════════
// clear 重置
// ═══════════════════════════════════════════════════════════════

/// clear 应清空所有条目，len=0、is_empty=true、get 全 None。
#[test]
fn clear_resets_all_entries() {
    let idx = Index::new();
    let _ = idx.replace(b"a", 1, |_| None);
    let _ = idx.replace(b"b", 2, |_| None);
    let _ = idx.replace(b"c", 3, |_| None);
    assert_eq!(idx.len(), 3);

    idx.clear();

    assert_eq!(idx.len(), 0);
    assert!(idx.is_empty());
    assert_eq!(idx.get(b"a"), None);
    assert_eq!(idx.get(b"b"), None);
    assert_eq!(idx.get(b"c"), None);
    assert!(idx.collect_all_offsets().is_empty());
}

/// clear 后可以重新插入新 key（索引仍可用）。
#[test]
fn clear_allows_subsequent_inserts() {
    let idx = Index::new();
    let _ = idx.replace(b"old", 1, |_| None);
    idx.clear();

    let r = idx.replace(b"new", 99, |_| None);

    assert!(matches!(r, ReplaceResult::Inserted));
    assert_eq!(idx.get(b"new"), Some(99));
    assert_eq!(idx.len(), 1);
}
