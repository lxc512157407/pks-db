//! IndexLru O(1) LRU 链表单元测试（铁律 16：pub(crate)/私有 src/ 内嵌）。
//!
//! 覆盖 IndexLru 全部操作 + 私有 detach 的三分支（head/middle/tail）。
//! IndexLru 是 pub(crate)，tests/ 外部不可达；detach 三分支只能内嵌直达（85.96% 缺口根因）。

use crate::tiered_store::store::core::IndexLru;
use super::TieredStore;
use crate::tiered_store::config::TieredConfig;

// ===== push_back =====

#[test]
fn push_back_first_sets_head_and_tail() {
    let mut lru = IndexLru::new();
    lru.push_back(0);

    assert_eq!(lru.to_vec(), vec![0]);
    assert_eq!(lru.len(), 1);
}

#[test]
fn push_back_appends_in_fifo_order() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);

    assert_eq!(lru.to_vec(), vec![0, 1, 2]);
}

#[test]
fn push_back_duplicate_is_ignored() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(0); // 重复

    assert_eq!(lru.len(), 1, "重复 push_back 应被忽略");
}

// ===== pop_front =====

#[test]
fn pop_front_returns_lru_head() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);

    assert_eq!(lru.pop_front(), Some(0));
    assert_eq!(lru.to_vec(), vec![1]);
}

#[test]
fn pop_front_empty_returns_none() {
    let mut lru = IndexLru::new();

    assert_eq!(lru.pop_front(), None);
}

// ===== touch（detach 三分支）=====

/// detach head 分支：touch 头部节点移到尾部。
#[test]
fn touch_head_moves_to_tail() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);

    lru.touch(0); // head → tail

    assert_eq!(lru.to_vec(), vec![1, 2, 0]);
}

/// detach middle 分支：touch 中间节点移到尾部（前后邻居正确 relink）。
#[test]
fn touch_middle_moves_to_tail() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);

    lru.touch(1); // middle → tail

    assert_eq!(lru.to_vec(), vec![0, 2, 1]);
}

/// touch 已在尾部时是 noop（早返回，不触发 detach）。
#[test]
fn touch_tail_is_noop() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);

    lru.touch(1); // tail，不动

    assert_eq!(lru.to_vec(), vec![0, 1]);
}

/// touch 未知节点忽略。
#[test]
fn touch_unknown_is_ignored() {
    let mut lru = IndexLru::new();
    lru.push_back(0);

    lru.touch(99);

    assert_eq!(lru.to_vec(), vec![0]);
}

// ===== remove（detach 三分支）=====

/// detach middle：remove 中间节点，邻居 prev/next 互相 relink。
#[test]
fn remove_middle_relinks_neighbors() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);

    lru.remove(1);

    assert_eq!(lru.to_vec(), vec![0, 2]);
}

/// detach head：remove 头部，head 更新为 next。
#[test]
fn remove_head_updates_head() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);

    lru.remove(0);

    assert_eq!(lru.to_vec(), vec![1]);
}

/// detach tail：remove 尾部，tail 更新为 prev。
#[test]
fn remove_tail_updates_tail() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);

    lru.remove(2);

    assert_eq!(lru.to_vec(), vec![0, 1]);
    // tail 现在是 1，再 pop 应得 0（head）
    assert_eq!(lru.pop_front(), Some(0));
}

#[test]
fn remove_unknown_is_ignored() {
    let mut lru = IndexLru::new();
    lru.push_back(0);

    lru.remove(99);

    assert_eq!(lru.to_vec(), vec![0]);
}

// ===== iter =====

#[test]
fn iter_yields_head_to_tail_order() {
    let mut lru = IndexLru::new();
    lru.push_back(5);
    lru.push_back(6);
    lru.push_back(7);

    let collected: Vec<usize> = lru.iter().collect();

    assert_eq!(collected, vec![5, 6, 7]);
}

#[test]
fn iter_empty_yields_nothing() {
    let lru = IndexLru::new();

    let collected: Vec<usize> = lru.iter().collect();

    assert!(collected.is_empty());
}

// ===== 综合：touch 后 pop 顺序反映 LRU =====

/// 连续 touch 后，pop_front 按最近最少使用顺序出队。
#[test]
fn lru_order_reflects_touch_history() {
    let mut lru = IndexLru::new();
    lru.push_back(0);
    lru.push_back(1);
    lru.push_back(2);
    // touch(0) 后顺序 [1,2,0]，0 变最近最多使用
    lru.touch(0);

    // pop 顺序应为 LRU：1, 2, 0
    assert_eq!(lru.pop_front(), Some(1));
    assert_eq!(lru.pop_front(), Some(2));
    assert_eq!(lru.pop_front(), Some(0));
    assert_eq!(lru.pop_front(), None);
}

// ===== Cold block lifecycle =====

#[test]
fn cold_gc_evicts_expired_blocks() {
    let mut store = TieredStore::new(TieredConfig::default());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // 插入 3 个 cold block：0 新鲜、1 过期、2 新鲜
    store.record_cold(0, b"h0".to_vec(), now);
    store.record_cold(1, b"h1".to_vec(), now - 100);
    store.record_cold(2, b"h2".to_vec(), now);

    // retention = 50 秒 → 只应删 block 1
    let expired = store.evict_cold_expired(50);
    assert_eq!(expired.len(), 1);
    assert_eq!(expired[0].0, 1);
    assert_eq!(expired[0].1, b"h1".to_vec());

    // 删除后 remove_cold
    for (idx, _) in expired {
        store.remove_cold(idx);
    }
    assert_eq!(store.cold_blocks.len(), 2);
    assert!(store.get_cold_handle(0).is_some());
    assert!(store.get_cold_handle(2).is_some());
}
