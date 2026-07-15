//! storage CRDT 合并集成测试（crdt_merge: merge_data + OrSet 墓碑管理）
//! merge_data 覆盖：Object 合并、数字 u64/f64 比较、字符串 LWW、嵌套递归、
//! 深度限制、新键、非对象顶层；OrSet 覆盖 add/remove/contains/gc_tombstones(TTL/一致性/上限)。

use serde_json::{Value, json};

use pks_db::storage::crdt::{OrSet, merge_data};

// ---------------- merge_data ----------------

#[test]
fn merge_number_u64_takes_max() {
    // r > l → 取 remote
    let mut local = json!({"a": 1});
    let remote = json!({"a": 5});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": 5}));
    // r <= l → 保留 local
    let mut local = json!({"a": 5});
    let remote = json!({"a": 1});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": 5}));
}

#[test]
fn merge_number_f64_fallback() {
    // 非整数 → f64 比较
    let mut local = json!({"a": 1.5});
    let remote = json!({"a": 2.5});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": 2.5}));
    // remote 更小 → 保留 local
    let mut local = json!({"a": 2.5});
    let remote = json!({"a": 1.5});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": 2.5}));
    // 混合（local u64，remote 浮点）→ 回退 f64
    let mut local = json!({"a": 5});
    let remote = json!({"a": 2.5});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": 5}));
}

#[test]
fn merge_string_lww_remote_wins() {
    let mut local = json!({"a": "old"});
    let remote = json!({"a": "new"});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": "new"}));
}

#[test]
fn merge_new_key_from_remote() {
    let mut local = json!({});
    let remote = json!({"a": 1, "b": "x"});
    assert_eq!(
        merge_data(&mut local, &remote, "r1"),
        json!({"a": 1, "b": "x"})
    );
}

#[test]
fn merge_nested_object_recurses() {
    let mut local = json!({"o": {"x": 1, "keep": 9}});
    let remote = json!({"o": {"x": 2}});
    let r = merge_data(&mut local, &remote, "r1");
    assert_eq!(r["o"]["x"], json!(2));
    assert_eq!(r["o"]["keep"], json!(9));
}

#[test]
fn merge_nested_array_takes_remote() {
    let mut local = json!({"a": [1, 2]});
    let remote = json!({"a": [3]});
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!({"a": [3]}));
}

#[test]
fn merge_non_object_top_takes_remote() {
    let mut local = json!(1);
    let remote = json!(2);
    assert_eq!(merge_data(&mut local, &remote, "r1"), json!(2));
}

#[test]
fn merge_depth_limit_takes_remote() {
    // 构造 40 层嵌套，超过 max_depth(32) → 深层取 remote
    let mut local = Value::Null;
    let mut remote = Value::Null;
    for _ in 0..40 {
        local = json!({"k": local});
        remote = json!({"k": remote});
    }
    // 不 panic 即可（深度限制生效，避免栈溢出）
    let _ = merge_data(&mut local, &remote, "r1");
}

// ---------------- OrSet ----------------

#[test]
fn orset_add_contains_remove() {
    let mut s = OrSet::new();
    assert!(!s.contains("e1"));
    s.add("e1", "tag_a");
    assert!(s.contains("e1"));
    s.add("e1", "tag_b"); // 多 tag
    s.remove("e1");
    assert!(!s.contains("e1"));
    // remove 后产生墓碑
    assert!(s.tombstone_count() >= 1);
}

#[test]
fn orset_add_idempotent_dedup() {
    let mut s = OrSet::new();
    s.add("e1", "tag_a");
    s.add("e1", "tag_a"); // 重复 tag 应去重
    assert_eq!(s.elements["e1"].len(), 1);
}

#[test]
fn orset_gc_tombstone_ttl_expiry() {
    // TTL=1s，墓碑时间戳=0（很旧）→ 过期清理
    let mut s = OrSet::new().with_tombstone_ttl(1);
    s.tombstones = vec![("old_tag".into(), 0)];
    assert_eq!(s.tombstone_count(), 1);
    s.gc_tombstones(4096);
    assert_eq!(s.tombstone_count(), 0, "过期墓碑应被清理");
}

#[test]
fn orset_gc_consistency_removes_active_tag_tombstone() {
    // 墓碑 tag 仍存活于 elements → 一致性清理移除
    let mut s = OrSet::new();
    s.elements.insert("e1".into(), vec!["alive_tag".into()]);
    s.tombstones = vec![("alive_tag".into(), 0)];
    s.gc_tombstones(4096);
    assert_eq!(s.tombstone_count(), 0, "存活 tag 的误标墓碑应被清理");
}

#[test]
fn orset_gc_max_overflow_drops_oldest() {
    // 5 个墓碑，上限 2 → 保留最新 2 个
    let mut s = OrSet::new();
    s.tombstones = (0..5u64).map(|i| (format!("t{}", i), i)).collect();
    s.gc_tombstones(2);
    assert_eq!(s.tombstone_count(), 2, "应仅保留 2 个最新墓碑");
    // 保留的是时间戳最大的 t3, t4
    let tags: Vec<String> = s.tombstones.iter().map(|(t, _)| t.clone()).collect();
    assert!(tags.contains(&"t3".to_string()));
    assert!(tags.contains(&"t4".to_string()));
}

#[test]
fn orset_remove_nonexistent_is_noop() {
    let mut s = OrSet::new();
    s.remove("ghost"); // 不存在 → 无墓碑
    assert_eq!(s.tombstone_count(), 0);
}
