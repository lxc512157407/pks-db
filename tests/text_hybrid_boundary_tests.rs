#![allow(clippy::unnecessary_get_then_check)]
#![cfg(feature = "vector-search")]
//! execute_hybrid_search 边界与正常路径集成测试
//!
//! 补全 executor_text_hybrid_ops_coverage_tests.rs 缺失的场景：
//! - 正常路径（插入 $text + $vector 后融合搜索返回结果）
//! - top_k 截断
//! - 自定义 rrf_k 参数生效
//! - top_k=1 最小截断边界
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 行为命名）。

use std::sync::Arc;

use dashmap::DashMap;
use serde_json::json;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

// ============================================================
// helpers
// ============================================================

/// 构造支持 $text 的 entity executor（$vector 通过字段名约定自动索引，无需声明类型）
fn make_executor_with_text_and_vector(table: &str, _dim: usize) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        table.to_string(),
        EntityDef {
            table_name: table.to_string(),
        cluster_by: None,
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "$text".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

/// 插入一条带文本和向量的文档
fn insert_doc(exec: &DsqpExecutor, table: &str, text: &str, vector: &[f32]) {
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!([{
            "$text": text,
            "$vector": vector.iter().map(|f| json!(f)).collect::<Vec<_>>()
        }]),
        ..Default::default()
    })
    .expect("插入文档失败");
}

// ============================================================
// 正常路径 — 融合搜索返回结果
// ============================================================

/// 插入文本+向量后，HybridSearch 应返回融合排序结果。
#[test]
fn hybrid_search_after_insert_returns_fused_results() {
    // Arrange — 3 条文档，query 同时匹配文本和向量
    let exec = make_executor_with_text_and_vector("ht1", 4);
    insert_doc(
        &exec,
        "ht1",
        "rust programming language",
        &[1.0, 0.0, 0.0, 0.0],
    );
    insert_doc(&exec, "ht1", "rust async runtime", &[0.9, 0.1, 0.0, 0.0]);
    insert_doc(&exec, "ht1", "python scripting", &[0.0, 1.0, 0.0, 0.0]);

    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht1".into(),
        query_text: Some("rust".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(3),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_hybrid_search(&req).expect("融合搜索应成功");

    // Assert — 应返回包含 rust 的文档
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "HybridSearch");
    assert!(resp.total.unwrap() >= 1, "应至少返回 1 条 rust 相关结果");
    // 每条结果应含 _id 和 _score
    assert!(resp.data[0].get("_id").is_some(), "应包含 _id");
    assert!(resp.data[0].get("_score").is_some(), "应包含 _score");
}

// ============================================================
// top_k 截断
// ============================================================

/// top_k=1 时应只返回 1 条结果（最强匹配）。
#[test]
fn hybrid_search_top_k_one_returns_single_result() {
    // Arrange
    let exec = make_executor_with_text_and_vector("ht2", 4);
    insert_doc(&exec, "ht2", "rust programming", &[1.0, 0.0, 0.0, 0.0]);
    insert_doc(&exec, "ht2", "rust language", &[0.95, 0.05, 0.0, 0.0]);
    insert_doc(&exec, "ht2", "rust guide", &[0.9, 0.1, 0.0, 0.0]);

    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht2".into(),
        query_text: Some("rust".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(1),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_hybrid_search(&req).expect("搜索应成功");

    // Assert — top_k=1 严格截断
    assert_eq!(resp.data.len(), 1, "top_k=1 应只返回 1 条");
}

/// top_k=2 时应返回最多 2 条。
#[test]
fn hybrid_search_top_k_two_returns_at_most_two() {
    // Arrange
    let exec = make_executor_with_text_and_vector("ht3", 4);
    insert_doc(&exec, "ht3", "rust programming", &[1.0, 0.0, 0.0, 0.0]);
    insert_doc(&exec, "ht3", "rust language", &[0.9, 0.1, 0.0, 0.0]);
    insert_doc(&exec, "ht3", "rust async", &[0.8, 0.2, 0.0, 0.0]);
    insert_doc(&exec, "ht3", "rust tutorial", &[0.7, 0.3, 0.0, 0.0]);

    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht3".into(),
        query_text: Some("rust".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(2),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_hybrid_search(&req).expect("搜索应成功");

    // Assert
    assert!(resp.data.len() <= 2, "top_k=2 应至多返回 2 条");
}

// ============================================================
// rrf_k 参数生效
// ============================================================

/// 自定义 rrf_k 应影响分数计算（但不影响结果数量）。
#[test]
fn hybrid_search_custom_rrf_k_affects_scores() {
    // Arrange — 相同数据，不同 rrf_k
    let exec = make_executor_with_text_and_vector("ht4", 4);
    insert_doc(&exec, "ht4", "rust programming", &[1.0, 0.0, 0.0, 0.0]);
    insert_doc(&exec, "ht4", "rust language", &[0.9, 0.1, 0.0, 0.0]);

    let base_req = |rrf_k: u32| DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht4".into(),
        query_text: Some("rust".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(2),
        rrf_k: Some(rrf_k),
        ..Default::default()
    };

    // Act
    let resp_k60 = exec
        .execute_hybrid_search(&base_req(60))
        .expect("k=60 应成功");
    let resp_k1 = exec
        .execute_hybrid_search(&base_req(1))
        .expect("k=1 应成功");

    // Assert — 两者都返回结果，rrf_k 越小分数越大
    assert!(!resp_k60.data.is_empty(), "k=60 应有结果");
    assert!(!resp_k1.data.is_empty(), "k=1 应有结果");

    let score_k60 = resp_k60.data[0].get("_score");
    let score_k1 = resp_k1.data[0].get("_score");
    assert!(score_k60.is_some() && score_k1.is_some(), "应含 _score");

    // rrf_k=1 时首条分数应大于 rrf_k=60 时（1/(1+1) > 1/(60+1)）
    let s60 = score_k60.unwrap().as_f64().unwrap_or(0.0);
    let s1 = score_k1.unwrap().as_f64().unwrap_or(0.0);
    assert!(s1 >= s60, "rrf_k=1 分数 {} 应 >= rrf_k=60 分数 {}", s1, s60);
}

// ============================================================
// 文本不匹配但向量匹配（单侧检索 fallback）
// ============================================================

/// query_text 无匹配但向量有匹配时，应仍返回稠密侧结果。
#[test]
fn hybrid_search_text_no_match_vector_match_returns_dense_only() {
    // Arrange
    let exec = make_executor_with_text_and_vector("ht5", 4);
    insert_doc(&exec, "ht5", "python scripting", &[1.0, 0.0, 0.0, 0.0]);

    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht5".into(),
        // query_text 不匹配任何文档
        query_text: Some("zzxxyyNotFound".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(5),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_hybrid_search(&req).expect("搜索应成功");

    // Assert — 稠密侧有结果，RRF 融合后应返回
    assert_eq!(resp.status, "success");
    assert!(
        resp.total.unwrap() >= 1,
        "向量侧匹配应返回结果（单侧 fallback）"
    );
}

/// 向量不匹配但文本有匹配时，应仍返回稀疏侧结果。
#[test]
fn hybrid_search_vector_no_match_text_match_returns_sparse_only() {
    // Arrange — 插入一个正交向量（与 query 不相似）
    let exec = make_executor_with_text_and_vector("ht6", 4);
    insert_doc(
        &exec,
        "ht6",
        "rust programming language",
        &[0.0, 0.0, 0.0, 1.0],
    );

    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "ht6".into(),
        query_text: Some("rust".into()),
        // 查询向量与文档向量正交（相似度低）
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        top_k: Some(5),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_hybrid_search(&req).expect("搜索应成功");

    // Assert — HNSW 仍会返回 k*3 个最近邻（即使相似度低），融合后应有结果
    assert_eq!(resp.status, "success");
    // BM25 侧匹配 "rust"，应至少返回 1 条
    assert!(resp.total.unwrap() >= 1, "文本侧匹配应返回结果");
}
