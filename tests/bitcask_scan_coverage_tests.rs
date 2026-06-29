//! bitcask/engine/scan.rs 专项覆盖率测试
//!
//! 覆盖 PksEngine 的扫描/迭代 API：
//! - iter（全量迭代）
//! - iter_values（全量 value，不含 key）
//! - iter_where（带 key 谓词的迭代）
//! - iter_values_where（带 key 谓词的 value 迭代）
//! - for_each_value（按物理顺序回调）
//! - find_range_sorted（ZoneMap 范围查询）
//! - query_by_field（倒排索引 + ZoneMap 自适应）

use pks_db::storage::bitcask::engine::PksEngine;
use serde_json::json;

// ---------------------------------------------------------------------------
// iter — 全量迭代
// ---------------------------------------------------------------------------

/// 验证 iter 在空命名空间返回空 Vec。
#[test]
fn iter_on_empty_namespace_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine.iter("ns").expect("iter 失败");

    // Assert
    assert!(result.is_empty());
}

/// 验证 iter 返回所有插入的键值对。
#[test]
fn iter_returns_all_inserted_pairs() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert k1 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert k2 失败");
    engine.insert("ns", b"k3", b"v3").expect("insert k3 失败");

    // Act
    let mut result = engine.iter("ns").expect("iter 失败");
    result.sort_by_key(|(k, _)| k.clone());

    // Assert
    assert_eq!(result.len(), 3);
    assert_eq!(result[0].0, b"k1");
    assert_eq!(result[0].1, b"v1");
    assert_eq!(result[1].0, b"k2");
    assert_eq!(result[2].0, b"k3");
}

/// 验证 iter 在命名空间不存在时返回错误。
#[test]
fn iter_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    let result = engine.iter("no_such_ns");
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// iter_values — 仅 value
// ---------------------------------------------------------------------------

/// 验证 iter_values 仅返回 value（不含 key）。
#[test]
fn iter_values_returns_only_values() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");

    // Act
    let mut result = engine.iter_values("ns").expect("iter_values 失败");
    result.sort();

    // Assert
    assert_eq!(result.len(), 2);
    assert_eq!(result[0], b"v1");
    assert_eq!(result[1], b"v2");
}

/// 验证 iter_values 在空命名空间返回空。
#[test]
fn iter_values_on_empty_namespace_returns_empty() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    let result = engine.iter_values("ns").expect("iter_values 失败");
    assert!(result.is_empty());
}

// ---------------------------------------------------------------------------
// iter_where — 带 key 谓词
// ---------------------------------------------------------------------------

/// 验证 iter_where 用谓词过滤 key。
#[test]
fn iter_where_filters_by_predicate() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"apple", b"a").expect("insert 失败");
    engine.insert("ns", b"banana", b"b").expect("insert 失败");
    engine.insert("ns", b"cherry", b"c").expect("insert 失败");

    // Act — 仅保留以 'b' 开头的 key
    let mut result = engine
        .iter_where("ns", |k| k.starts_with(b"b"))
        .expect("iter_where 失败");

    // Assert
    assert_eq!(result.len(), 1);
    result.sort_by_key(|(k, _)| k.clone());
    assert_eq!(result[0].0, b"banana");
    assert_eq!(result[0].1, b"b");
}

/// 验证 iter_where 谓词匹配 0 个时返回空。
#[test]
fn iter_where_no_matches_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");

    // Act
    let result = engine
        .iter_where("ns", |k| k == b"nonexistent")
        .expect("iter_where 失败");

    // Assert
    assert!(result.is_empty());
}

// ---------------------------------------------------------------------------
// iter_values_where — 带 key 谓词的 value 迭代
// ---------------------------------------------------------------------------

/// 验证 iter_values_where 仅返回满足谓词的 value。
#[test]
fn iter_values_where_filters_values() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"keep1", b"v1").expect("insert 失败");
    engine.insert("ns", b"drop", b"v2").expect("insert 失败");
    engine.insert("ns", b"keep2", b"v3").expect("insert 失败");

    // Act
    let mut result = engine
        .iter_values_where("ns", |k| k.starts_with(b"keep"))
        .expect("iter_values_where 失败");
    result.sort();

    // Assert
    assert_eq!(result.len(), 2);
    assert_eq!(result[0], b"v1");
    assert_eq!(result[1], b"v3");
}

// ---------------------------------------------------------------------------
// for_each_value — 按物理顺序回调
// ---------------------------------------------------------------------------

/// 验证 for_each_value 对每个 value 调用回调。
#[test]
fn for_each_value_invokes_callback_for_each() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k1", b"v1").expect("insert 失败");
    engine.insert("ns", b"k2", b"v2").expect("insert 失败");

    // Act
    let mut collected = Vec::new();
    engine
        .for_each_value("ns", |v| {
            collected.push(v.to_vec());
        })
        .expect("for_each_value 失败");

    // Assert — 两个 value 都应被回调
    collected.sort();
    assert_eq!(collected.len(), 2);
    assert_eq!(collected[0], b"v1");
    assert_eq!(collected[1], b"v2");
}

/// 验证 for_each_value 在空命名空间不调用回调。
#[test]
fn for_each_value_on_empty_namespace_no_callbacks() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    let mut count = 0;

    // Act
    engine
        .for_each_value("ns", |_| {
            count += 1;
        })
        .expect("for_each_value 失败");

    // Assert
    assert_eq!(count, 0);
}

/// 验证 for_each_value 在命名空间不存在时返回错误。
#[test]
fn for_each_value_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    let result = engine.for_each_value("no_such_ns", |_| {});
    assert!(result.is_err());
}

// ---------------------------------------------------------------------------
// find_range_sorted — ZoneMap 范围查询
// ---------------------------------------------------------------------------

/// 验证 find_range_sorted 在无数据时返回空。
#[test]
fn find_range_sorted_empty_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine.find_range_sorted("score", 0.0, 100.0);

    // Assert — 无 ZoneMap 数据时返回空
    assert!(result.is_empty());
}

// ---------------------------------------------------------------------------
// query_by_field — 倒排索引查询
// ---------------------------------------------------------------------------

/// 验证 query_by_field 在无索引/无数据时返回空。
#[test]
fn query_by_field_no_index_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act
    let result = engine
        .query_by_field("ns", "category", &json!("electronics"))
        .expect("query_by_field 失败");

    // Assert — 无倒排索引，返回空
    assert!(result.is_empty());
}

/// 验证 query_by_field 在命名空间不存在时返回错误。
#[test]
fn query_by_field_nonexistent_namespace_returns_error() {
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    let result = engine.query_by_field("no_such_ns", "f", &json!(1));
    assert!(result.is_err());
}

/// 验证 query_by_field 数值查询无 ZoneMap 候选时返回空。
#[test]
fn query_by_field_numeric_no_candidates_returns_empty() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");

    // Act — 数值查询，但无 ZoneMap 数据，候选集为空（或 None）
    let result = engine
        .query_by_field("ns", "price", &json!(99.99))
        .expect("query_by_field 失败");

    // Assert — 无数据时返回空
    assert!(result.is_empty());
}

// ---------------------------------------------------------------------------
// 多命名空间隔离
// ---------------------------------------------------------------------------

/// 验证 iter 在多命名空间间隔离。
#[test]
fn iter_isolates_between_namespaces() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns_a").expect("创建 ns_a 失败");
    engine.create_namespace("ns_b").expect("创建 ns_b 失败");
    engine
        .insert("ns_a", b"shared", b"from_a")
        .expect("insert a 失败");
    engine
        .insert("ns_b", b"shared", b"from_b")
        .expect("insert b 失败");
    engine
        .insert("ns_a", b"only_a", b"a2")
        .expect("insert a2 失败");

    // Act
    let result_a = engine.iter("ns_a").expect("iter ns_a 失败");
    let result_b = engine.iter("ns_b").expect("iter ns_b 失败");

    // Assert
    assert_eq!(result_a.len(), 2, "ns_a 应有 2 条");
    assert_eq!(result_b.len(), 1, "ns_b 应有 1 条");
}

/// 验证 iter 在 insert 覆盖后返回最新值。
#[test]
fn iter_after_overwrite_returns_latest() {
    // Arrange
    let engine = PksEngine::open_memory().expect("open_memory 失败");
    engine.create_namespace("ns").expect("创建命名空间失败");
    engine.insert("ns", b"k", b"old").expect("insert old 失败");
    engine.insert("ns", b"k", b"new").expect("insert new 失败");

    // Act
    let result = engine.iter("ns").expect("iter 失败");

    // Assert
    assert_eq!(result.len(), 1, "覆盖后应仍只有 1 条");
    assert_eq!(result[0].1, b"new", "iter 应返回最新值");
}
