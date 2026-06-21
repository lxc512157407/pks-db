//! fingerprint 集成测试 — 从 src/cache/fingerprint.rs 迁移（铁律 16）
//!
//! 覆盖值精确指纹 (fingerprint) 与模式指纹 (pattern_fingerprint) 的稳定性、
//! 顺序无关性、结构/操作符敏感性，以及 hex_encode 工具函数。

use pks_db::cache::fingerprint::{fingerprint, hex_encode, pattern_fingerprint};
use serde_json::json;
use std::collections::HashMap;

#[test]
fn fingerprint_basic() {
    let fields1: HashMap<String, Vec<String>> =
        HashMap::from([("users".into(), vec!["id".into()])]);
    let fields2: HashMap<String, Vec<String>> =
        HashMap::from([("users".into(), vec!["id".into()])]);
    let fields3: HashMap<String, Vec<String>> =
        HashMap::from([("users".into(), vec!["name".into()])]);
    let fp1 = fingerprint("select", "users", &Default::default(), &fields1);
    let fp2 = fingerprint("select", "users", &Default::default(), &fields2);
    let fp3 = fingerprint("select", "users", &Default::default(), &fields3);
    assert_eq!(fp1, fp2);
    assert_ne!(fp1, fp3);
}

#[test]
fn fingerprint_order_insensitive() {
    let mut f1 = HashMap::new();
    f1.insert("age".into(), json!(25));
    f1.insert("name".into(), json!("alice"));
    let mut f2 = HashMap::new();
    f2.insert("name".into(), json!("alice"));
    f2.insert("age".into(), json!(25));
    assert_eq!(
        fingerprint("select", "users", &f1, &HashMap::new()),
        fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn fingerprint_different_values() {
    let mut f1 = HashMap::new();
    f1.insert("status".into(), json!("active"));
    let mut f2 = HashMap::new();
    f2.insert("status".into(), json!("inactive"));
    assert_ne!(
        fingerprint("select", "users", &f1, &HashMap::new()),
        fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn fingerprint_deterministic() {
    let fp1 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
    let fp2 = fingerprint("select", "users", &HashMap::new(), &HashMap::new());
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.len(), 64);
}

#[test]
fn fingerprint_hex_encode() {
    assert_eq!(hex_encode(&[0x00, 0x0a, 0xff, 0xab]), "000affab");
    assert_eq!(hex_encode(&[]), "");
    assert_eq!(hex_encode(&[0xff]), "ff");
}

#[test]
fn pattern_fingerprint_same_structure_different_values() {
    let mut f1 = HashMap::new();
    f1.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
    let mut f2 = HashMap::new();
    f2.insert("users".into(), json!({"name": "Bob", "age": {"$gt": 50}}));
    assert_eq!(
        pattern_fingerprint("select", "users", &f1, &HashMap::new()),
        pattern_fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn pattern_fingerprint_different_structure() {
    let mut f1 = HashMap::new();
    f1.insert("users".into(), json!({"name": "Alice"}));
    let mut f2 = HashMap::new();
    f2.insert("users".into(), json!({"name": "Alice", "age": {"$gt": 25}}));
    assert_ne!(
        pattern_fingerprint("select", "users", &f1, &HashMap::new()),
        pattern_fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn pattern_fingerprint_different_operator() {
    let mut f1 = HashMap::new();
    f1.insert("users".into(), json!({"age": {"$gt": 25}}));
    let mut f2 = HashMap::new();
    f2.insert("users".into(), json!({"age": {"$lt": 25}}));
    assert_ne!(
        pattern_fingerprint("select", "users", &f1, &HashMap::new()),
        pattern_fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn pattern_vs_value_fingerprint() {
    let mut f1 = HashMap::new();
    f1.insert("users".into(), json!({"name": "Alice"}));
    let mut f2 = HashMap::new();
    f2.insert("users".into(), json!({"name": "Bob"}));
    assert_eq!(
        pattern_fingerprint("select", "users", &f1, &HashMap::new()),
        pattern_fingerprint("select", "users", &f2, &HashMap::new())
    );
    assert_ne!(
        fingerprint("select", "users", &f1, &HashMap::new()),
        fingerprint("select", "users", &f2, &HashMap::new())
    );
}

#[test]
fn pattern_fingerprint_deterministic() {
    let mut f = HashMap::new();
    f.insert("users".into(), json!({"name": "X", "age": {"$gte": 18}}));
    let fp1 = pattern_fingerprint("select", "users", &f, &HashMap::new());
    let fp2 = pattern_fingerprint("select", "users", &f, &HashMap::new());
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.len(), 64);
}
