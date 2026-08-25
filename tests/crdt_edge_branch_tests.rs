//! CRDT 测试（五）—— 边界与未覆盖分支精确补盲
//!
//! 依据 lcov 报告逐分支补齐，每个用例对应一个独立分支维度或边界：
//!   - VectorClock::happens_before：other 引入 self 没有的副本
//!   - GCounter / OrSet 的 Default 实现等价于 new()
//!   - OrSet::remove 墓碑超上限时自动 GC（H65）
//!   - OrSet::merge 同 tag 墓碑保留更新时间戳
//!   - OrSet::merge 合并后墓碑超上限时自动 GC（H65）
//!   - gc_tombstones 的 TTL 过期分支
//!
//! 注：crdt_merge.rs gc_tombstones 末尾的 max-cap sort+drain 分支在合法（唯一 tag）
//! 输入下不可达——存活元素 tag 集合与墓碑 tag 集合恒不相交，active_tags.retain 会先清空
//! 墓碑，使 len > max 永不成立。按铁律十（死代码调查）记为待审议项，不构造非法态强盖。

use pks_db::storage::crdt::{GCounter, OrSet, VectorClock};

/// happens_before：other 拥有 self 没有的副本时，self 严格 happen-before other。
#[test]
fn vectorclock_happens_before_when_other_introduces_new_replica() {
    let mut a = VectorClock::new();
    a.increment("a"); // {a:1}

    let mut b = VectorClock::new();
    b.increment("a"); // {a:1}
    b.increment("b"); // b 引入 a 没有的副本

    // a 的所有分量 <= b，且 b 多一个副本 → a 因果先于 b
    assert!(a.happens_before(&b));
    assert!(!b.happens_before(&a));
}

/// Default 实现必须等价于 new()（GCounter 与 OrSet 两个 Default impl）。
#[test]
fn default_constructors_match_new() {
    let g_default = GCounter::default();
    let g_new = GCounter::new();
    assert_eq!(g_default.value(), g_new.value());
    assert!(g_default.counts.is_empty());

    let o_default = OrSet::default();
    assert_eq!(o_default.tombstone_count(), 0);
    assert!(o_default.elements.is_empty());
}

/// OrSet::remove 在墓碑数超过上限时自动触发 GC（H65 自动回收分支）。
#[test]
fn orset_remove_auto_gc_triggers_when_tombstones_exceed_max() {
    let mut set = OrSet::new();
    set.max_tombstones = 1; // 压低上限强制触发

    set.add("x", "t1");
    set.remove("x");
    set.add("y", "t2");
    set.remove("y"); // 第 2 个墓碑 > 上限 1 → 触发 gc_tombstones(1)

    // 修复后：真墓碑保留，drain 按上限裁到 1（不再全清）
    assert_eq!(set.tombstone_count(), 1);
    assert!(!set.contains("x"));
    assert!(!set.contains("y"));
}

/// OrSet::merge：同一 tag 两端均有墓碑时，保留更新的时间戳（墓碑版本推进分支）。
#[test]
fn orset_merge_keeps_newer_timestamp_for_same_tombstoned_tag() {
    let mut a = OrSet::new();
    a.tombstones.push(("t1".to_string(), 100));

    let mut b = OrSet::new();
    b.tombstones.push(("t1".to_string(), 200)); // 同 tag，时间戳更新

    a.merge(&b);

    let ts = a.tombstones.iter().find(|(t, _)| t == "t1").unwrap().1;
    assert_eq!(ts, 200);
}

/// OrSet::merge 合并后墓碑数超过上限时自动触发 GC（H65 merge 后回收分支）。
#[test]
fn orset_merge_auto_gc_triggers_when_tombstones_exceed_max() {
    let mut a = OrSet::new();
    a.max_tombstones = 1;
    a.tombstones.push(("t1".to_string(), 100));

    let mut b = OrSet::new();
    b.tombstones.push(("t2".to_string(), 200));

    a.merge(&b); // 合并后 2 个墓碑 > 上限 1 → 触发 gc，丢最旧的 (t1,100)

    // 修复后：裁到上限 1，保留更新的 (t2,200)
    assert_eq!(a.tombstone_count(), 1);
    assert_eq!(a.tombstones[0].1, 200);
}

/// gc_tombstones 的 TTL 分支：age >= ttl 的过期墓碑被清除。
#[test]
fn orset_gc_ttl_drops_expired_tombstones() {
    let mut set = OrSet::new().with_tombstone_ttl(100);
    // 手工放入古老时间戳墓碑（ts=1，远早于当前 Unix 秒）→ 过期
    set.tombstones.push(("t1".to_string(), 1));

    set.gc_tombstones(4096);

    assert_eq!(set.tombstone_count(), 0);
}

/// 回归守护：gc_tombstones 不得清空真墓碑——否则与「仍持有已删除元素」的滞后副本
/// merge 会复活该元素，破坏 CRDT 收敛。
///
/// 此测试曾用于证实 bug（复活确实发生）；修复 active_tags.retain 条件翻转后，
/// 真墓碑被保留，x 不再复活。若此断言失败，说明墓碑 GC 回归了。
#[test]
fn orset_deleted_element_not_resurrected_after_gc_and_lagged_merge() {
    // 副本 A：添加 x(t1) 后删除 → 墓碑 t1
    let mut a = OrSet::new();
    a.add("x", "t1");
    a.remove("x");
    assert!(!a.contains("x"));

    a.gc_tombstones(4096);
    // 修复后：真墓碑被保留（不再被清空）
    assert_eq!(a.tombstone_count(), 1);

    // 滞后副本 B：从未收到删除，仍持有 x:[t1]
    let mut b = OrSet::new();
    b.add("x", "t1");

    a.merge(&b);

    // t1 墓碑仍在 → B 的 t1 被过滤 → x 不复活
    assert!(!a.contains("x"), "墓碑保留后，滞后副本不得复活已删除元素");
}

/// drain 分支（修复前为死代码）：墓碑数超过上限时按时间戳丢最旧，收敛到上限。
#[test]
fn orset_gc_drains_oldest_tombstones_down_to_cap() {
    let mut set = OrSet::new();
    // 手工放入 5 个墓碑，时间戳递增（ts 越小越旧）
    for i in 0..5u64 {
        set.tombstones.push((format!("t{i}"), i));
    }

    set.gc_tombstones(3);

    // 丢最旧 2 个（ts 0,1），保留 ts 2,3,4
    assert_eq!(set.tombstone_count(), 3);
    let kept_ts: Vec<u64> = set.tombstones.iter().map(|(_, ts)| *ts).collect();
    assert_eq!(kept_ts, vec![2, 3, 4]);
}
