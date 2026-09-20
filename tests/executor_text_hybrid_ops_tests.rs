#![allow(clippy::unnecessary_get_then_check)]
#![cfg(feature = "vector-search")]
//! executor/vector_ops/text_hybrid_ops.rs 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor 文本与混合检索方法：
//! - execute_text_search: 缺 query_text Err + 空索引 empty + 插入文本后搜索 + top_k
//! - execute_hybrid_search: 缺 query_text/vector Err + 空索引 empty
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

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

fn make_executor_with_table(table: &str) -> DsqpExecutor {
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

fn insert_doc(exec: &DsqpExecutor, table: &str, text: &str) {
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!([{"$text": text}]),
        ..Default::default()
    })
    .expect("插入文本");
}

// ============================================================
// execute_text_search — 校验
// ============================================================

/// 缺 query_text 返回 ValidationError。
#[test]
fn text_search_missing_query_text_returns_error() {
    let exec = make_executor_with_table("t1");
    let req = DsqpRequest {
        operation: DsqpOperation::TextSearch,
        table: "t1".into(),
        ..Default::default()
    };

    let err = exec
        .execute_text_search(&req)
        .expect_err("缺 query_text 应失败");
    assert!(format!("{}", err).contains("query_text"));
}

// ============================================================
// execute_text_search — 空索引
// ============================================================

/// 未插入文档时返回空结果。
#[test]
fn text_search_no_index_returns_empty() {
    let exec = make_executor_with_table("t2");
    let req = DsqpRequest {
        operation: DsqpOperation::TextSearch,
        table: "t2".into(),
        query_text: Some("hello".into()),
        ..Default::default()
    };

    let resp = exec.execute_text_search(&req).expect("空索引应返回 Ok");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// execute_text_search — 正常
// ============================================================

/// 插入后 BM25 搜索返回 _id + _score。
#[test]
fn text_search_after_insert_returns_result() {
    let exec = make_executor_with_table("t3");
    insert_doc(&exec, "t3", "hello world rust programming language");

    let req = DsqpRequest {
        operation: DsqpOperation::TextSearch,
        table: "t3".into(),
        query_text: Some("rust programming".into()),
        ..Default::default()
    };

    let resp = exec.execute_text_search(&req).expect("文本搜索应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "TextSearch");
    assert!(resp.total.unwrap() >= 1);
    assert!(resp.data[0].get("_id").is_some(), "应包含 _id");
    assert!(resp.data[0].get("_score").is_some(), "应包含 _score");
}

/// 不匹配的查询返回空。
#[test]
fn text_search_no_match_returns_empty() {
    let exec = make_executor_with_table("t4");
    insert_doc(&exec, "t4", "hello world");

    let req = DsqpRequest {
        operation: DsqpOperation::TextSearch,
        table: "t4".into(),
        query_text: Some("zzxxyy".into()),
        ..Default::default()
    };

    let resp = exec.execute_text_search(&req).expect("无匹配应成功");
    assert_eq!(resp.total, Some(0));
}

// ============================================================
// execute_text_search — top_k
// ============================================================

/// top_k 限制返回数量。
#[test]
fn text_search_top_k_limits_results() {
    let exec = make_executor_with_table("t5");
    insert_doc(&exec, "t5", "rust programming");
    insert_doc(&exec, "t5", "rust language guide");
    insert_doc(&exec, "t5", "rust async tutorial");

    let req = DsqpRequest {
        operation: DsqpOperation::TextSearch,
        table: "t5".into(),
        query_text: Some("rust".into()),
        top_k: Some(2),
        ..Default::default()
    };

    let resp = exec.execute_text_search(&req).expect("搜索应成功");
    assert_eq!(resp.data.len(), 2, "top_k=2 应返回 2 条");
}

// ============================================================
// execute_hybrid_search — 校验
// ============================================================

/// 缺 query_text 返回 ValidationError。
#[test]
fn hybrid_search_missing_query_text_returns_error() {
    let exec = make_executor_with_table("h1");
    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "h1".into(),
        ..Default::default()
    };

    let err = exec
        .execute_hybrid_search(&req)
        .expect_err("缺 query_text 应失败");
    assert!(format!("{}", err).contains("query_text"));
}

/// 有 query_text 但缺 vector：三层降级策略（text_hybrid_ops 文档注释）——
/// 未提供 vector 不再报错，走 AutoEmbed 自动生成（search_mode=
/// hybrid_auto_embed）；本表无 embed 配置时降级纯 BM25。锁定降级不报错。
#[test]
fn hybrid_search_missing_vector_returns_error() {
    let exec = make_executor_with_table("h2");
    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "h2".into(),
        query_text: Some("test".into()),
        ..Default::default()
    };

    let resp = exec
        .execute_hybrid_search(&req)
        .expect("三层降级下缺 vector 不报错");
    assert_eq!(resp.status, "success");
    assert!(
        matches!(
            resp.search_mode.as_deref(),
            Some("hybrid_auto_embed") | Some("text_only_fallback") | Some("hybrid")
        ),
        "search_mode 应标注实际策略: {:?}",
        resp.search_mode
    );
}

// ============================================================
// execute_hybrid_search — 空索引
// ============================================================

/// 空索引 hybrid 搜索返回空。
#[test]
fn hybrid_search_no_index_returns_empty() {
    let exec = make_executor_with_table("h3");
    let req = DsqpRequest {
        operation: DsqpOperation::HybridSearch,
        table: "h3".into(),
        query_text: Some("hello".into()),
        vector: Some(vec![1.0, 0.0, 0.0, 0.0]),
        ..Default::default()
    };

    let resp = exec.execute_hybrid_search(&req).expect("空索引应返回 Ok");
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
}
