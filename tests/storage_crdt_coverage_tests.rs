//! CRDT 覆盖率测试 — VectorClock / GCounter / LwwRegister / OrSet
//!
//! 覆盖 src/storage/crdt.rs（289 行）全部公开 API。

use pks_db::storage::crdt::{GCounter, LwwRegister, OrSet, VectorClock};

// ═══════════════════════════════════════════════════════════════════
// VectorClock 测试
// ═══════════════════════════════════════════════════════════════════

/// 新建 VectorClock 应为空
#[test]
fn vector_clock_new_is_empty() {
    let vc = VectorClock::new();
    assert!(vc.clocks.is_empty(), "新 VectorClock 应为空");
}

/// increment 首次调用返回 1
#[test]
fn vector_clock_increment_new_replica_starts_at_one() {
    let mut vc = VectorClock::new();
    let v = vc.increment("agent-1");
    assert_eq!(v, 1, "首次 increment 应返回 1");
    assert_eq!(vc.clocks.get("agent-1"), Some(&1));
}

/// increment 对已存在副本递增
#[test]
fn vector_clock_increment_existing_replica_increases() {
    let mut vc = VectorClock::new();
    vc.increment("agent-1");
    let v = vc.increment("agent-1");
    assert_eq!(v, 2, "第二次 increment 应返回 2");
    assert_eq!(vc.clocks.get("agent-1"), Some(&2));
}

/// 多副本独立递增
#[test]
fn vector_clock_multiple_replicas_independent() {
    let mut vc = VectorClock::new();
    vc.increment("agent-1");
    vc.increment("agent-1");
    vc.increment("agent-2");
    assert_eq!(vc.clocks.get("agent-1"), Some(&2));
    assert_eq!(vc.clocks.get("agent-2"), Some(&1));
}

/// merge 取各副本最大值
#[test]
fn vector_clock_merge_takes_max_per_replica() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    a.increment("agent-1"); // agent-1 = 2

    let mut b = VectorClock::new();
    b.increment("agent-1"); // agent-1 = 1
    b.increment("agent-2"); // agent-2 = 1

    a.merge(&b);
    assert_eq!(a.clocks.get("agent-1"), Some(&2), "merge 应取 max(2,1)=2");
    assert_eq!(a.clocks.get("agent-2"), Some(&1), "merge 应添加新副本");
}

/// merge 添加 self 中不存在的副本
#[test]
fn vector_clock_merge_adds_new_replicas() {
    let mut a = VectorClock::new();
    a.increment("agent-1");

    let mut b = VectorClock::new();
    b.increment("agent-2");
    b.increment("agent-3");

    a.merge(&b);
    assert_eq!(a.clocks.get("agent-2"), Some(&1));
    assert_eq!(a.clocks.get("agent-3"), Some(&1));
}

/// merge 空 VectorClock 为 no-op
#[test]
fn vector_clock_merge_empty_is_noop() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    let snapshot = a.clocks.clone();
    a.merge(&VectorClock::new());
    assert_eq!(a.clocks, snapshot, "merge 空 VC 不应改变自身");
}

/// happens_before：self 在所有维度 <= other 且至少一个严格小于
#[test]
fn vector_clock_happens_before_strictly_less() {
    let mut a = VectorClock::new();
    a.increment("agent-1"); // a: {agent-1: 1}

    let mut b = VectorClock::new();
    b.increment("agent-1");
    b.increment("agent-1"); // b: {agent-1: 2}

    assert!(a.happens_before(&b), "a(1) 应 happen-before b(2)");
}

/// happens_before：self 在某维度大于 other → false
#[test]
fn vector_clock_happens_before_rejects_greater() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    a.increment("agent-1"); // a: {agent-1: 2}

    let mut b = VectorClock::new();
    b.increment("agent-1"); // b: {agent-1: 1}

    assert!(!a.happens_before(&b), "a(2) 不应 happen-before b(1)");
}

/// happens_before：相等不满足（必须严格小于）
#[test]
fn vector_clock_equal_not_happens_before() {
    let mut a = VectorClock::new();
    a.increment("agent-1");

    let mut b = VectorClock::new();
    b.increment("agent-1");

    assert!(!a.happens_before(&b), "相等不应 happen-before");
    assert!(!b.happens_before(&a), "对称检查");
}

/// happens_before：other 有 self 没有的副本 → strictly_less=true → true
#[test]
fn vector_clock_happens_before_other_has_extra_replica() {
    let mut a = VectorClock::new();
    a.increment("agent-1"); // a: {agent-1: 1}

    let mut b = VectorClock::new();
    b.increment("agent-1");
    b.increment("agent-2"); // b: {agent-1: 1, agent-2: 1}

    assert!(
        a.happens_before(&b),
        "other 有 self 缺失的副本，应视为 strictly_less"
    );
}

/// happens_before：self 有 other 没有的副本 → counter > 0 会导致返回 false
#[test]
fn vector_clock_self_has_extra_replica_not_happens_before() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    a.increment("agent-2"); // a: {agent-1: 1, agent-2: 1}

    let mut b = VectorClock::new();
    b.increment("agent-1"); // b: {agent-1: 1}

    // self.agent-2=1 > other.agent-2=0 → counter > other_counter → false
    assert!(!a.happens_before(&b));
}

/// is_concurrent：双方无因果关系且不相等
#[test]
fn vector_clock_is_concurrent_cross_cut() {
    let mut a = VectorClock::new();
    a.increment("agent-1"); // a: {agent-1: 1}

    let mut b = VectorClock::new();
    b.increment("agent-2"); // b: {agent-2: 1}

    assert!(a.is_concurrent(&b), "无共享维度应并发");
    assert!(b.is_concurrent(&a), "对称");
}

/// is_concurrent：相等返回 false
#[test]
fn vector_clock_equal_not_concurrent() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    let b = a.clone();
    assert!(!a.is_concurrent(&b), "相等不应并发");
}

/// is_concurrent：存在 happens-before 关系返回 false
#[test]
fn vector_clock_causal_not_concurrent() {
    let mut a = VectorClock::new();
    a.increment("agent-1"); // a: {agent-1: 1}

    let mut b = VectorClock::new();
    b.increment("agent-1");
    b.increment("agent-1"); // b: {agent-1: 2}

    assert!(!a.is_concurrent(&b), "存在因果关系不应并发");
}

/// PartialEq 基于 clocks HashMap 相等
#[test]
fn vector_clock_partial_eq() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    let mut b = VectorClock::new();
    b.increment("agent-1");
    assert_eq!(a, b, "相同 clocks 应相等");

    a.increment("agent-2");
    assert_ne!(a, b, "不同 clocks 应不等");
}

/// Default derive 创建空 VectorClock
#[test]
fn vector_clock_default_is_empty() {
    let vc: VectorClock = Default::default();
    assert!(vc.clocks.is_empty());
}

/// Clone 独立性
#[test]
fn vector_clock_clone_independent() {
    let mut a = VectorClock::new();
    a.increment("agent-1");
    let mut b = a.clone();
    b.increment("agent-1");
    assert_eq!(a.clocks.get("agent-1"), Some(&1));
    assert_eq!(b.clocks.get("agent-1"), Some(&2));
}

// ═══════════════════════════════════════════════════════════════════
// GCounter 测试
// ═══════════════════════════════════════════════════════════════════

/// new 创建空计数器
#[test]
fn gcounter_new_is_empty() {
    let gc = GCounter::new();
    assert!(gc.counts.is_empty());
    assert_eq!(gc.value(), 0);
}

/// Default 等价于 new
#[test]
fn gcounter_default_equals_new() {
    let a = GCounter::new();
    let b: GCounter = Default::default();
    assert!(a.counts.is_empty());
    assert!(b.counts.is_empty());
    assert_eq!(a.value(), b.value());
}

/// increment 首次调用返回 1
#[test]
fn gcounter_increment_new_replica_starts_at_one() {
    let mut gc = GCounter::new();
    let v = gc.increment("agent-1");
    assert_eq!(v, 1);
}

/// increment 递增已存在副本
#[test]
fn gcounter_increment_existing_replica_increases() {
    let mut gc = GCounter::new();
    gc.increment("agent-1");
    gc.increment("agent-1");
    gc.increment("agent-1");
    assert_eq!(gc.counts.get("agent-1"), Some(&3));
}

/// value 对所有副本计数求和
#[test]
fn gcounter_value_sums_all_counts() {
    let mut gc = GCounter::new();
    gc.increment("agent-1");
    gc.increment("agent-1");
    gc.increment("agent-2");
    gc.increment("agent-3");
    assert_eq!(gc.value(), 4);
}

/// merge 取各副本最大值
#[test]
fn gcounter_merge_takes_max() {
    let mut a = GCounter::new();
    a.increment("agent-1");
    a.increment("agent-1"); // agent-1=2

    let mut b = GCounter::new();
    b.increment("agent-1"); // agent-1=1
    b.increment("agent-2"); // agent-2=1

    a.merge(&b);
    assert_eq!(a.counts.get("agent-1"), Some(&2), "max(2,1)=2");
    assert_eq!(a.counts.get("agent-2"), Some(&1));
    assert_eq!(a.value(), 3);
}

/// merge 空 GCounter 为 no-op
#[test]
fn gcounter_merge_empty_is_noop() {
    let mut gc = GCounter::new();
    gc.increment("agent-1");
    let snapshot = gc.counts.clone();
    gc.merge(&GCounter::new());
    assert_eq!(gc.counts, snapshot);
}

/// 多副本并行递增后 merge 正确合并
#[test]
fn gcounter_parallel_increment_merge() {
    let mut a = GCounter::new();
    a.increment("agent-1");
    a.increment("agent-1");

    let mut b = GCounter::new();
    b.increment("agent-2");
    b.increment("agent-2");
    b.increment("agent-2");

    a.merge(&b);
    assert_eq!(a.value(), 5);
}

/// Serialize / Deserialize roundtrip
#[test]
fn gcounter_serde_roundtrip() {
    let mut gc = GCounter::new();
    gc.increment("agent-1");
    gc.increment("agent-1");
    gc.increment("agent-2");

    let json = serde_json::to_string(&gc).expect("序列化失败");
    let restored: GCounter = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.value(), gc.value());
    assert_eq!(restored.counts.get("agent-1"), Some(&2));
    assert_eq!(restored.counts.get("agent-2"), Some(&1));
}

// ═══════════════════════════════════════════════════════════════════
// LwwRegister 测试
// ═══════════════════════════════════════════════════════════════════

/// new 正确设置所有字段
#[test]
fn lww_register_new_sets_fields() {
    let val = serde_json::json!({"key": "value"});
    let reg = LwwRegister::new(val.clone(), 42, "agent-1");
    assert_eq!(reg.value, val);
    assert_eq!(reg.timestamp, 42);
    assert_eq!(reg.replica_id, "agent-1");
}

/// merge：更高时间戳胜出
#[test]
fn lww_register_merge_higher_timestamp_wins() {
    let mut reg = LwwRegister::new(serde_json::json!("old"), 10, "agent-1");
    let other = LwwRegister::new(serde_json::json!("new"), 20, "agent-2");
    reg.merge(&other);
    assert_eq!(reg.value, serde_json::json!("new"));
    assert_eq!(reg.timestamp, 20);
    assert_eq!(reg.replica_id, "agent-2");
}

/// merge：更低时间戳不覆盖
#[test]
fn lww_register_merge_lower_timestamp_loses() {
    let mut reg = LwwRegister::new(serde_json::json!("new"), 20, "agent-1");
    let other = LwwRegister::new(serde_json::json!("old"), 10, "agent-2");
    reg.merge(&other);
    assert_eq!(reg.value, serde_json::json!("new"));
    assert_eq!(reg.timestamp, 20);
    assert_eq!(reg.replica_id, "agent-1");
}

/// merge：相同时间戳，replica_id 字典序大者胜出
#[test]
fn lww_register_merge_same_timestamp_replica_id_wins() {
    let mut reg = LwwRegister::new(serde_json::json!("a"), 10, "agent-a");
    let other = LwwRegister::new(serde_json::json!("b"), 10, "agent-b");
    reg.merge(&other);
    assert_eq!(reg.value, serde_json::json!("b"));
    assert_eq!(reg.replica_id, "agent-b");
}

/// merge：相同时间戳，replica_id 字典序小者保留原值
#[test]
fn lww_register_merge_same_timestamp_replica_id_loses() {
    let mut reg = LwwRegister::new(serde_json::json!("b"), 10, "agent-b");
    let other = LwwRegister::new(serde_json::json!("a"), 10, "agent-a");
    reg.merge(&other);
    assert_eq!(reg.value, serde_json::json!("b"));
    assert_eq!(reg.replica_id, "agent-b");
}

/// LwwRegister 支持多种 Value 类型
#[test]
fn lww_register_various_value_types() {
    let str_reg = LwwRegister::new(serde_json::json!("hello"), 1, "a");
    assert!(str_reg.value.is_string());

    let num_reg = LwwRegister::new(serde_json::json!(42), 1, "a");
    assert!(num_reg.value.is_number());

    let bool_reg = LwwRegister::new(serde_json::json!(true), 1, "a");
    assert!(bool_reg.value.is_boolean());

    let arr_reg = LwwRegister::new(serde_json::json!([1, 2, 3]), 1, "a");
    assert!(arr_reg.value.is_array());

    let null_reg = LwwRegister::new(serde_json::Value::Null, 1, "a");
    assert!(null_reg.value.is_null());
}

/// Serialize / Deserialize roundtrip
#[test]
fn lww_register_serde_roundtrip() {
    let reg = LwwRegister::new(serde_json::json!({"nested": [1, 2]}), 99, "agent-x");
    let json = serde_json::to_string(&reg).expect("序列化失败");
    let restored: LwwRegister = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.value, reg.value);
    assert_eq!(restored.timestamp, 99);
    assert_eq!(restored.replica_id, "agent-x");
}

// ═══════════════════════════════════════════════════════════════════
// OrSet 测试
// ═══════════════════════════════════════════════════════════════════

/// new 创建默认值
#[test]
fn orset_new_defaults() {
    let os = OrSet::new();
    assert!(os.elements.is_empty());
    assert!(os.tombstones.is_empty());
    assert_eq!(os.max_tombstones, 4096);
    assert_eq!(os.tombstone_ttl_secs, 0);
}

/// Default 等价于 new
#[test]
fn orset_default_equals_new() {
    let a = OrSet::new();
    let b: OrSet = Default::default();
    assert_eq!(a.max_tombstones, b.max_tombstones);
    assert_eq!(a.tombstone_ttl_secs, b.tombstone_ttl_secs);
}

/// with_tombstone_ttl 设置过期时间
#[test]
fn orset_with_tombstone_ttl() {
    let os = OrSet::new().with_tombstone_ttl(3600);
    assert_eq!(os.tombstone_ttl_secs, 3600);
}

/// add 添加元素后 contains 返回 true
#[test]
fn orset_add_element_then_contains() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    assert!(os.contains("foo"));
}

/// add 相同元素不同 tag
#[test]
fn orset_add_same_element_multiple_tags() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    os.add("foo", "tag-2");
    assert!(os.contains("foo"));
    // 两个 tag 都在
    let tags = os.elements.get("foo").expect("foo 存在");
    assert!(tags.contains(&"tag-1".to_string()));
    assert!(tags.contains(&"tag-2".to_string()));
}

/// add 清除该 tag 的墓碑后添加
#[test]
fn orset_add_clears_tombstone_for_tag() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    os.remove("foo"); // tag-1 → tombstone
    assert!(!os.contains("foo"));

    // 重新用同一个 tag 添加应先移除墓碑
    os.add("foo", "tag-1");
    assert!(os.contains("foo"));
    // tombstone 应被清除
    let tombstoned = os.tombstones.iter().any(|(t, _)| t == "tag-1");
    assert!(!tombstoned, "tag-1 墓碑应在添加后被清除");
}

/// remove 移除元素后 contains 返回 false
#[test]
fn orset_remove_element_not_contains() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    os.remove("foo");
    assert!(!os.contains("foo"));
}

/// remove 不存在的元素是 no-op
#[test]
fn orset_remove_nonexistent_is_noop() {
    let mut os = OrSet::new();
    os.add("bar", "tag-1");
    os.remove("foo"); // 不存在
    assert!(os.contains("bar"), "已存在元素不受影响");
    assert!(os.tombstones.is_empty(), "不应产生墓碑");
}

/// contains 在元素存在但 tags 为空时返回 false（通过 remove 归零）
#[test]
fn orset_contains_false_when_tags_empty() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    os.remove("foo");
    // 元素已从 elements 中移除
    assert!(!os.elements.contains_key("foo"));
    assert!(!os.contains("foo"));
}

/// remove 产生墓碑
#[test]
fn orset_remove_produces_tombstones() {
    let mut os = OrSet::new();
    os.add("foo", "tag-1");
    os.add("foo", "tag-2");
    assert_eq!(os.tombstones.len(), 0);
    os.remove("foo");
    assert_eq!(os.tombstones.len(), 2);
    let tags: Vec<_> = os.tombstones.iter().map(|(t, _)| t.clone()).collect();
    assert!(tags.contains(&"tag-1".to_string()));
    assert!(tags.contains(&"tag-2".to_string()));
}

/// remove 触发 GC 当墓碑超过 max_tombstones（4096）
#[test]
fn orset_remove_triggers_gc_when_exceeding_max() {
    // 使用较小的 max_tombstones 验证 GC 行为
    // 直接构造来设置较小的上限
    let mut os = OrSet {
        elements: std::collections::HashMap::new(),
        tombstones: Vec::new(),
        max_tombstones: 5,
        tombstone_ttl_secs: 0,
    };
    // 添加并移除足够多的元素以触发 GC
    for i in 0..7 {
        let tag = format!("tag-{}", i);
        os.add("elem", &tag);
        os.remove("elem");
    }
    // GC 后墓碑数不应超过 max_tombstones
    assert!(
        os.tombstones.len() <= os.max_tombstones,
        "GC 后墓碑数({}) 不应超过上限({})",
        os.tombstones.len(),
        os.max_tombstones
    );
}

/// merge 合并其他 OrSet 的元素
#[test]
fn orset_merge_adds_other_elements() {
    let mut a = OrSet::new();
    a.add("foo", "tag-a");

    let mut b = OrSet::new();
    b.add("bar", "tag-b");

    a.merge(&b);
    assert!(a.contains("foo"));
    assert!(a.contains("bar"));
}

/// merge 尊重墓碑（跳过已删除的 tag）
#[test]
fn orset_merge_respects_tombstones() {
    let mut a = OrSet::new();
    a.add("foo", "tag-1");
    a.remove("foo"); // tag-1 → tombstone

    let mut b = OrSet::new();
    b.add("foo", "tag-1"); // 用已被墓碑的 tag 添加

    a.merge(&b);
    // tag-1 是墓碑，不应被合并进来
    assert!(!a.contains("foo"), "墓碑 tag 不应被合并");
}

/// merge 合并墓碑（保留较新的时间戳）
#[test]
fn orset_merge_merges_tombstones() {
    let mut a = OrSet::new();
    a.add("foo", "tag-1");
    a.remove("foo");
    // 获取第一个墓碑的时间戳
    let ts_a = a.tombstones[0].1;

    // 用较新的时间戳构造另一个 OrSet
    let mut b = OrSet::new();
    b.tombstones.push(("tag-1".to_string(), ts_a + 100));
    // 同时添加一个新元素
    b.add("bar", "tag-2");

    a.merge(&b);
    // tag-1 墓碑时间戳应更新为较新的
    let ts_after: u64 = a
        .tombstones
        .iter()
        .find(|(t, _)| t == "tag-1")
        .map(|(_, ts)| *ts)
        .unwrap();
    assert!(ts_after >= ts_a + 100, "墓碑时间戳应更新为较新值");
}

/// merge 处理 GC（来自 b 的墓碑触发）
#[test]
fn orset_merge_triggers_gc() {
    let mut a = OrSet {
        elements: std::collections::HashMap::new(),
        tombstones: Vec::new(),
        max_tombstones: 3,
        tombstone_ttl_secs: 0,
    };
    // a 已有 2 个墓碑
    a.tombstones.push(("t1".to_string(), 1));
    a.tombstones.push(("t2".to_string(), 1));

    // b 有 2 个墓碑
    let mut b = OrSet {
        elements: std::collections::HashMap::new(),
        tombstones: Vec::new(),
        max_tombstones: 3,
        tombstone_ttl_secs: 0,
    };
    b.tombstones.push(("t3".to_string(), 1));
    b.tombstones.push(("t4".to_string(), 1));

    a.merge(&b);
    assert!(a.tombstones.len() <= a.max_tombstones, "merge 后应触发 GC");
}

/// merge 时先清理本地元素的墓碑再合并 remote
#[test]
fn orset_merge_b88_fix_clears_local_tombstones_first() {
    let mut a = OrSet::new();
    a.add("foo", "tag-1");
    a.remove("foo"); // tag-1 tombstoned

    let mut b = OrSet::new();
    b.add("foo", "tag-1");
    b.add("foo", "tag-2");

    // merge 后 tag-1 是墓碑应被跳过，但 tag-2 应被添加
    a.merge(&b);
    assert!(a.contains("foo"), "tag-2 未被墓碑影响，应导致元素存在");
    let tags = a.elements.get("foo").expect("foo 应存在");
    assert!(
        !tags.contains(&"tag-1".to_string()),
        "墓碑 tag-1 不应在元素中"
    );
    assert!(tags.contains(&"tag-2".to_string()), "tag-2 应在元素中");
}

/// merge 跳过重复 tag
#[test]
fn orset_merge_skips_duplicate_tags() {
    let mut a = OrSet::new();
    a.add("foo", "tag-1");

    let mut b = OrSet::new();
    b.add("foo", "tag-1"); // 重复 tag

    a.merge(&b);
    let tags = a.elements.get("foo").expect("foo 应存在");
    // tag-1 只出现一次
    assert_eq!(tags.iter().filter(|t| *t == "tag-1").count(), 1);
}

/// Serialize / Deserialize roundtrip
#[test]
fn orset_serde_roundtrip() {
    let mut os = OrSet::new().with_tombstone_ttl(7200);
    os.add("foo", "tag-1");
    os.add("bar", "tag-2");
    os.remove("bar");

    let json = serde_json::to_string(&os).expect("序列化失败");
    let restored: OrSet = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.max_tombstones, os.max_tombstones);
    assert_eq!(restored.tombstone_ttl_secs, os.tombstone_ttl_secs);
    assert!(restored.contains("foo"));
    assert!(!restored.contains("bar"));
}

/// serde：tombstone_ttl_secs 使用 #[serde(default)] 的旧数据兼容
#[test]
fn orset_serde_backward_compatible_no_ttl_field() {
    let old_json = r#"{"elements":{"k":["t"]},"tombstones":[],"max_tombstones":4096}"#;
    let os: OrSet = serde_json::from_str(old_json).expect("旧格式反序列化");
    assert_eq!(os.tombstone_ttl_secs, 0, "缺失 ttl 字段应默认为 0");
    assert!(os.contains("k"));
}

/// Clone 独立性
#[test]
fn orset_clone_independent() {
    let mut a = OrSet::new();
    a.add("foo", "tag-1");
    let mut b = a.clone();
    b.add("bar", "tag-2");
    assert!(a.contains("foo"));
    assert!(!a.contains("bar"), "clone 的修改不应影响原对象");
    assert!(b.contains("bar"));
}

/// 空 OrSet contains 任何元素返回 false
#[test]
fn orset_empty_contains_always_false() {
    let os = OrSet::new();
    assert!(!os.contains("anything"));
    assert!(!os.contains(""));
}

/// Debug 格式包含关键字段
#[test]
fn orset_debug_format() {
    let mut os = OrSet::new();
    os.add("x", "t");
    let debug = format!("{:?}", os);
    assert!(debug.contains("OrSet"), "Debug 应包含类型名");
    assert!(debug.contains("x"), "Debug 应包含元素");
}
