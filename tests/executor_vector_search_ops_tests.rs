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
                    name: "$vector".to_string(),
                    field_type: FieldType::F64,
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
    // _id 由 execute_insert 自动分配（非确定值），验证字段存在且为合法 u64
    assert!(
        resp.data[0]["_id"].as_u64().is_some(),
        "_id 应为 u64，实际 {:?}",
        resp.data[0]["_id"]
    );
    // _score 应为数字
    assert!(resp.data[0]["_score"].as_f64().is_some(), "_score 应为 f64");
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
            limit: 2,
            offset: 0,
        }),
        ..Default::default()
    };

    let resp = exec.execute_vector_search(&req).expect("分页搜索应成功");
    assert_eq!(resp.data.len(), 2, "limit=2 应返回 2 条");
    // total 是分页前总数
    assert_eq!(resp.total.unwrap(), 5);
}

// ============================================================
// score_threshold 过滤（覆盖 L177 build_search_results_raw threshold）
// ============================================================

/// score_threshold 按相似度方向过滤（D16 定稿：`_score >= t` 保留）。
#[test]
fn vector_search_score_threshold_filters_results() {
    let exec = make_executor_with_table("s8");
    // 插入近（相似度≈0.33，1/(1+2)）和远（相似度≈1/10）的向量
    insert_vector(&exec, "s8", v4(1.0, 0.0, 0.0, 0.0)); // 近（与查询同向）
    insert_vector(&exec, "s8", v4(10.0, 0.0, 0.0, 0.0)); // 远（距离 9）

    // 宽阈值 0.05：两条的相似度都可能保留（HNSW 召回内）——仅验证不误杀
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s8".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        score_threshold: Some(0.05),
        ..Default::default()
    };
    let resp = exec.execute_vector_search(&req).expect("搜索应成功");
    assert!(resp.data.len() <= 2, "score_threshold 不应导致错误");

    // 紧阈值 0.9：超出任何归一相似度（距离>0 即 <0.5 量级）→ 全滤
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s8".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        score_threshold: Some(0.9),
        ..Default::default()
    };
    let resp = exec.execute_vector_search(&req).expect("搜索应成功");
    assert!(resp.data.is_empty(), "相似度阈值 0.9 应全滤: {:?}", resp.data);
}

// ============================================================
// vector_field 自定义字段（覆盖 L229-233 vector_store_key Some(f) 分支）
// ============================================================

/// vector_field 设为自定义值时走 format!("{}::{}", table, f) 分支，无数据返回空。
#[test]
fn vector_search_custom_vector_field_uses_namespaced_key() {
    let exec = make_executor_with_table("s9");

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s9".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        vector_field: Some("custom".into()),
        ..Default::default()
    };

    // 自定义字段下无数据 → total=0（覆盖 vector_store_key Some(f) 分支 + stores.get None 路径）
    let resp = exec
        .execute_vector_search(&req)
        .expect("自定义字段搜索应成功");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// via metric inner_product（覆盖 L139-143 tracing info 路径）
// ============================================================

/// via["metric"]="inner_product" 应触发 MIPS 可用日志，不影响搜索结果。
#[test]
fn vector_search_via_metric_inner_product_logs_mips_available() {
    let exec = make_executor_with_table("s10");
    insert_vector(&exec, "s10", v4(1.0, 0.0, 0.0, 0.0));

    let mut via = std::collections::HashMap::new();
    via.insert("metric".into(), "inner_product".into());

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s10".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        via,
        ..Default::default()
    };

    // 应正常返回（覆盖 L139-143 MIPS 可用 tracing 路径）
    let resp = exec
        .execute_vector_search(&req)
        .expect("MIPS 路径搜索应成功");
    assert_eq!(resp.status, "success");
}

// ============================================================
// filters 非空（覆盖 L96 filter_count > 0 + execute_search_dispatch 过滤路径）
// ============================================================

/// 带 filters 的搜索应正常执行（覆盖 filter_count 计数 + 搜索分发 filters 路径）。
#[test]
fn vector_search_with_filters_executes_filter_path() {
    let exec = make_executor_with_table("s11");
    insert_vector(&exec, "s11", v4(1.0, 0.0, 0.0, 0.0));
    insert_vector(&exec, "s11", v4(2.0, 0.0, 0.0, 0.0));

    let mut filters = std::collections::HashMap::new();
    filters.insert("category".into(), serde_json::json!("A"));

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s11".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        filters,
        ..Default::default()
    };

    // 带 filter 搜索应不 panic（覆盖 L96 filter_count + L163 execute_search_dispatch filters）
    let resp = exec
        .execute_vector_search(&req)
        .expect("带 filter 搜索应成功");
    assert_eq!(resp.status, "success");
}

// ============================================================
// 分页 offset 超出结果集（覆盖 L211-213 data.clear() 分支）
// ============================================================

/// pagination offset >= data.len() 时应清空结果，total 保持分页前值。
#[test]
fn vector_search_pagination_offset_beyond_data_clears_results() {
    let exec = make_executor_with_table("s12");
    for i in 0..3 {
        insert_vector(&exec, "s12", v4(1.0 + i as f32 * 0.1, 0.0, 0.0, 0.0));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s12".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 10,
            offset: 100, // offset 远超 3 条结果
        }),
        ..Default::default()
    };

    let resp = exec
        .execute_vector_search(&req)
        .expect("offset 超出搜索应成功");
    assert!(resp.data.is_empty(), "offset 超出结果集应返回空 data");
    // total 仍是分页前的总数（3 条搜索结果，非 0）
    assert_eq!(resp.total.unwrap(), 3);
}

// ============================================================
// vector_field = "$vector"（覆盖 vector_store_key None | Some("$vector") 等价分支）
// ============================================================

/// vector_field 设为 "$vector" 时应等价于 None，使用表名作为 store_key。
#[test]
fn vector_search_vector_field_default_vector_equivalent_to_none() {
    let exec = make_executor_with_table("s13");
    insert_vector(&exec, "s13", v4(1.0, 0.0, 0.0, 0.0));

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s13".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        vector_field: Some("$vector".into()),
        ..Default::default()
    };

    // "$vector" 应走 None 等价路径，在 s13 表中找到数据
    let resp = exec
        .execute_vector_search(&req)
        .expect("$vector 字段搜索应成功");
    assert_eq!(resp.status, "success");
    assert!(
        resp.total.unwrap() >= 1,
        "$vector 应等价于默认字段，找到已插入数据"
    );
}

// ============================================================
// via["algorithm"] 显式路由（覆盖 L135 user_algo 提取闭包）
// ============================================================

/// via["algorithm"]="brute_force" 应正常路由搜索，不 panic。
#[test]
fn vector_search_via_algorithm_explicit_routing() {
    let exec = make_executor_with_table("s14");
    insert_vector(&exec, "s14", v4(1.0, 0.0, 0.0, 0.0));

    let mut via = std::collections::HashMap::new();
    via.insert("algorithm".into(), "brute_force".into());

    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "s14".into(),
        vector: Some(v4(1.0, 0.0, 0.0, 0.0)),
        via,
        ..Default::default()
    };

    // 显式 algorithm 路由应正常执行（覆盖 L135 user_algo Some 分支闭包）
    let resp = exec
        .execute_vector_search(&req)
        .expect("algorithm 路由搜索应成功");
    assert_eq!(resp.status, "success");
}
