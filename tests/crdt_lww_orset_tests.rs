//! CRDT 测试（二）—— LWW-Register 与 OR-Set
//!
//! LWW-Register：最后写入胜出寄存器，依赖 (timestamp, replica_id) 全序做确定性裁决。
//! OR-Set：可观察移除集合，每个 add 携带唯一 tag，删除仅移除已观察到的 tag，
//!         因此「并发 add + remove」时 add 胜出（add-wins）。
//!
//! 对应源码：`src/storage/crdt.rs`、`src/storage/crdt_merge.rs`（OrSet 墓碑管理）。
//! 铁律 16/17：集成测试置于 tests/，AAA 三段式、行为描述命名、精确断言。

use pks_db::storage::crdt::{LwwRegister, OrSet};
use proptest::prelude::*;
use serde_json::json;

// =============================================================================
// LwwRegister（最后写入胜出）
// =============================================================================

/// 新建寄存器完整保存值、时间戳、副本 ID。
#[test]
fn lww_new_preserves_value_timestamp_replica() {
    let reg = LwwRegister::new(json!("hello"), 7, "node-1");

    assert_eq!(reg.value, json!("hello"));
    assert_eq!(reg.timestamp, 7);
    assert_eq!(reg.replica_id, "node-1");
}

/// 时间戳更大者胜出，覆盖本地值。
#[test]
fn lww_merge_higher_timestamp_wins() {
    let mut local = LwwRegister::new(json!("old"), 1, "a");
    let remote = LwwRegister::new(json!("new"), 5, "b");

    local.merge(&remote);

    assert_eq!(local.value, json!("new"));
    assert_eq!(local.timestamp, 5);
    assert_eq!(local.replica_id, "b");
}

/// 时间戳更小者被忽略，本地值不变。
#[test]
fn lww_merge_lower_timestamp_ignored() {
    let mut local = LwwRegister::new(json!("keep"), 5, "a");
    let remote = LwwRegister::new(json!("stale"), 1, "b");

    local.merge(&remote);

    assert_eq!(local.value, json!("keep"));
    assert_eq!(local.timestamp, 5);
    assert_eq!(local.replica_id, "a");
}

/// 时间戳相等时，replica_id 字典序更大者胜出（打破平局的确定性规则）。
#[test]
fn lww_merge_equal_timestamp_larger_replica_id_wins() {
    let mut local = LwwRegister::new(json!("a-val"), 10, "aaa");
    let remote = LwwRegister::new(json!("z-val"), 10, "zzz");

    local.merge(&remote);

    assert_eq!(local.value, json!("z-val"));
    assert_eq!(local.replica_id, "zzz");
}

/// 时间戳相等且对端 replica_id 更小时，本地保留。
#[test]
fn lww_merge_equal_timestamp_smaller_replica_id_ignored() {
    let mut local = LwwRegister::new(json!("z-val"), 10, "zzz");
    let remote = LwwRegister::new(json!("a-val"), 10, "aaa");

    local.merge(&remote);

    assert_eq!(local.value, json!("z-val"));
    assert_eq!(local.replica_id, "zzz");
}

proptest! {
    /// 不变量：LWW merge 在 (timestamp, replica_id) 全序下是确定且交换的——
    /// 无论合并方向，最终状态完全一致。这是 LWW 作为 CRDT 的正确性根基。
    ///
    /// 前置条件：(timestamp, replica_id) 必须唯一标识一次写入。故 a、b 取不相交的
    /// replica_id 区间，保证 (ts,rid) 恒不同（同 ts 时由 rid 打破平局），不生成契约外输入。
    #[test]
    fn lww_merge_is_deterministic_total_order(
        ta in 0u64..1000, ra in 0u8..5u8,
        tb in 0u64..1000, rb in 5u8..10u8,
    ) {
        let a = LwwRegister::new(json!("A"), ta, &format!("r{ra}"));
        let b = LwwRegister::new(json!("B"), tb, &format!("r{rb}"));

        let mut ab = a.clone();
        ab.merge(&b);

        let mut ba = b.clone();
        ba.merge(&a);

        // 两个方向的最终值/时间戳/副本ID 必须完全相同
        prop_assert_eq!(ab.value, ba.value);
        prop_assert_eq!(ab.timestamp, ba.timestamp);
        prop_assert_eq!(ab.replica_id, ba.replica_id);
    }
}

// =============================================================================
// OR-Set（可观察移除集合）—— 基础增删查
// =============================================================================

/// 新建 OR-Set 为空，不含任何元素，无墓碑。
#[test]
fn orset_new_is_empty() {
    let set = OrSet::new();

    assert!(set.elements.is_empty());
    assert_eq!(set.tombstone_count(), 0);
    assert!(!set.contains("anything"));
}

/// add 后元素可见，且 tag 被记录。
#[test]
fn orset_add_makes_element_visible() {
    let mut set = OrSet::new();

    set.add("apple", "t1");

    assert!(set.contains("apple"));
    assert_eq!(set.elements.get("apple").unwrap(), &vec!["t1".to_string()]);
}

/// 同一元素的多次 add 各自携带独立 tag，全部保留。
#[test]
fn orset_add_multiple_tags_accumulates() {
    let mut set = OrSet::new();
    set.add("apple", "t1");
    set.add("apple", "t2");
    set.add("apple", "t3");

    assert!(set.contains("apple"));
    assert_eq!(set.elements.get("apple").unwrap().len(), 3);
}

/// remove 后元素不可见，且被移除的 tag 进入墓碑。
#[test]
fn orset_remove_hides_element_and_tombstones_tags() {
    let mut set = OrSet::new();
    set.add("apple", "t1");
    set.add("apple", "t2");

    set.remove("apple");

    assert!(!set.contains("apple"));
    // 两个 tag 均成为墓碑
    assert_eq!(set.tombstone_count(), 2);
}

/// remove 一个不存在的元素是合法空操作，不 panic、不产生墓碑。
#[test]
fn orset_remove_absent_element_is_safe_noop() {
    let mut set = OrSet::new();

    set.remove("ghost");

    assert!(!set.contains("ghost"));
    assert_eq!(set.tombstone_count(), 0);
}

/// add-wins：删除后再用新 tag 重新添加，元素复活。
/// 这是 OR-Set 区别于普通集合的核心语义——并发删除不会永久吃掉并发添加。
#[test]
fn orset_re_add_with_fresh_tag_resurrects_element() {
    let mut set = OrSet::new();
    set.add("apple", "t1");
    set.remove("apple");

    // 副本 A 已删除；副本 B 并发地用新 tag 重新添加
    set.add("apple", "t2");

    assert!(set.contains("apple"));
    // 旧 tag t1 仍在墓碑中，新 tag t2 存活
    assert_eq!(set.elements.get("apple").unwrap(), &vec!["t2".to_string()]);
    assert_eq!(set.tombstone_count(), 1);
}

/// 不同元素独立存在，互不影响。
#[test]
fn orset_independent_elements_do_not_interfere() {
    let mut set = OrSet::new();
    set.add("a", "ta1");
    set.add("b", "tb1");
    set.add("c", "tc1");

    set.remove("b");

    assert!(set.contains("a"));
    assert!(!set.contains("b"));
    assert!(set.contains("c"));
}
