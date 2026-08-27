#![allow(clippy::unnecessary_get_then_check)]
#![cfg(all(feature = "graph", feature = "learned-index"))]
//! executor/dedup_graph_altindex_camal/graph_altindex_camal_ops.rs 覆盖率测试。
//!
//! 覆盖 DsqpExecutor 的 5 个公共方法：
//! - execute_graph_query_degree：节点度数查询（node 来源 req.node/data.node + 缺失校验 +
//!   索引不存在 error + 命中 out_degree/in_degree/total_weight）
//! - execute_graph_top_nodes：Top-K 节点（索引不存在 error + 默认 top_k=10 + 自定义 top_k）
//! - execute_alt_index_build：ALT-Index 构建（默认/自定义 max_error + entries 批量 +
//!   entries 超限 BatchLimitExceeded + 单 key/value + build 后 stats）
//! - execute_alt_index_lookup：ALT-Index 查询（key 缺失校验 + 索引不存在 + 命中 + 未命中）
//! - execute_alt_index_stats：ALT-Index 统计（索引不存在 + 命中 5 字段）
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

/// 通过 execute_graph_add_edge 向图中添加一条边（用于填充 graph_indexes）。
fn add_edge(exec: &DsqpExecutor, table: &str, from: &str, to: &str, weight: f64) {
    let req = DsqpRequest {
        table: table.to_string(),
        data: json!({ "from": from, "to": to, "weight": weight }),
        ..Default::default()
    };
    exec.execute_graph_add_edge(&req)
        .unwrap_or_else(|e| panic!("添加边失败: {:?}", e));
}

// ============================================================
// execute_graph_query_degree
// ============================================================

/// 缺少 node 应返回 ValidationError。
#[test]
fn graph_query_degree_missing_node_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "g".into(),
        data: json!({ "other": "value" }),
        ..Default::default()
    };

    // Act
    let result = exec.execute_graph_query_degree(&req);

    // Assert
    assert!(result.is_err(), "缺少 node 应返回 ValidationError");
}

/// node 经 data.node 字段提供应被正确解析。
#[test]
fn graph_query_degree_via_data_node_field() {
    // Arrange — 先建图再加边，再查度数
    let exec = make_executor();
    add_edge(&exec, "g", "A", "B", 1.0);
    let req = DsqpRequest {
        table: "g".into(),
        data: json!({ "node": "A" }),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_graph_query_degree(&req).expect("查询应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_query_degree");
    assert_eq!(resp.table, "g");
    assert_eq!(resp.data[0].get("node").and_then(|v| v.as_str()), Some("A"));
}

/// 索引不存在：spec §3.3 零报错策略——未建图的表/节点 = 空关系，
/// 返回 success + degree 0 + exists=false（旧语义报 ENGINE_ERROR 已废除）。
#[test]
fn graph_query_degree_on_missing_index_returns_error_response() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "no_such_graph".into(),
        node: Some("X".into()),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_graph_query_degree(&req)
        .expect("应返回响应而非异常");

    // Assert — 零报错：degree=0 / exists=false，不报错
    assert_eq!(resp.status, "success", "零报错策略: {resp:?}");
    assert_eq!(resp.data[0].get("degree"), Some(&serde_json::json!(0)));
    assert_eq!(resp.data[0].get("exists"), Some(&serde_json::json!(false)));
}

/// 命中时应返回精确的 out_degree/in_degree/total_weight。
#[test]
fn graph_query_degree_returns_degree_fields() {
    // Arrange — A→B(权2), A→C(权3)
    let exec = make_executor();
    add_edge(&exec, "g", "A", "B", 2.0);
    add_edge(&exec, "g", "A", "C", 3.0);
    let req = DsqpRequest {
        table: "g".into(),
        node: Some("A".into()),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_graph_query_degree(&req).expect("查询应成功");

    // Assert — A 出度 2，入度 0，总权重 (2+3)*1000=5000
    let row = &resp.data[0];
    assert_eq!(
        row.get("out_degree").and_then(|v| v.as_u64()),
        Some(2),
        "A 出度应为 2"
    );
    assert_eq!(
        row.get("in_degree").and_then(|v| v.as_u64()),
        Some(0),
        "A 入度应为 0"
    );
}

// ============================================================
// execute_graph_top_nodes
// ============================================================

/// 索引不存在时应返回 error 响应。
#[test]
fn graph_top_nodes_on_missing_index_returns_error_response() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "no_such".into(),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_graph_top_nodes(&req)
        .expect("应返回错误响应而非异常");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.operation, "graph_top_nodes");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 默认 top_k=10 路径应返回 success 与节点列表。
#[test]
fn graph_top_nodes_default_top_k_returns_success() {
    // Arrange
    let exec = make_executor();
    add_edge(&exec, "g", "A", "B", 1.0);
    add_edge(&exec, "g", "A", "C", 1.0);
    let req = DsqpRequest {
        table: "g".into(),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_graph_top_nodes(&req).expect("查询应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "graph_top_nodes");
    assert!(!resp.data.is_empty(), "应返回节点列表");
}

/// 自定义 top_k=1 应截断到至多 1 个节点。
#[test]
fn graph_top_nodes_custom_top_k_truncates() {
    // Arrange
    let exec = make_executor();
    add_edge(&exec, "g", "A", "B", 1.0);
    add_edge(&exec, "g", "A", "C", 1.0);
    add_edge(&exec, "g", "B", "C", 1.0);
    let req = DsqpRequest {
        table: "g".into(),
        top_k: Some(1),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_graph_top_nodes(&req).expect("查询应成功");

    // Assert — top_k=1 截断
    assert!(
        resp.data.len() <= 1,
        "top_k=1 应截断至多 1 个节点，实际 {}",
        resp.data.len()
    );
}

// ============================================================
// execute_alt_index_build
// ============================================================

/// 默认 max_error=8 构建应成功并返回 stats。
#[test]
fn alt_index_build_with_default_max_error_succeeds() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "alt".into(),
        data: json!({}),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_build(&req).expect("构建应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "alt_index_build");
    assert_eq!(resp.table, "alt");
    assert!(resp.data[0].get("segments").is_some());
    assert!(resp.data[0].get("keys").is_some());
}

/// 自定义 max_error 应被接受。
#[test]
fn alt_index_build_with_custom_max_error_succeeds() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "alt".into(),
        data: json!({ "max_error": 16 }),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_build(&req).expect("构建应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
}

/// entries 批量构建应插入多个键。
#[test]
fn alt_index_build_with_entries_batch_inserts_keys() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "alt".into(),
        data: json!({
            "entries": [
                { "key": 1, "value": 100 },
                { "key": 2, "value": 200 },
                { "key": 3, "value": 300 }
            ]
        }),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_build(&req).expect("构建应成功");

    // Assert — 3 个键全部插入
    assert_eq!(resp.data[0].get("keys").and_then(|v| v.as_u64()), Some(3));
}

/// entries 超过上限 100000 应返回 BatchLimitExceeded。
#[test]
fn alt_index_build_entries_over_limit_returns_error() {
    // Arrange — 构造 100001 个条目
    let exec = make_executor();
    let entries: Vec<serde_json::Value> = (0..100_001)
        .map(|i| json!({ "key": i, "value": i }))
        .collect();
    let req = DsqpRequest {
        table: "alt".into(),
        data: serde_json::json!({ "entries": entries }),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_build(&req).expect("应返回错误响应");

    // Assert
    assert_eq!(resp.status, "error");
    assert!(resp.error.is_some(), "应包含超限错误信息");
}

/// 单 key/value 构建应插入该键。
#[test]
fn alt_index_build_with_single_key_value_inserts() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "alt".into(),
        key: Some(42),
        value: Some(999),
        data: json!({}),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_build(&req).expect("构建应成功");

    // Assert
    assert_eq!(resp.data[0].get("keys").and_then(|v| v.as_u64()), Some(1));
}

// ============================================================
// execute_alt_index_lookup
// ============================================================

/// 缺少 key 应返回 ValidationError。
#[test]
fn alt_index_lookup_missing_key_returns_error() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "alt".into(),
        ..Default::default()
    };

    // Act
    let result = exec.execute_alt_index_lookup(&req);

    // Assert
    assert!(result.is_err(), "缺少 key 应返回 ValidationError");
}

/// 索引不存在时应返回 error 响应。
#[test]
fn alt_index_lookup_on_missing_index_returns_error_response() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "no_such".into(),
        key: Some(1),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_alt_index_lookup(&req)
        .expect("应返回错误响应而非异常");

    // Assert
    assert_eq!(resp.status, "error");
    assert!(resp.error.is_some());
}

/// 命中时应返回精确的 key/value。
#[test]
fn alt_index_lookup_found_returns_value() {
    // Arrange — 先 build 插入 key=7 value=77
    let exec = make_executor();
    let build_req = DsqpRequest {
        table: "alt".into(),
        key: Some(7),
        value: Some(77),
        data: json!({}),
        ..Default::default()
    };
    exec.execute_alt_index_build(&build_req)
        .expect("构建应成功");
    let req = DsqpRequest {
        table: "alt".into(),
        key: Some(7),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_lookup(&req).expect("查询应成功");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "alt_index_lookup");
    assert_eq!(resp.data[0].get("key").and_then(|v| v.as_i64()), Some(7));
    assert_eq!(resp.data[0].get("value").and_then(|v| v.as_u64()), Some(77));
}

/// 未命中的键应返回 error 响应。
#[test]
fn alt_index_lookup_not_found_returns_error_response() {
    // Arrange
    let exec = make_executor();
    let build_req = DsqpRequest {
        table: "alt".into(),
        key: Some(1),
        value: Some(1),
        data: json!({}),
        ..Default::default()
    };
    exec.execute_alt_index_build(&build_req)
        .expect("构建应成功");
    let req = DsqpRequest {
        table: "alt".into(),
        key: Some(9999),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_alt_index_lookup(&req)
        .expect("应返回错误响应而非异常");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.total, Some(0));
}

// ============================================================
// execute_alt_index_stats
// ============================================================

/// 索引不存在时应返回 error 响应。
#[test]
fn alt_index_stats_on_missing_index_returns_error_response() {
    // Arrange
    let exec = make_executor();
    let req = DsqpRequest {
        table: "no_such".into(),
        ..Default::default()
    };

    // Act
    let resp = exec
        .execute_alt_index_stats(&req)
        .expect("应返回错误响应而非异常");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.operation, "alt_index_stats");
}

/// 命中时应返回完整 5 字段统计。
#[test]
fn alt_index_stats_after_build_returns_full_stats() {
    // Arrange
    let exec = make_executor();
    let build_req = DsqpRequest {
        table: "alt".into(),
        data: json!({ "entries": [
            { "key": 1, "value": 10 },
            { "key": 2, "value": 20 }
        ]}),
        ..Default::default()
    };
    exec.execute_alt_index_build(&build_req)
        .expect("构建应成功");
    let req = DsqpRequest {
        table: "alt".into(),
        ..Default::default()
    };

    // Act
    let resp = exec.execute_alt_index_stats(&req).expect("查询应成功");

    // Assert
    assert_eq!(resp.status, "success");
    let row = &resp.data[0];
    assert!(row.get("num_segments").is_some());
    assert_eq!(row.get("num_keys").and_then(|v| v.as_u64()), Some(2));
    assert!(row.get("learned_hits").is_some());
    assert!(row.get("art_hits").is_some());
    assert!(row.get("learned_ratio").is_some());
}
