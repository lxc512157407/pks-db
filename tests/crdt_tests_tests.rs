use pks_db::storage::crdt::*;
use pks_db::storage::crdt_merge::merge_data;
use pks_db::storage::*;
use serde_json::json;

// --- VectorClock tests ---

#[test]
fn test_vc_increment() {
    let mut vc = VectorClock::new();
    vc.increment("a");
    vc.increment("a");
    assert_eq!(vc.clocks.get("a"), Some(&2));
}

#[test]
fn test_vc_merge() {
    let mut vc1 = VectorClock::new();
    vc1.increment("a");
    let mut vc2 = VectorClock::new();
    vc2.increment("b");
    vc1.merge(&vc2);
    assert_eq!(vc1.clocks.get("a"), Some(&1));
    assert_eq!(vc1.clocks.get("b"), Some(&1));
}

#[test]
fn test_vc_happens_before() {
    let mut vc1 = VectorClock::new();
    vc1.increment("a");
    let mut vc2 = VectorClock::new();
    vc2.increment("a");
    vc2.increment("b");
    assert!(vc1.happens_before(&vc2));
    assert!(!vc2.happens_before(&vc1));
}

#[test]
fn test_vc_concurrent() {
    let mut vc1 = VectorClock::new();
    vc1.increment("a");
    let mut vc2 = VectorClock::new();
    vc2.increment("b");
    assert!(vc1.is_concurrent(&vc2));
}

// --- G-Counter tests ---

#[test]
fn test_gcounter_increment() {
    let mut gc = GCounter::new();
    gc.increment("r1");
    gc.increment("r1");
    gc.increment("r2");
    assert_eq!(gc.value(), 3);
}

#[test]
fn test_gcounter_merge() {
    let mut gc1 = GCounter::new();
    gc1.increment("r1");
    gc1.increment("r1");
    let mut gc2 = GCounter::new();
    gc2.increment("r2");
    gc2.increment("r2");
    gc2.increment("r2");
    gc1.merge(&gc2);
    assert_eq!(gc1.value(), 5);
}

#[test]
fn test_gcounter_idempotent_merge() {
    let mut gc1 = GCounter::new();
    gc1.increment("r1");
    let gc1_clone = gc1.clone();
    gc1.merge(&gc1_clone); // merge self
    assert_eq!(gc1.value(), 1);
}

// --- LWW-Register tests ---

#[test]
fn test_lww_newer_wins() {
    let mut reg = LwwRegister::new(json!("old"), 100, "r1");
    let other = LwwRegister::new(json!("new"), 200, "r2");
    reg.merge(&other);
    assert_eq!(reg.value, json!("new"));
}

#[test]
fn test_lww_older_loses() {
    let mut reg = LwwRegister::new(json!("current"), 200, "r1");
    let other = LwwRegister::new(json!("stale"), 100, "r2");
    reg.merge(&other);
    assert_eq!(reg.value, json!("current"));
}

#[test]
fn test_lww_same_timestamp_replica_decides() {
    let mut reg = LwwRegister::new(json!("a"), 100, "r1");
    let other = LwwRegister::new(json!("b"), 100, "r2");
    reg.merge(&other);
    assert_eq!(reg.value, json!("b")); // "r2" > "r1"
}

// --- OR-Set tests ---

#[test]
fn test_orset_add_contains() {
    let mut set = OrSet::new();
    set.add("item1", "t1");
    assert!(set.contains("item1"));
    assert!(!set.contains("item2"));
}

#[test]
fn test_orset_remove() {
    let mut set = OrSet::new();
    set.add("item1", "t1");
    set.remove("item1");
    assert!(!set.contains("item1"));
}

#[test]
fn test_orset_add_remove_add() {
    let mut set = OrSet::new();
    set.add("item1", "t1");
    set.remove("item1");
    set.add("item1", "t2"); // re-add with new tag
    assert!(set.contains("item1"));
}

#[test]
fn test_orset_merge() {
    let mut s1 = OrSet::new();
    s1.add("a", "t1");
    s1.add("b", "t2");

    let mut s2 = OrSet::new();
    s2.add("c", "t3");
    s2.add("a", "t4"); // same element, different tag

    s1.merge(&s2);
    assert!(s1.contains("a"));
    assert!(s1.contains("b"));
    assert!(s1.contains("c"));
}

#[test]
fn test_orset_merge_with_tombstone() {
    let mut s1 = OrSet::new();
    s1.add("a", "t1");
    s1.remove("a"); // tombstone t1

    let mut s2 = OrSet::new();
    s2.add("a", "t1"); // same tag, but s1 already tombstoned it

    s1.merge(&s2);
    assert!(!s1.contains("a")); // tombstone wins
}

// --- merge_data tests ---

#[test]
fn test_merge_data_numbers() {
    let mut local = json!({"count": 5});
    let remote = json!({"count": 10});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["count"], 10);
}

#[test]
fn test_merge_data_strings() {
    let mut local = json!({"name": "old"});
    let remote = json!({"name": "new"});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["name"], "new");
}

#[test]
fn test_merge_data_nested() {
    let mut local = json!({"nested": {"a": 1, "b": "old"}});
    let remote = json!({"nested": {"b": "new", "c": 3}});
    let result = merge_data(&mut local, &remote, "r1");
    assert_eq!(result["nested"]["a"], 1);
    assert_eq!(result["nested"]["b"], "new");
    assert_eq!(result["nested"]["c"], 3);
}
