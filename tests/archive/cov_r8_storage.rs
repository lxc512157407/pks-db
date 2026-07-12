/// 第8轮：Storage 存储引擎测试
use pks_db::storage::bitcask::engine::PksEngine;

#[test]
fn test_engine_open_memory() {
    assert!(PksEngine::open_memory().is_ok());
}

#[test]
fn test_create_namespace() {
    let e = PksEngine::open_memory().unwrap();
    assert!(e.create_namespace("test").is_ok());
}

#[test]
fn test_insert_and_get() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"k", b"v").unwrap();
    assert_eq!(e.get("t", b"k").unwrap(), Some(b"v".to_vec()));
}

#[test]
fn test_insert_overwrite() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"k", b"v1").unwrap();
    e.insert("t", b"k", b"v2").unwrap();
    assert_eq!(e.get("t", b"k").unwrap(), Some(b"v2".to_vec()));
}

#[test]
fn test_delete() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"k", b"v").unwrap();
    assert!(e.remove("t", b"k").unwrap());
    assert_eq!(e.get("t", b"k").unwrap(), None);
}

#[test]
fn test_delete_nonexistent() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    assert!(!e.remove("t", b"no").unwrap());
}

#[test]
fn test_count() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    assert_eq!(e.count("t").unwrap(), 0);
    e.insert("t", b"a", b"1").unwrap();
    e.insert("t", b"b", b"2").unwrap();
    assert_eq!(e.count("t").unwrap(), 2);
}

#[test]
fn test_count_after_delete() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"a", b"1").unwrap();
    e.insert("t", b"b", b"2").unwrap();
    e.remove("t", b"a").unwrap();
    assert_eq!(e.count("t").unwrap(), 1);
}

#[test]
fn test_multi_namespace() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("n1").unwrap();
    e.create_namespace("n2").unwrap();
    e.insert("n1", b"k", b"v1").unwrap();
    e.insert("n2", b"k", b"v2").unwrap();
    assert_eq!(e.get("n1", b"k").unwrap(), Some(b"v1".to_vec()));
    assert_eq!(e.get("n2", b"k").unwrap(), Some(b"v2".to_vec()));
}

#[test]
fn test_namespace_isolation() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("a").unwrap();
    e.create_namespace("b").unwrap();
    e.insert("a", b"k", b"v").unwrap();
    assert_eq!(e.get("b", b"k").unwrap(), None);
}

#[test]
fn test_empty_key() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"", b"v").unwrap();
    assert_eq!(e.get("t", b"").unwrap(), Some(b"v".to_vec()));
}

#[test]
fn test_empty_value() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", b"k", b"").unwrap();
    assert_eq!(e.get("t", b"k").unwrap(), Some(b"".to_vec()));
}

#[test]
fn test_large_key() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    let big = "x".repeat(1000);
    e.insert("t", big.as_bytes(), b"v").unwrap();
    assert_eq!(e.get("t", big.as_bytes()).unwrap(), Some(b"v".to_vec()));
}

#[test]
fn test_large_value() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    let big = "y".repeat(10000);
    e.insert("t", b"k", big.as_bytes()).unwrap();
    assert_eq!(e.get("t", b"k").unwrap(), Some(big.as_bytes().to_vec()));
}

#[test]
fn test_unicode() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    e.insert("t", "键".as_bytes(), "值".as_bytes()).unwrap();
    assert_eq!(
        e.get("t", "键".as_bytes()).unwrap(),
        Some("值".as_bytes().to_vec())
    );
}

#[test]
fn test_batch_100() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    for i in 0..100 {
        e.insert(
            "t",
            format!("k{}", i).as_bytes(),
            format!("v{}", i).as_bytes(),
        )
        .unwrap();
    }
    assert_eq!(e.count("t").unwrap(), 100);
}

#[test]
fn test_batch_1000() {
    let e = PksEngine::open_memory().unwrap();
    e.create_namespace("t").unwrap();
    for i in 0..1000 {
        e.insert(
            "t",
            format!("k{:04}", i).as_bytes(),
            format!("v{:04}", i).as_bytes(),
        )
        .unwrap();
    }
    assert_eq!(e.count("t").unwrap(), 1000);
    assert_eq!(e.get("t", b"k0500").unwrap(), Some(b"v0500".to_vec()));
}

#[test]
fn test_get_nonexistent_ns() {
    let e = PksEngine::open_memory().unwrap();
    let r = e.get("no_ns", b"k");
    assert!(r.is_err());
}

#[test]
fn test_insert_nonexistent_ns() {
    let e = PksEngine::open_memory().unwrap();
    let r = e.insert("no_ns", b"k", b"v");
    assert!(r.is_err());
}
