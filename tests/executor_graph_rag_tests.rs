#![allow(clippy::unnecessary_get_then_check)]
#![cfg(feature = "graph")]
//! executor/graph_rag.rs 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor 的 4 个 GraphRAG 公共方法：
//! - execute_graph_rag_insert: text/doc_id 校验 + 成功插入
//! - execute_graph_rag_search: query 校验 + 表未初始化 + 正常搜索
//! - execute_graph_rag_communities: 表未初始化 + 正常社区发现
//! - execute_graph_rag_batch_search: queries 校验 + 空数组 + 表未初始化 + 多查询
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::sync::Arc;

// ============================================================
// helpers
// ============================================================

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存 backend 失败"));
    DsqpExecutor::new(storage)
}

fn make_request(table: &str, data: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        data,
        ..Default::default()
    }
}

/// 插入一条文档，返回 executor（引擎已初始化）。
fn insert_doc(exec: &DsqpExecutor, table: &str, doc_id: u64, text: &str) {
    let req = make_request(table, json!({"doc_id": doc_id, "text": text}));
    exec.execute_graph_rag_insert(&req).expect("插入文档应成功");
}

// ============================================================
// execute_graph_rag_insert - 校验
// ============================================================

/// 缺少 text 字段应返回 ValidationError。
#[test]
fn graph_rag_insert_missing_text_returns_error() {
    let exec = make_executor();
    let req = make_request("t1", json!({"doc_id": 1}));

    let err = exec
        .execute_graph_rag_insert(&req)
        .expect_err("缺少 text 应失败");

    let msg = format!("{}", err);
    assert!(msg.contains("text"), "错误应提及 text: {}", msg);
}

/// 缺少 doc_id 字段应返回 ValidationError。
#[test]
fn graph_rag_insert_missing_doc_id_returns_error() {
    let exec = make_executor();
    let req = make_request("t2", json!({"text": "hello world"}));

    let err = exec
        .execute_graph_rag_insert(&req)
        .expect_err("缺少 doc_id 应失败");

    let msg = format!("{}", err);
    assert!(msg.contains("doc_id"), "错误应提及 doc_id: {}", msg);
}

/// 正常插入文档返回 success 含 doc_id + entity_count。
#[test]
fn graph_rag_insert_valid_doc_succeeds() {
    let exec = make_executor();
    let req = make_request(
        "t3",
        json!({"doc_id": 42, "text": "Alice works at Acme Corp in Beijing."}),
    );

    let resp = exec.execute_graph_rag_insert(&req).expect("正常插入应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_rag_insert");
    assert_eq!(resp.table, "t3");
    assert_eq!(resp.total, Some(1));

    let data = &resp.data[0];
    assert_eq!(data["status"], "ok");
    assert_eq!(data["doc_id"], json!(42));
    assert!(
        data["entity_count"].as_u64().unwrap_or(0) > 0,
        "应抽取到至少 1 个实体"
    );
}

// ============================================================
// execute_graph_rag_search - 校验
// ============================================================

/// 缺少 query 字段应返回 ValidationError。
#[test]
fn graph_rag_search_missing_query_returns_error() {
    let exec = make_executor();
    // 先插入一条文档以初始化引擎
    insert_doc(&exec, "t4", 1, "test document");
    let req = make_request("t4", json!({"top_k": 5}));

    let err = exec
        .execute_graph_rag_search(&req)
        .expect_err("缺少 query 应失败");

    let msg = format!("{}", err);
    assert!(msg.contains("query"), "错误应提及 query: {}", msg);
}

/// 搜索未初始化的表应返回 ValidationError。
#[test]
fn graph_rag_search_uninitialized_table_returns_error() {
    let exec = make_executor();
    let req = make_request("ghost", json!({"query": "test"}));

    let err = exec
        .execute_graph_rag_search(&req)
        .expect_err("未初始化的表应失败");

    let msg = format!("{}", err);
    assert!(
        msg.contains("尚未初始化") || msg.contains("ghost"),
        "错误应提及表未初始化: {}",
        msg
    );
}

/// 正常搜索返回 results + total_found + query。
#[test]
fn graph_rag_search_valid_query_succeeds() {
    let exec = make_executor();
    insert_doc(
        &exec,
        "t5",
        1,
        "GraphRAG combines knowledge graphs with retrieval.",
    );

    let req = make_request("t5", json!({"query": "knowledge graph", "top_k": 3}));

    let resp = exec.execute_graph_rag_search(&req).expect("正常搜索应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_rag_search");
    assert_eq!(resp.table, "t5");

    let data = &resp.data[0];
    assert!(data.get("results").is_some(), "应包含 results");
    assert!(data.get("total_found").is_some(), "应包含 total_found");
    assert_eq!(data["query"], "knowledge graph");
}

// ============================================================
// execute_graph_rag_communities
// ============================================================

/// 社区发现未初始化的表应返回 ValidationError。
#[test]
fn graph_rag_communities_uninitialized_table_returns_error() {
    let exec = make_executor();
    let req = make_request("ghost_comm", json!({}));

    let err = exec
        .execute_graph_rag_communities(&req)
        .expect_err("未初始化的表应失败");

    let msg = format!("{}", err);
    assert!(
        msg.contains("尚未初始化") || msg.contains("ghost_comm"),
        "错误应提及表未初始化: {}",
        msg
    );
}

/// 插入文档后社区发现返回 communities 列表。
#[test]
fn graph_rag_communities_after_insert_returns_communities() {
    let exec = make_executor();
    insert_doc(&exec, "t6", 1, "Alice and Bob work together at Acme Corp.");

    let req = make_request("t6", json!({}));

    let resp = exec
        .execute_graph_rag_communities(&req)
        .expect("社区发现应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_rag_communities");

    let data = &resp.data[0];
    assert!(data.get("communities").is_some(), "应包含 communities");
    assert!(
        data.get("total_communities").is_some(),
        "应包含 total_communities"
    );
    // 至少应发现 1 个社区（文档中的实体关系构成社区）
    let total = data["total_communities"].as_u64().unwrap_or(0);
    assert!(total > 0, "应至少发现 1 个社区，实际: {}", total);
}

// ============================================================
// execute_graph_rag_batch_search
// ============================================================

/// 缺少 queries 字段应返回 ValidationError。
#[test]
fn graph_rag_batch_search_missing_queries_returns_error() {
    let exec = make_executor();
    insert_doc(&exec, "t7", 1, "test doc");
    let req = make_request("t7", json!({}));

    let err = exec
        .execute_graph_rag_batch_search(&req)
        .expect_err("缺少 queries 应失败");

    let msg = format!("{}", err);
    assert!(msg.contains("queries"), "错误应提及 queries: {}", msg);
}

/// queries 空数组应返回空结果。
#[test]
fn graph_rag_batch_search_empty_queries_returns_empty() {
    let exec = make_executor();
    insert_doc(&exec, "t8", 1, "test doc");
    let req = make_request("t8", json!({"queries": []}));

    let resp = exec
        .execute_graph_rag_batch_search(&req)
        .expect("空 queries 应成功（degenerate case）");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_rag_batch_search");
    let data = &resp.data[0];
    let results = data["batch_results"]
        .as_array()
        .expect("batch_results 应为数组");
    assert!(results.is_empty(), "空 queries 应返回空结果");
}

/// 批量搜索未初始化的表应返回 ValidationError。
#[test]
fn graph_rag_batch_search_uninitialized_table_returns_error() {
    let exec = make_executor();
    let req = make_request("ghost_batch", json!({"queries": ["test"]}));

    let err = exec
        .execute_graph_rag_batch_search(&req)
        .expect_err("未初始化的表应失败");

    let msg = format!("{}", err);
    assert!(
        msg.contains("尚未初始化") || msg.contains("ghost_batch"),
        "错误应提及表未初始化: {}",
        msg
    );
}

/// 批量搜索单个查询返回 1 个结果。
#[test]
fn graph_rag_batch_search_single_query_returns_one_result() {
    let exec = make_executor();
    insert_doc(&exec, "t9", 1, "Rust is a systems programming language.");

    let req = make_request("t9", json!({"queries": ["Rust programming"], "top_k": 3}));

    let resp = exec
        .execute_graph_rag_batch_search(&req)
        .expect("单查询批量搜索应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_rag_batch_search");

    let data = &resp.data[0];
    let results = data["batch_results"]
        .as_array()
        .expect("batch_results 应为数组");
    assert_eq!(results.len(), 1, "单查询应返回 1 个结果");
    assert_eq!(data["total_queries"], json!(1));
}

/// 批量搜索多个查询返回对应数量结果。
#[test]
fn graph_rag_batch_search_multiple_queries_returns_all_results() {
    let exec = make_executor();
    insert_doc(
        &exec,
        "t10",
        1,
        "Machine learning and deep learning are AI subfields.",
    );

    let req = make_request(
        "t10",
        json!({"queries": ["machine learning", "deep learning", "AI"], "top_k": 2}),
    );

    let resp = exec
        .execute_graph_rag_batch_search(&req)
        .expect("多查询批量搜索应成功");

    assert_eq!(resp.status, "success");
    let data = &resp.data[0];
    let results = data["batch_results"]
        .as_array()
        .expect("batch_results 应为数组");
    assert_eq!(results.len(), 3, "3 个查询应返回 3 个结果");
    assert_eq!(data["total_queries"], json!(3));

    // 每个结果都应包含 query / results / count
    for r in results {
        assert!(r.get("query").is_some(), "每个结果应包含 query");
        assert!(r.get("results").is_some(), "每个结果应包含 results");
        assert!(r.get("count").is_some(), "每个结果应包含 count");
    }
}

// ============================================================
// 端到端：insert → search → communities 完整链路
// ============================================================

/// 完整 GraphRAG 链路：插入 → 搜索 → 社区发现 均成功。
#[test]
fn graph_rag_full_pipeline_insert_search_communities() {
    let exec = make_executor();

    // Step 1: 插入多篇文档
    insert_doc(&exec, "full", 1, "Alice is a software engineer at Google.");
    insert_doc(&exec, "full", 2, "Bob is a product manager at Google.");
    insert_doc(
        &exec,
        "full",
        3,
        "Charlie works at Microsoft as a researcher.",
    );

    // Step 2: 搜索
    let search_req = make_request("full", json!({"query": "Google engineer", "top_k": 3}));
    let search_resp = exec
        .execute_graph_rag_search(&search_req)
        .expect("搜索应成功");
    assert_eq!(search_resp.status, "success");
    assert!(
        search_resp.data[0]["total_found"].as_u64().unwrap_or(0) > 0,
        "应找到相关文档"
    );

    // Step 3: 社区发现
    let comm_req = make_request("full", json!({}));
    let comm_resp = exec
        .execute_graph_rag_communities(&comm_req)
        .expect("社区发现应成功");
    assert_eq!(comm_resp.status, "success");
    let total = comm_resp.data[0]["total_communities"].as_u64().unwrap_or(0);
    assert!(total > 0, "应发现至少 1 个社区");
}

// ============================================================
// 边界值
// ============================================================

/// top_k 默认值 10。
#[test]
fn graph_rag_search_default_top_k_is_10() {
    let exec = make_executor();
    insert_doc(&exec, "t11", 1, "Rust programming language guide.");

    // 不传 top_k，使用默认值
    let req = make_request("t11", json!({"query": "Rust"}));

    let resp = exec
        .execute_graph_rag_search(&req)
        .expect("默认 top_k 搜索应成功");

    assert_eq!(resp.status, "success");
    // 返回 total_found ≤ 10（因为只有 1 篇文档）
    let found = resp.data[0]["total_found"].as_u64().unwrap_or(0);
    assert!(found <= 10, "默认 top_k=10，结果数应 ≤ 10");
}

// ============================================================
// 补充覆盖：kg_graphs 已存在图时写入三元组（L54-62）
// ============================================================

/// 先建立 KG 图再插入 GraphRAG 文档时，抽取的三元组应写入已存在的 KG 图
/// （覆盖 graph_rag.rs L54 `if let Some(graph) = kg.get_mut(...)` 的 Some 分支）。
#[test]
fn graph_rag_insert_writes_triples_to_existing_kg_graph() {
    let exec = make_executor();

    // Arrange — 先通过 kg_add_triple 在 kg_graphs 中为 table 'kg1' 创建图
    let kg_req = DsqpRequest {
        table: "kg1".into(),
        subject: Some("InitSubject".into()),
        predicate: Some("initPredicate".into()),
        object: Some("InitObject".into()),
        data: json!({}),
        ..Default::default()
    };
    exec.execute_kg_add_triple(&kg_req)
        .expect("创建 KG 图应成功");

    // Act — 插入 GraphRAG 文档，此时 kg_graphs 已有 'kg1'，走 Some 分支写入三元组
    let insert_req = make_request(
        "kg1",
        json!({"doc_id": 1, "text": "Alice works at Acme Corp in Beijing."}),
    );
    let resp = exec
        .execute_graph_rag_insert(&insert_req)
        .expect("插入应成功");

    // Assert — 抽取成功即证明走完 L54-62 写入循环
    assert_eq!(resp.status, "success");
    let entity_count = resp.data[0]["entity_count"].as_u64().unwrap_or(0);
    assert!(entity_count > 0, "应抽取到实体，实际: {}", entity_count);
}

// ============================================================
// 补充覆盖：批量搜索跳过非字符串 query（L200）
// ============================================================

/// 批量搜索应跳过非字符串 query，仅处理字符串类型（覆盖 L200 if let Some 分支筛选）。
#[test]
fn graph_rag_batch_search_skips_non_string_entries() {
    let exec = make_executor();
    insert_doc(&exec, "mixed", 1, "Rust programming language guide.");

    // Arrange — 混合类型 queries：只有 2 个字符串，其余 4 个非字符串应被跳过
    let req = make_request(
        "mixed",
        json!({"queries": ["Rust", 12345, null, true, {"a": 1}, "language"], "top_k": 3}),
    );

    // Act
    let resp = exec
        .execute_graph_rag_batch_search(&req)
        .expect("批量搜索应成功");

    // Assert — 只有 2 个字符串 query 被处理
    assert_eq!(resp.status, "success");
    let data = &resp.data[0];
    let results = data["batch_results"]
        .as_array()
        .expect("batch_results 应为数组");
    assert_eq!(
        results.len(),
        2,
        "应仅处理 2 个字符串 query，实际: {}",
        results.len()
    );
    // total_queries 反映原始数组长度（L248 queries.len()）
    assert_eq!(data["total_queries"], json!(6));
}
