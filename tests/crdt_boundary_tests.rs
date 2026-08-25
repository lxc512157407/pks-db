//! CRDT 边界/异常驱动测试 — ROUND-BugHunt-02
//!
//! 目标：验证 VectorClock、GCounter、LwwRegister、OrSet、merge_data 的边界正确性。
//! 重点测试因果序、合并幂等性、墓碑管理。

use pks_db::storage::crdt::{GCounter, LwwRegister, OrSet, VectorClock, merge_data};
use serde_json::json;

// ────────────────────── VectorClock ──────────────────────

/// 空 VectorClock happens_before 非空 VectorClock
#[test]
fn empty_vc_happens_before_non_empty() {
    let empty = VectorClock::new();
    let mut other = VectorClock::new();
    other.increment("a");

    assert!(
        empty.happens_before(&other),
        "空 VC 应 happen-before 非空 VC"
    );
    assert!(
        !other.happens_before(&empty),
        "非空 VC 不应 happen-before 空 VC"
    );
}

/// 两个空 VectorClock 不存在因果关系
#[test]
fn two_empty_vcs_no_causality() {
    let a = VectorClock::new();
    let b = VectorClock::new();
    assert!(!a.happens_before(&b), "两个空 VC 不应存在 happens_before");
    assert!(!b.happens_before(&a));
}

/// 相同 VectorClock 不存在 happens_before
#[test]
fn identical_vcs_no_happens_before() {
    let mut a = VectorClock::new();
    a.increment("a");
    let b = a.clone();
    assert!(!a.happens_before(&b), "相同 VC 不应 happens_before");
}

/// 线性递增序列的因果序
#[test]
fn linear_increment_causality() {
    let mut a = VectorClock::new();
    a.increment("r1"); // {r1: 1}

    let mut b = a.clone();
    b.increment("r1"); // {r1: 2}

    assert!(a.happens_before(&b), "[r1:1] 应 happen-before [r1:2]");
    assert!(!b.happens_before(&a));
}

/// 并发 VectorClock（不同副本）
#[test]
fn concurrent_vcs_different_replicas() {
    let mut a = VectorClock::new();
    a.increment("r1"); // {r1: 1}

    let mut b = VectorClock::new();
    b.increment("r2"); // {r2: 1}

    assert!(a.is_concurrent(&b), "[r1:1] 与 [r2:1] 应并发");
    assert!(b.is_concurrent(&a));
}

/// merge 取各副本最大值
#[test]
fn vc_merge_takes_max() {
    let mut a = VectorClock::new();
    a.increment("r1");
    a.increment("r1"); // {r1: 2}

    let mut b = VectorClock::new();
    b.increment("r2"); // {r2: 1}

    a.merge(&b);
    assert_eq!(a.clocks.get("r1"), Some(&2), "merge 后 r1 应为 2");
    assert_eq!(a.clocks.get("r2"), Some(&1), "merge 后 r2 应为 1");
}

/// merge 幂等性
#[test]
fn vc_merge_idempotent() {
    let mut a = VectorClock::new();
    a.increment("r1");

    let b = a.clone();
    a.merge(&b);
    let after_first = a.clone();
    a.merge(&b);
    assert_eq!(a, after_first, "重复 merge 应幂等");
}

/// merge 后不再并发
#[test]
fn vc_merge_resolves_concurrency() {
    let mut a = VectorClock::new();
    a.increment("r1"); // {r1: 1}

    let mut b = VectorClock::new();
    b.increment("r2"); // {r2: 1}

    assert!(a.is_concurrent(&b));

    let mut merged = a.clone();
    merged.merge(&b); // {r1: 1, r2: 1}

    assert!(
        a.happens_before(&merged),
        "merge 后 a 应 happen-before merged"
    );
    assert!(b.happens_before(&merged));
}

/// 多副本复杂因果链
#[test]
fn vc_complex_causality_chain() {
    let mut a = VectorClock::new();
    a.increment("r1");
    a.increment("r2"); // {r1:1, r2:1}

    let mut b = VectorClock::new();
    b.increment("r1");
    b.increment("r1");
    b.increment("r3"); // {r1:2, r3:1}

    // a 和 b 并发：a 的 r2 > 0 但 b 的 r2 = 0；b 的 r1 > a 的 r1
    assert!(a.is_concurrent(&b), "a[r1:1,r2:1] 和 b[r1:2,r3:1] 应并发");

    let mut c = a.clone();
    c.merge(&b); // {r1:2, r2:1, r3:1}
    assert!(a.happens_before(&c));
    assert!(b.happens_before(&c));
}

// ────────────────────── GCounter ──────────────────────

/// increment 返回递增后的值
#[test]
fn gcounter_increment_returns_new_value() {
    let mut c = GCounter::new();
    assert_eq!(c.increment("r1"), 1);
    assert_eq!(c.increment("r1"), 2);
    assert_eq!(c.increment("r1"), 3);
}

/// 不同副本独立递增
#[test]
fn gcounter_different_replicas_independent() {
    let mut c = GCounter::new();
    c.increment("r1");
    c.increment("r2");
    c.increment("r2");
    assert_eq!(c.value(), 3, "r1=1 + r2=2 = 3");
}

/// merge 取各副本最大值
#[test]
fn gcounter_merge_takes_max() {
    let mut a = GCounter::new();
    a.increment("r1");
    a.increment("r1"); // r1=2

    let mut b = GCounter::new();
    b.increment("r1");
    b.increment("r1");
    b.increment("r1"); // r1=3
    b.increment("r2"); // r2=1

    a.merge(&b);
    assert_eq!(a.value(), 4, "r1=3 + r2=1 = 4");
}

/// merge 幂等
#[test]
fn gcounter_merge_idempotent() {
    let mut a = GCounter::new();
    a.increment("r1");

    let b = a.clone();
    a.merge(&b);
    let v1 = a.value();
    a.merge(&b);
    assert_eq!(a.value(), v1, "重复 merge 应幂等");
}

/// merge 交换律
#[test]
fn gcounter_merge_commutative() {
    let mut a = GCounter::new();
    a.increment("r1");
    a.increment("r2");

    let mut b = GCounter::new();
    b.increment("r2");
    b.increment("r3");

    let mut a_then_b = a.clone();
    a_then_b.merge(&b);

    let mut b_then_a = b.clone();
    b_then_a.merge(&a);

    assert_eq!(a_then_b.value(), b_then_a.value(), "merge 应满足交换律");
}

// ────────────────────── LwwRegister ──────────────────────

/// 时间戳大的胜出
#[test]
fn lww_merge_higher_timestamp_wins() {
    let mut a = LwwRegister::new(json!("old"), 1, "r1");
    let b = LwwRegister::new(json!("new"), 2, "r2");
    a.merge(&b);
    assert_eq!(a.value, json!("new"), "时间戳大的应胜出");
    assert_eq!(a.timestamp, 2);
}

/// 时间戳相同时 replica_id 字典序大的胜出
#[test]
fn lww_merge_same_timestamp_replica_id_wins() {
    let mut a = LwwRegister::new(json!("a"), 5, "r1");
    let b = LwwRegister::new(json!("b"), 5, "r2");
    a.merge(&b);
    assert_eq!(a.value, json!("b"), "相同时间戳时 replica_id 大的应胜出");
    assert_eq!(a.replica_id, "r2");
}

/// 时间戳相同时 replica_id 小的不覆盖
#[test]
fn lww_merge_same_timestamp_lower_replica_loses() {
    let mut a = LwwRegister::new(json!("a"), 5, "r2");
    let b = LwwRegister::new(json!("b"), 5, "r1");
    a.merge(&b);
    assert_eq!(a.value, json!("a"), "相同时间戳时 replica_id 小的不应覆盖");
}

/// 低时间戳不覆盖高时间戳
#[test]
fn lww_merge_lower_timestamp_loses() {
    let mut a = LwwRegister::new(json!("current"), 10, "r1");
    let b = LwwRegister::new(json!("stale"), 5, "r2");
    a.merge(&b);
    assert_eq!(a.value, json!("current"), "低时间戳不应覆盖");
}

// ────────────────────── OrSet ──────────────────────

/// add 后 contains 返回 true
#[test]
fn orset_add_then_contains() {
    let mut s = OrSet::new();
    s.add("apple", "t1");
    s.add("banana", "t2");
    assert!(s.contains("apple"));
    assert!(s.contains("banana"));
    assert!(!s.contains("cherry"));
}

/// remove 后 contains 返回 false
#[test]
fn orset_remove_makes_absent() {
    let mut s = OrSet::new();
    s.add("item", "t1");
    assert!(s.contains("item"));
    s.remove("item");
    assert!(!s.contains("item"), "remove 后应不存在");
}

/// remove 不存在的元素不 panic
#[test]
fn orset_remove_nonexistent_no_panic() {
    let mut s = OrSet::new();
    s.remove("ghost");
    assert!(!s.contains("ghost"));
}

/// 多 tag 添加同一元素
#[test]
fn orset_multiple_tags_same_element() {
    let mut s = OrSet::new();
    s.add("shared", "t1");
    s.add("shared", "t2");
    s.add("shared", "t3");
    assert!(s.contains("shared"));
    // 只有移除所有 tag 才会删除
    s.remove("shared");
    assert!(!s.contains("shared"), "移除所有 tag 后应不存在");
}

/// merge 合并不同元素
#[test]
fn orset_merge_combines_elements() {
    let mut a = OrSet::new();
    a.add("x", "a1");
    a.add("y", "a2");

    let mut b = OrSet::new();
    b.add("z", "b1");

    a.merge(&b);
    assert!(a.contains("x"));
    assert!(a.contains("y"));
    assert!(a.contains("z"), "merge 后应包含 b 的元素");
}

/// merge 后 tombstone 阻止已删除元素复活
#[test]
fn orset_merge_tombstone_prevents_resurrection() {
    let mut a = OrSet::new();
    a.add("doomed", "t1");
    a.remove("doomed"); // t1 进入墓碑

    let mut b = OrSet::new();
    b.add("doomed", "t1"); // 滞后副本尝试用相同 tag 添加

    a.merge(&b);
    assert!(!a.contains("doomed"), "墓碑中的 tag 不应让已删除元素复活");
}

/// merge 交换律
#[test]
fn orset_merge_commutative() {
    let mut a = OrSet::new();
    a.add("x", "a1");
    a.add("shared", "a2");

    let mut b = OrSet::new();
    b.add("y", "b1");
    b.add("shared", "b2");

    let mut ab = a.clone();
    ab.merge(&b);

    let mut ba = b.clone();
    ba.merge(&a);

    // 两边应包含相同的元素集合
    let ab_elements: std::collections::HashSet<_> = ab.elements.keys().collect();
    let ba_elements: std::collections::HashSet<_> = ba.elements.keys().collect();
    assert_eq!(ab_elements, ba_elements, "merge 应满足交换律（元素集相同）");
}

/// tombstone_count 返回墓碑数量
#[test]
fn orset_tombstone_count() {
    let mut s = OrSet::new();
    s.add("a", "t1");
    s.add("b", "t2");
    s.remove("a");
    assert_eq!(s.tombstone_count(), 1, "删除一个元素后应有一个墓碑");
    s.remove("b");
    assert_eq!(s.tombstone_count(), 2);
}

// ────────────────────── merge_data ──────────────────────

/// 数字取较大值（G-Counter 语义）
#[test]
fn merge_data_numbers_take_max() {
    let mut local = json!({"count": 5});
    let remote = json!({"count": 3});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["count"], json!(5), "数字应取较大值");
}

/// 数字取较大值——remote 更大
#[test]
fn merge_data_numbers_remote_larger() {
    let mut local = json!({"count": 3});
    let remote = json!({"count": 10});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["count"], json!(10));
}

/// 字符串 LWW 语义（remote 覆盖）
#[test]
fn merge_data_string_lww() {
    let mut local = json!({"name": "Alice"});
    let remote = json!({"name": "Bob"});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["name"], json!("Bob"), "字符串应 LWW（remote 覆盖）");
}

/// 嵌套对象递归合并
#[test]
fn merge_data_nested_recursive() {
    let mut local = json!({
        "outer": {"a": 1, "b": "old"}
    });
    let remote = json!({
        "outer": {"a": 5, "c": "new"}
    });
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["outer"]["a"], json!(5), "嵌套数字取较大值");
    assert_eq!(result["outer"]["b"], json!("old"), "local 独有 key 保留");
    assert_eq!(result["outer"]["c"], json!("new"), "remote 独有 key 添加");
}

/// local 中不存在的 key 直接取 remote
#[test]
fn merge_data_new_key_from_remote() {
    let mut local = json!({"existing": 1});
    let remote = json!({"existing": 2, "new_key": "value"});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["new_key"], json!("value"), "remote 新 key 应被合并");
    assert_eq!(result["existing"], json!(2));
}

/// 深度嵌套不栈溢出
#[test]
fn merge_data_deep_nesting_no_overflow() {
    // 构造 50 层嵌套
    let mut deep_local = serde_json::Value::Null;
    let mut deep_remote = serde_json::Value::Null;
    for i in 0..50 {
        deep_local = json!({"level": i, "nested": deep_local});
        deep_remote = json!({"level": i + 100, "nested": deep_remote});
    }
    let mut local = json!({"root": deep_local});
    let remote = json!({"root": deep_remote});
    // 不应栈溢出
    let _ = merge_data(&mut local, &remote, "r1");
}

/// 空对象合并
#[test]
fn merge_data_empty_objects() {
    let mut local = json!({});
    let remote = json!({});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result, json!({}));
}

/// 非对象类型直接取 remote
#[test]
fn merge_data_non_object_takes_remote() {
    let mut local = json!(42);
    let remote = json!("string");
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result, json!("string"), "非对象类型应直接取 remote");
}
