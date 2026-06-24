//! pax_wal 模块测试

use super::*;
use tempfile::TempDir;
use std::collections::HashMap;
use std::sync::Arc;
use crate::storage::wal::WalReader;

#[test]
fn test_binary_roundtrip_insert() {
    let e = PaxWalEntry { table: "users".into(), key: 42, op: PaxWalOp::Insert(HashMap::from([
        ("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30)),
        ("score".into(), serde_json::json!(95.5)), ("active".into(), serde_json::json!(true)),
        ("note".into(), serde_json::Value::Null),
    ])) };
    let d = PaxWalEntry::decode(&e.encode()).unwrap();
    assert_eq!(d.table, "users"); assert_eq!(d.key, 42);
    match d.op { PaxWalOp::Insert(f) => { assert_eq!(f.len(), 5); assert_eq!(f["name"], serde_json::json!("Alice")); assert_eq!(f["age"], serde_json::json!(30)); } _ => panic!() }
}

#[test]
fn test_binary_roundtrip_update() {
    let e = PaxWalEntry { table: "orders".into(), key: 100, op: PaxWalOp::Update(HashMap::from([("status".into(), serde_json::json!("shipped"))])) };
    let d = PaxWalEntry::decode(&e.encode()).unwrap();
    assert_eq!(d.table, "orders"); assert_eq!(d.key, 100);
    match d.op { PaxWalOp::Update(f) => assert_eq!(f["status"], serde_json::json!("shipped")), _ => panic!() }
}

#[test]
fn test_binary_roundtrip_delete() {
    let e = PaxWalEntry { table: "logs".into(), key: 999, op: PaxWalOp::Delete };
    let d = PaxWalEntry::decode(&e.encode()).unwrap();
    assert_eq!(d.table, "logs"); assert_eq!(d.key, 999);
    assert!(matches!(d.op, PaxWalOp::Delete));
}

#[test]
fn test_binary_size_compact() {
    let e = PaxWalEntry { table: "users".into(), key: 42, op: PaxWalOp::Insert(HashMap::from([
        ("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30)), ("score".into(), serde_json::json!(95.5)),
    ])) };
    assert!(e.encode().len() < 80);
    let del = PaxWalEntry { table: "x".into(), key: 1, op: PaxWalOp::Delete };
    assert_eq!(del.encode().len(), 12); // 1+2 + 8 + 1
}

#[test]
fn test_wal_append_and_replay() {
    let dir = TempDir::new().unwrap();
    let wal_path = dir.path().join("pax.wal");
    {
        let mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
        mgr.wal_append("users", 1, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!("Alice")), ("age".into(), serde_json::json!(30))]))).unwrap();
        mgr.wal_append("users", 1, PaxWalOp::Update(HashMap::from([("age".into(), serde_json::json!(31))]))).unwrap();
        mgr.wal_append("users", 2, PaxWalOp::Delete).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(wal_path.exists());
    let reader: crate::storage::wal::WalReader = WalReader::open(&wal_path).unwrap();
    let mut replayed = Vec::new();
    for entry in reader { let e = entry.unwrap(); let p = PaxWalEntry::decode(&e.data).unwrap(); replayed.push((p.table, p.key)); }
    assert!(replayed.len() >= 3);
}

#[test]
fn test_wal_batch_append() {
    let dir = TempDir::new().unwrap();
    let mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
    let batch: Vec<_> = (0..100).map(|i| ("users".into(), i, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!(format!("u{}", i))), ("age".into(), serde_json::json!(20+i))])))).collect();
    assert!(mgr.wal_append_batch(batch).unwrap() > 0);
}

#[test]
fn test_knowledge_stream() {
    struct Mock { n: std::sync::Mutex<Vec<ChangeNotification>> }
    impl ChangeSubscriber for Mock { fn on_change(&self, e: &ChangeNotification) { self.n.lock().unwrap().push(e.clone()); } }
    let dir = TempDir::new().unwrap();
    let mut mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
    let sub = Arc::new(Mock { n: std::sync::Mutex::new(Vec::new()) });
    mgr.subscribe(sub.clone());
    mgr.wal_append("users", 1, PaxWalOp::Insert(HashMap::from([("name".into(), serde_json::json!("test"))]))).unwrap();
    for _ in 0..20 {
        if sub.n.lock().unwrap().len() == 1 {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert_eq!(sub.n.lock().unwrap().len(), 1);
}

#[test]
fn l11_slow_subscriber_does_not_block_wal_append() {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct SlowSubscriber {
        called: AtomicBool,
    }

    impl ChangeSubscriber for SlowSubscriber {
        fn on_change(&self, _e: &ChangeNotification) {
            std::thread::sleep(std::time::Duration::from_millis(200));
            self.called.store(true, Ordering::SeqCst);
        }
    }

    let dir = TempDir::new().unwrap();
    let mut mgr = PaxWalManager::new_with_wal(dir.path()).unwrap();
    let sub = Arc::new(SlowSubscriber { called: AtomicBool::new(false) });
    mgr.subscribe(sub.clone());

    let started = std::time::Instant::now();
    mgr.wal_append("users", 7, PaxWalOp::Delete).unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_millis(150),
        "wal_append should not wait for slow subscriber"
    );

    for _ in 0..30 {
        if sub.called.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(sub.called.load(Ordering::SeqCst));
}

#[test]
fn test_in_memory_mode() {
    let mgr = PaxWalManager::new_in_memory();
    assert!(!mgr.is_enabled());
    assert_eq!(mgr.wal_append("t", 1, PaxWalOp::Delete).unwrap(), 0);
}
