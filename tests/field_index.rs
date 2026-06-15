/// 字段索引集成测试
///
/// 覆盖：
/// - 带索引命名空间的 CRUD + 字段索引自动维护
/// - 等值查询（query_by_field）
/// - AND 查询（query_by_fields_and）
/// - OR 查询（query_by_fields_or）
/// - 索引在 remove/update 后的正确性
/// - compact 后索引重建
/// - 持久化恢复后索引重建
use pks_db::storage::bitcask::engine::PksEngine;
use serde_json::json;

/// 辅助：创建带字段索引的内存引擎和命名空间
fn make_engine() -> PksEngine {
    let engine = PksEngine::open_memory().unwrap();
    engine
        .create_namespace_with_index("users", &["status".into(), "city".into()])
        .unwrap();
    engine
}

#[test]
fn test_field_index_eq_query() {
    let engine = make_engine();

    // 插入多条记录
    let row1 =
        serde_json::to_vec(&json!({"status": "active", "city": "beijing", "age": 25})).unwrap();
    let row2 =
        serde_json::to_vec(&json!({"status": "active", "city": "shanghai", "age": 30})).unwrap();
    let row3 =
        serde_json::to_vec(&json!({"status": "inactive", "city": "beijing", "age": 35})).unwrap();

    engine.insert("users", b"user1", &row1).unwrap();
    engine.insert("users", b"user2", &row2).unwrap();
    engine.insert("users", b"user3", &row3).unwrap();

    // 查询 status=active
    let results = engine
        .query_by_field("users", "status", &json!("active"))
        .unwrap();
    assert_eq!(results.len(), 2);

    let keys: Vec<&[u8]> = results.iter().map(|(k, _)| k.as_slice()).collect();
    assert!(keys.iter().any(|k| *k == b"user1"));
    assert!(keys.iter().any(|k| *k == b"user2"));

    // 查询 city=beijing
    let results = engine
        .query_by_field("users", "city", &json!("beijing"))
        .unwrap();
    assert_eq!(results.len(), 2);

    // 查询不匹配的值
    let results = engine
        .query_by_field("users", "city", &json!("guangzhou"))
        .unwrap();
    assert!(results.is_empty());
}

#[test]
fn test_field_index_and_query() {
    let engine = make_engine();

    let row1 = serde_json::to_vec(&json!({"status": "active", "city": "beijing"})).unwrap();
    let row2 = serde_json::to_vec(&json!({"status": "active", "city": "shanghai"})).unwrap();
    let row3 = serde_json::to_vec(&json!({"status": "inactive", "city": "beijing"})).unwrap();

    engine.insert("users", b"a", &row1).unwrap();
    engine.insert("users", b"b", &row2).unwrap();
    engine.insert("users", b"c", &row3).unwrap();

    // status=active AND city=beijing → 只有 "a"
    let results = engine
        .query_by_fields_and(
            "users",
            &[("status", json!("active")), ("city", json!("beijing"))],
        )
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, b"a");

    // status=active AND city=guangzhou → 空
    let results = engine
        .query_by_fields_and(
            "users",
            &[("status", json!("active")), ("city", json!("guangzhou"))],
        )
        .unwrap();
    assert!(results.is_empty());
}

#[test]
fn test_field_index_or_query() {
    let engine = make_engine();

    let row1 = serde_json::to_vec(&json!({"status": "active", "city": "beijing"})).unwrap();
    let row2 = serde_json::to_vec(&json!({"status": "active", "city": "shanghai"})).unwrap();
    let row3 = serde_json::to_vec(&json!({"status": "inactive", "city": "guangzhou"})).unwrap();

    engine.insert("users", b"a", &row1).unwrap();
    engine.insert("users", b"b", &row2).unwrap();
    engine.insert("users", b"c", &row3).unwrap();

    // city=beijing OR city=guangzhou
    let results = engine
        .query_by_fields_or(
            "users",
            &[("city", json!("beijing")), ("city", json!("guangzhou"))],
        )
        .unwrap();
    assert_eq!(results.len(), 2);

    let keys: Vec<&[u8]> = results.iter().map(|(k, _)| k.as_slice()).collect();
    assert!(keys.iter().any(|k| *k == b"a"));
    assert!(keys.iter().any(|k| *k == b"c"));
}

#[test]
fn test_field_index_after_remove() {
    let engine = make_engine();

    let row1 = serde_json::to_vec(&json!({"status": "active", "city": "beijing"})).unwrap();
    let row2 = serde_json::to_vec(&json!({"status": "active", "city": "shanghai"})).unwrap();

    engine.insert("users", b"a", &row1).unwrap();
    engine.insert("users", b"b", &row2).unwrap();

    // 删除 a
    engine.remove("users", b"a").unwrap();

    // 查询 status=active 应只返回 b
    let results = engine
        .query_by_field("users", "status", &json!("active"))
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, b"b");

    // 查询 city=beijing 应为空
    let results = engine
        .query_by_field("users", "city", &json!("beijing"))
        .unwrap();
    assert!(results.is_empty());
}

#[test]
fn test_field_index_after_update() {
    let engine = make_engine();

    let row1 = serde_json::to_vec(&json!({"status": "active", "city": "beijing"})).unwrap();
    engine.insert("users", b"a", &row1).unwrap();

    // 更新 status
    let row1_updated =
        serde_json::to_vec(&json!({"status": "inactive", "city": "beijing"})).unwrap();
    engine.insert("users", b"a", &row1_updated).unwrap();

    // 查询 status=active 应为空
    let results = engine
        .query_by_field("users", "status", &json!("active"))
        .unwrap();
    assert!(results.is_empty());

    // 查询 status=inactive 应返回 a
    let results = engine
        .query_by_field("users", "status", &json!("inactive"))
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].0, b"a");
}

#[test]
fn test_field_index_non_indexed_field() {
    let engine = make_engine();

    let row = serde_json::to_vec(&json!({"status": "active", "age": 25})).unwrap();
    engine.insert("users", b"a", &row).unwrap();

    // age 不在 indexed 列表中，查询应返回空
    let results = engine.query_by_field("users", "age", &json!(25)).unwrap();
    assert!(results.is_empty());
}

#[test]
fn test_field_index_compact_rebuilds() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compact_idx.pksdb");
    let engine = PksEngine::open(&path).unwrap();

    engine
        .create_namespace_with_index("data", &["status".into()])
        .unwrap();

    let row1 = serde_json::to_vec(&json!({"status": "active"})).unwrap();
    let row2 = serde_json::to_vec(&json!({"status": "active"})).unwrap();
    let row3 = serde_json::to_vec(&json!({"status": "inactive"})).unwrap();

    engine.insert("data", b"keep1", &row1).unwrap();
    engine.insert("data", b"keep2", &row2).unwrap();
    engine.insert("data", b"deleted", &row3).unwrap();
    engine.remove("data", b"deleted").unwrap();
    engine.flush().unwrap();

    engine.compact().unwrap();

    // compact 后索引应该正确
    let results = engine
        .query_by_field("data", "status", &json!("active"))
        .unwrap();
    assert_eq!(results.len(), 2);

    let results = engine
        .query_by_field("data", "status", &json!("inactive"))
        .unwrap();
    assert!(results.is_empty());
}

#[test]
fn test_field_index_persistence_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("persist_idx.pksdb");

    // 写入
    {
        let engine = PksEngine::open(&path).unwrap();
        engine
            .create_namespace_with_index("items", &["category".into()])
            .unwrap();

        let row1 = serde_json::to_vec(&json!({"category": "food", "price": 10})).unwrap();
        let row2 = serde_json::to_vec(&json!({"category": "drink", "price": 5})).unwrap();
        engine.insert("items", b"item1", &row1).unwrap();
        engine.insert("items", b"item2", &row2).unwrap();
        engine.flush().unwrap();
    }

    // 重新打开，索引应重建
    {
        let engine = PksEngine::open(&path).unwrap();
        let results = engine
            .query_by_field("items", "category", &json!("food"))
            .unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].0, b"item1");
    }
}
