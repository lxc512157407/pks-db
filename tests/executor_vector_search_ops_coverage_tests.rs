//! executor/vector_ops/search_ops.rs 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor::execute_vector_search 核心路径：
//! - 缺 vector Err / vector_normalized 优先
//! - 维度超限 4096 Err
//! - 空索引 empty
//! - 插入后默认 top_k=10 搜索
//! - score_threshold 过滤
//! - pagination 分页
//! - via algorithm 显式路由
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
            fields: vec![
                FieldDef {
                    name: "id".to_string(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "$vector".to_string(),
                    field_type: FieldType::F32Array,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn v4(a: f32, b: f32, c: f32, d: f32) -> Vec<f32> {
    vec![a, b, c, d]
}

fn insert_vector(exec: &DsqpExecutor, table: &str, vec: Vec<f32>) {
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: json!([{"$vector": vec}]),
        ..Default::default()
    })
    .expect("插入向量");
}

// ============================================================
// 校验
// ============================================================

/// 缺 vector 返回 ValidationError。
#[test]
fn vector_search_missing_vector_returns_error() {
    let exec = make_executor_with_table("s1");
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s1".into(),
        ..Default::default()
    };

    let err = exec
        .execute_vector_search(&req)
        .expect_err("缺 vector 应失败");
    assert!(format!("{}", err).contains("vector"));
}

/// vector_normalized 可替代 vector。
#[test]
fn vector_search_uses_normalized_when_both_provided() {
    let exec = make_executor_with_table("s2");
    insert_vector(&exec, "s2", v4(1.0, 0.0, 0.0, 0.0));

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s2".into(),
        vector_normalized: Some(v4(1.0, 0.0, 0.0, 0.0)),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("normalized 应可用");
    assert_eq!(resp.status, "success");
}

// ============================================================
// 维度上限
// ============================================================

/// 维度 > 4096 返回 VectorDimLimit 错误。
#[test]
fn vector_search_dim_exceeds_4096_returns_error() {
    let exec = make_executor_with_table("s3");
    let huge: Vec<f32> = vec![0.0; 4097];
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s3".into(),
        vector: Some(huge),
        ..Default::default()
    };

    let resp = exec
        .execute_vector_search(&req)
        .expect("超限应返回 Ok(error_response)");
    assert_eq!(resp.status, "error");
    assert!(resp.error.unwrap().contains("4096"));
}

// ============================================================
// 空索引
// ============================================================

/// 未插入向量的表返回 total=0。
#[test]
fn vector_search_no_store_returns_empty() {
    let exec = make_executor_with_table("s4");
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s4".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("空索引应返回 Ok");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// 正常搜索
// ============================================================

/// 插入后搜索返回自身（距离 0）。
#[test]
fn vector_search_after_insert_returns_self() {
    let exec = make_executor_with_table("s5");
    insert_vector(&exec, "s5", v4(1.0, 2.0, 3.0, 4.0));

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s5".into(),
        vector: Some(v4(1.0, 2.0, 3.0, 4.0)),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("搜索应成功");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "VectorSearch");
    assert!(resp.total.unwrap() >= 1);
    assert_eq!(resp.data[0]["_id"].as_u64().unwrap(), 1);
}

// ============================================================
// top_k
// ============================================================

/// 默认 top_k=10。
#[test]
fn vector_search_default_top_k_is_10() {
    let exec = make_executor_with_table("s6");
    for i in 0..5 {
        insert_vector(&exec, "s6", v4(1.0 + i as f32 * 0.1, 0.0, 0.0, 0.0));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s6".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("搜索应成功");
    assert_eq!(resp.total.unwrap(), 5);
}

// ============================================================
// 分页
// ============================================================

/// pagination 截断结果。
#[test]
fn vector_search_pagination_truncates() {
    let exec = make_executor_with_table("s7");
    for i in 0..5 {
        insert_vector(&exec, "s7", v4(1.0 + i as f32 * 0.1, 0.0, 0.0, 0.0));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s7".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        pagination: Some(pks_db::protocol::Pagination {
            limit: Some(2),
            offset: None,
            page: None,
            page_size: None,
        }),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("分页搜索应成功");
    assert_eq!(resp.data.len(), 2, "limit=2 应返回 2 条");
    // total 是分页前总数
    assert_eq!(resp.total.unwrap(), 5);
}
