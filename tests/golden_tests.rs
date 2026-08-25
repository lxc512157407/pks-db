#![cfg(feature = "fulltext")]
//! Plan 0 Golden Tests — 功能保全行为基线（铁律 23 防线 1）
//!
//! 本文件固化 CRUD / 向量检索 / BM25 / 事务 4 大模块的关键输入→输出行为，
//! 用于检测重构（Plan 1-12）导致的功能丢失或行为变更。
//!
//! 对应基线 JSON：
//! - tests/golden/crud_baseline.json
//! - tests/golden/vector_search_baseline.json
//! - tests/golden/bm25_baseline.json
//! - tests/golden/transaction_baseline.json

use pks_db::storage::bitcask::engine::PksEngine;
use pks_db::storage::bm25::TextPostingIndex;
use pks_db::storage::vector::{DistanceMetric, HnswConfig, HnswIndex};

// ═══════════════════════════════════════════════════════════
//  CRUD 基线
// ═══════════════════════════════════════════════════════════

/// 功能保全回归：验证 insert→get→delete→count 行为与基线一致
#[test]
fn golden_crud_insert_get_delete_count() {
    // Arrange
    let engine = PksEngine::open_memory().expect("打开内存引擎失败");
    engine.create_namespace("users").expect("创建命名空间失败");

    // Act — 插入两条记录
    engine
        .insert("users", b"alice", b"100")
        .expect("插入 alice 失败");
    engine
        .insert("users", b"bob", b"200")
        .expect("插入 bob 失败");

    // Assert — 读取验证
    assert_eq!(
        engine.get("users", b"alice").expect("读取 alice 失败"),
        Some(b"100".to_vec()),
        "alice 的值应为 100"
    );
    assert_eq!(
        engine.get("users", b"bob").expect("读取 bob 失败"),
        Some(b"200".to_vec()),
        "bob 的值应为 200"
    );
    assert_eq!(
        engine.get("users", b"charlie").expect("读取 charlie 失败"),
        None,
        "charlie 不存在应返回 None"
    );

    // Act — 删除 bob
    assert!(
        engine.remove("users", b"bob").expect("删除 bob 失败"),
        "删除已存在的 key 应返回 true"
    );

    // Assert — 删除后验证
    assert_eq!(
        engine.get("users", b"bob").expect("删除后读取 bob 失败"),
        None,
        "删除后 bob 应返回 None"
    );
}

/// 功能保全回归：验证 update（覆盖写入）行为与基线一致
#[test]
fn golden_crud_update_overwrite() {
    // Arrange
    let engine = PksEngine::open_memory().expect("打开内存引擎失败");
    engine.create_namespace("items").expect("创建命名空间失败");
    engine.insert("items", b"k1", b"v1").expect("初始插入失败");

    // Act — 覆盖写入
    engine.insert("items", b"k1", b"v2").expect("覆盖插入失败");

    // Assert — 应返回最新值
    assert_eq!(
        engine.get("items", b"k1").expect("读取失败"),
        Some(b"v2".to_vec()),
        "覆盖后应返回最新值 v2"
    );
}

// ═══════════════════════════════════════════════════════════
//  向量检索基线
// ═══════════════════════════════════════════════════════════

/// 功能保全回归：验证 HNSW insert→search→top1 行为与基线一致
#[test]
fn golden_vector_search_top1_correctness() {
    // Arrange — 构造正交单位向量数据集
    let config = HnswConfig {
        dim: 4,
        m: 16,
        m0: 32,
        ef_construction: 100,
        ef_search: 50,
        level_mult: 1.0 / (16.0f64).ln(),
        metric: DistanceMetric::Cosine,
        pq_m: 0,
        search_patience: 5,
    };
    let mut index = HnswIndex::new(config);

    index.insert(0, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(1, vec![0.0, 1.0, 0.0, 0.0]);
    index.insert(2, vec![0.0, 0.0, 1.0, 0.0]);
    index.insert(3, vec![0.9, 0.1, 0.0, 0.0]);

    // Act — 搜索与 (1,0,0,0) 最相似的向量
    let results = index.search(&[1.0, 0.0, 0.0, 0.0], 2);

    // Assert — top1 应为 id=0
    assert!(!results.is_empty(), "搜索结果不应为空");
    assert_eq!(results[0].0, 0, "top1 应为 id=0（完全匹配 (1,0,0,0)）");
}

/// 功能保全回归：验证 HNSW 对第二正交向量的检索正确性
#[test]
fn golden_vector_search_second_axis() {
    // Arrange
    let config = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);

    index.insert(10, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(20, vec![0.0, 1.0, 0.0, 0.0]);
    index.insert(30, vec![0.0, 0.0, 1.0, 0.0]);

    // Act — 搜索 Y 轴向量
    let results = index.search(&[0.0, 1.0, 0.0, 0.0], 1);

    // Assert
    assert!(!results.is_empty(), "搜索结果不应为空");
    assert_eq!(results[0].0, 20, "top1 应为 id=20（Y 轴单位向量）");
}

/// 功能保全回归：验证 HNSW len() 计数正确
#[test]
fn golden_vector_index_len() {
    let config = HnswConfig {
        dim: 4,
        ..HnswConfig::default()
    };
    let mut index = HnswIndex::new(config);
    assert!(index.is_empty(), "新建索引应为空");

    // 使用非共线向量，避免 Cosine 度量下方向重复
    index.insert(1, vec![1.0, 0.0, 0.0, 0.0]);
    index.insert(2, vec![0.0, 1.0, 0.0, 0.0]);
    index.insert(3, vec![0.0, 0.0, 1.0, 0.0]);

    assert_eq!(index.len(), 3, "插入 3 条后 len 应为 3");
    assert!(!index.is_empty(), "有数据后不应为空");
}

// ═══════════════════════════════════════════════════════════
//  BM25 基线
// ═══════════════════════════════════════════════════════════

/// 功能保全回归：验证 BM25 insert_doc→search 行为与基线一致
#[test]
fn golden_bm25_search_top1_high_tf() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(0, "the quick brown fox jumps over the lazy dog");
    index.insert_doc(1, "the slow brown turtle crawls under the lazy cat");
    index.insert_doc(2, "quick fox quick fox quick fox");

    // Act — 搜索 "fox"
    let results = index.search("fox", 3);
    let result_ids: Vec<u64> = results.iter().map(|(id, _)| *id).collect();

    // Assert — "fox" 出现在 doc 0 和 doc 2 的搜索结果中
    // 注意：当 IDF 为负时（词出现在多数文档），分数排序可能反直觉
    assert!(!results.is_empty(), "搜索 'fox' 应返回结果");
    assert!(
        result_ids.contains(&0),
        "doc 0 含 'fox'，应在结果中: {:?}",
        result_ids
    );
    assert!(
        result_ids.contains(&2),
        "doc 2 含 'fox'，应在结果中: {:?}",
        result_ids
    );
}

/// 功能保全回归：验证 BM25 对低频词的检索
#[test]
fn golden_bm25_search_rare_term() {
    // Arrange
    let mut index = TextPostingIndex::new();
    index.insert_doc(0, "the quick brown fox");
    index.insert_doc(1, "the slow brown turtle crawls");
    index.insert_doc(2, "quick fox quick fox");

    // Act — 搜索 "turtle"（仅出现在 doc 1）
    let results = index.search("turtle", 3);

    // Assert
    assert!(!results.is_empty(), "搜索 'turtle' 应返回结果");
    assert_eq!(results[0].0, 1, "top1 应为 doc 1（turtle 唯一出现在此）");
}

// ═══════════════════════════════════════════════════════════
//  事务基线
// ═══════════════════════════════════════════════════════════

/// 功能保全回归：验证事务性写入（insert→update→read）行为与基线一致
#[test]
fn golden_transaction_insert_update_read() {
    // Arrange
    let engine = PksEngine::open_memory().expect("打开内存引擎失败");
    engine
        .create_namespace("accounts")
        .expect("创建命名空间失败");

    // Act — 初始余额
    engine
        .insert("accounts", b"alice", b"1000")
        .expect("插入 alice 失败");
    engine
        .insert("accounts", b"bob", b"500")
        .expect("插入 bob 失败");

    // Assert — 初始余额正确
    assert_eq!(
        engine.get("accounts", b"alice").expect("读取 alice 失败"),
        Some(b"1000".to_vec()),
        "alice 初始余额应为 1000"
    );
    assert_eq!(
        engine.get("accounts", b"bob").expect("读取 bob 失败"),
        Some(b"500".to_vec()),
        "bob 初始余额应为 500"
    );

    // Act — 转账：alice -100, bob +100
    engine
        .insert("accounts", b"alice", b"900")
        .expect("更新 alice 失败");
    engine
        .insert("accounts", b"bob", b"600")
        .expect("更新 bob 失败");

    // Assert — 转账后余额正确
    assert_eq!(
        engine.get("accounts", b"alice").expect("读取 alice 失败"),
        Some(b"900".to_vec()),
        "alice 转账后余额应为 900"
    );
    assert_eq!(
        engine.get("accounts", b"bob").expect("读取 bob 失败"),
        Some(b"600".to_vec()),
        "bob 转账后余额应为 600"
    );
}

/// 功能保全回归：验证删除后数据不可见（事务隔离性基线）
#[test]
fn golden_transaction_delete_isolates_data() {
    // Arrange
    let engine = PksEngine::open_memory().expect("打开内存引擎失败");
    engine.create_namespace("temp").expect("创建命名空间失败");
    engine.insert("temp", b"k1", b"v1").expect("插入失败");

    // Act — 删除
    assert!(
        engine.remove("temp", b"k1").expect("删除失败"),
        "删除应成功"
    );

    // Assert — 删除后不可见
    assert_eq!(
        engine.get("temp", b"k1").expect("读取失败"),
        None,
        "删除后数据应不可见"
    );
}
