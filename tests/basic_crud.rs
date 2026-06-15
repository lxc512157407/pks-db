/// 基础 CRUD 测试
///
/// 覆盖 insert/get/update/delete/count 的核心路径
use pks_db::storage::bitcask::engine::PksEngine;

#[test]
fn test_insert_and_get() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("users").unwrap();

    engine.insert("users", b"alice", b"100").unwrap();
    engine.insert("users", b"bob", b"200").unwrap();

    assert_eq!(
        engine.get("users", b"alice").unwrap(),
        Some(b"100".to_vec())
    );
    assert_eq!(engine.get("users", b"bob").unwrap(), Some(b"200".to_vec()));
    assert_eq!(engine.get("users", b"charlie").unwrap(), None);
}

#[test]
fn test_update_overwrite() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("users").unwrap();

    engine.insert("users", b"alice", b"100").unwrap();
    assert_eq!(
        engine.get("users", b"alice").unwrap(),
        Some(b"100".to_vec())
    );

    // Bitcask 中 update 等价于 insert（追加新版本）
    engine.insert("users", b"alice", b"150").unwrap();
    assert_eq!(
        engine.get("users", b"alice").unwrap(),
        Some(b"150".to_vec())
    );
}

#[test]
fn test_delete() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("users").unwrap();

    engine.insert("users", b"alice", b"100").unwrap();
    engine.insert("users", b"bob", b"200").unwrap();

    // 删除已存在的 key
    assert!(engine.remove("users", b"bob").unwrap());
    assert_eq!(engine.get("users", b"bob").unwrap(), None);

    // 删除不存在的 key
    assert!(!engine.remove("users", b"bob").unwrap());
}

#[test]
fn test_count() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("items").unwrap();

    assert_eq!(engine.count("items").unwrap(), 0);

    engine.insert("items", b"a", b"1").unwrap();
    engine.insert("items", b"b", b"2").unwrap();
    engine.insert("items", b"c", b"3").unwrap();
    assert_eq!(engine.count("items").unwrap(), 3);

    engine.remove("items", b"b").unwrap();
    assert_eq!(engine.count("items").unwrap(), 2);

    // update 不增加 count
    engine.insert("items", b"a", b"10").unwrap();
    assert_eq!(engine.count("items").unwrap(), 2);
}

#[test]
fn test_empty_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();

    engine.insert("test", b"empty", b"").unwrap();
    assert_eq!(engine.get("test", b"empty").unwrap(), Some(Vec::new()));
}

#[test]
fn test_large_value() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test").unwrap();

    let large_value: Vec<u8> = (0..100_000).map(|i| (i % 256) as u8).collect();
    engine.insert("test", b"large", &large_value).unwrap();
    assert_eq!(engine.get("test", b"large").unwrap(), Some(large_value));
}

#[test]
fn test_namespace_not_found() {
    let engine = PksEngine::open_memory().unwrap();
    assert!(engine.get("nonexistent", b"key").is_err());
}
