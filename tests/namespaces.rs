/// 命名空间管理测试
///
/// 覆盖多命名空间隔离、命名空间 ID 分配、命名空间不存在等场景
use pks_db::storage::bitcask::engine::PksEngine;

#[test]
fn test_multiple_namespaces_isolation() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("ns1").unwrap();
    engine.create_namespace("ns2").unwrap();

    engine.insert("ns1", b"key", b"val1").unwrap();
    engine.insert("ns2", b"key", b"val2").unwrap();

    // 相同 key 在不同命名空间中值不同
    assert_eq!(engine.get("ns1", b"key").unwrap(), Some(b"val1".to_vec()));
    assert_eq!(engine.get("ns2", b"key").unwrap(), Some(b"val2".to_vec()));
}

#[test]
fn test_namespace_count_independent() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("ns1").unwrap();
    engine.create_namespace("ns2").unwrap();

    engine.insert("ns1", b"a", b"1").unwrap();
    engine.insert("ns1", b"b", b"2").unwrap();
    engine.insert("ns2", b"x", b"10").unwrap();

    assert_eq!(engine.count("ns1").unwrap(), 2);
    assert_eq!(engine.count("ns2").unwrap(), 1);
}

#[test]
fn test_namespace_delete_isolation() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("ns1").unwrap();
    engine.create_namespace("ns2").unwrap();

    engine.insert("ns1", b"shared", b"v1").unwrap();
    engine.insert("ns2", b"shared", b"v2").unwrap();

    engine.remove("ns1", b"shared").unwrap();

    // ns2 不受影响
    assert_eq!(engine.get("ns1", b"shared").unwrap(), None);
    assert_eq!(engine.get("ns2", b"shared").unwrap(), Some(b"v2".to_vec()));
}

#[test]
fn test_namespace_id_allocation() {
    let engine = PksEngine::open_memory().unwrap();

    engine.create_namespace("alpha").unwrap();
    engine.create_namespace("beta").unwrap();
    engine.create_namespace("gamma").unwrap();

    let id1 = engine.namespace_id("alpha").unwrap();
    let id2 = engine.namespace_id("beta").unwrap();
    let id3 = engine.namespace_id("gamma").unwrap();

    assert!(id1 < id2);
    assert!(id2 < id3);
}

#[test]
fn test_namespace_lookup_by_name() {
    let engine = PksEngine::open_memory().unwrap();
    engine.create_namespace("test_ns").unwrap();
    let id = engine.namespace_id("test_ns").unwrap();

    assert_eq!(engine.namespace_id("test_ns").unwrap(), id);
    assert!(engine.namespace_id("nonexistent").is_err());
}
