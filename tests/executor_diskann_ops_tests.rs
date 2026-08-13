#![allow(clippy::unnecessary_get_then_check)]
//! executor/diskann_ops.rs coverage tests
//!
//! Targets: DsqpExecutor::execute_diskann_search - 100% reachable lines
//! - empty vector -> ValidationError (L28-32)
//! - valid vector -> success path (L34-78): write lock, index auto-create,
//!   build_from_vector_store (private, indirectly), read lock, search, response
//! - default fallbacks: top_k=10, dim=128 (L24-26)
//! - response structure: results / total_found / operation / table
//! - data rebuild path: $vector 主字段 + $vector_xxx 多字段前缀查找

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// Build an in-memory executor.
fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("failed to create in-memory backend"));
    DsqpExecutor::new(storage)
}

/// Build a DsqpRequest with the given table, optional vector, top_k, and dim.
fn search_req(
    table: &str,
    vector: Option<Vec<f32>>,
    top_k: Option<usize>,
    dim: Option<u64>,
) -> DsqpRequest {
    let mut data = serde_json::Map::new();
    if let Some(d) = dim {
        data.insert("dim".into(), json!(d));
    }
    DsqpRequest {
        table: table.to_string(),
        vector,
        top_k,
        data: Value::Object(data),
        ..Default::default()
    }
}

// ============================================================
// execute_diskann_search - error paths
// ============================================================

/// Missing vector field -> query is empty -> ValidationError.
#[test]
fn search_without_vector_returns_validation_error() {
    let executor = make_executor();
    let req = search_req("t1", None, None, None);

    let err = executor
        .execute_diskann_search(&req)
        .expect_err("missing vector must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("vector") || msg.contains("DiskAnnSearch") || msg.contains("field"),
        "error should mention vector requirement, got: {}",
        msg
    );
}

/// Explicitly empty vector slice -> same ValidationError.
#[test]
fn search_with_empty_vector_returns_validation_error() {
    let executor = make_executor();
    let req = search_req("t1", Some(vec![]), None, None);

    let err = executor
        .execute_diskann_search(&req)
        .expect_err("empty vector must error");

    let msg = format!("{}", err);
    assert!(
        msg.contains("vector"),
        "error should mention vector, got: {}",
        msg
    );
}

// ============================================================
// execute_diskann_search - happy paths
// ============================================================

/// Valid vector on a fresh table -> success, no results (empty VectorStore).
#[test]
fn search_valid_vector_on_empty_table_returns_zero_results() {
    let executor = make_executor();
    let vec = vec![0.1_f32; 128];
    let req = search_req("fresh_table", Some(vec), None, None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search should succeed on empty table");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "diskann_search");
    assert_eq!(resp.table, "fresh_table");
    assert_eq!(resp.total, Some(0));

    let row = &resp.data[0];
    assert_eq!(row["total_found"], Value::from(0u64));
    let results = row["results"].as_array().expect("results should be array");
    assert!(results.is_empty(), "results array should be empty");
}

/// Defaults: missing top_k -> 10, missing dim -> 128 (covered by behaviour).
#[test]
fn search_uses_defaults_when_top_k_and_dim_missing() {
    let executor = make_executor();
    let vec = vec![0.5_f32; 128];
    let req = search_req("default_table", Some(vec), None, None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search with defaults should succeed");

    assert_eq!(resp.status, "success");
    // No panic means defaults resolved cleanly (top_k=10, dim=128).
}

/// Custom dim value is honoured (index created with that dim).
#[test]
fn search_with_custom_dim_succeeds() {
    let executor = make_executor();
    let vec = vec![0.2_f32; 64];
    let req = search_req("dim64_table", Some(vec), Some(5), Some(64));

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search with dim=64 should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
}

/// top_k is respected when set (does not affect empty-result case but
/// exercises the unwrap_or branch).
#[test]
fn search_with_custom_top_k_succeeds() {
    let executor = make_executor();
    let vec = vec![0.3_f32; 128];
    let req = search_req("topk_table", Some(vec), Some(3), None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search with top_k=3 should succeed");

    assert_eq!(resp.status, "success");
}

/// error / error_code are None on success.
#[test]
fn search_success_has_no_error_fields() {
    let executor = make_executor();
    let vec = vec![0.4_f32; 128];
    let req = search_req("t", Some(vec), None, None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search should succeed");

    assert!(resp.error.is_none(), "error must be None");
    assert!(resp.error_code.is_none(), "error_code must be None");
}

/// Calling search twice on the same table uses the cached index entry
/// (indices HashMap entry already exists).
#[test]
fn search_twice_on_same_table_uses_cached_index() {
    let executor = make_executor();
    let vec = vec![0.6_f32; 128];

    let req1 = search_req("cached_table", Some(vec.clone()), None, None);
    let resp1 = executor
        .execute_diskann_search(&req1)
        .expect("first search should succeed");
    assert_eq!(resp1.status, "success");

    // Second call hits the cached entry (or_insert_with not invoked).
    let req2 = search_req("cached_table", Some(vec), None, None);
    let resp2 = executor
        .execute_diskann_search(&req2)
        .expect("second search should succeed");
    assert_eq!(resp2.status, "success");
    assert_eq!(resp2.total, Some(0));
}

/// Different tables get separate index entries.
#[test]
fn search_different_tables_use_separate_indices() {
    let executor = make_executor();
    let vec = vec![0.7_f32; 128];

    let r1 = executor
        .execute_diskann_search(&search_req("table_a", Some(vec.clone()), None, None))
        .expect("table_a search");
    let r2 = executor
        .execute_diskann_search(&search_req("table_b", Some(vec), None, None))
        .expect("table_b search");

    assert_eq!(r1.table, "table_a");
    assert_eq!(r2.table, "table_b");
    assert_eq!(r1.total, Some(0));
    assert_eq!(r2.total, Some(0));
}

/// Verify the response shape: data has exactly one row with results + total_found keys.
#[test]
fn search_response_has_expected_shape() {
    let executor = make_executor();
    let vec = vec![0.8_f32; 128];
    let req = search_req("shape_table", Some(vec), None, None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search should succeed");

    assert_eq!(
        resp.data.len(),
        1,
        "data should have exactly one summary row"
    );
    let row = &resp.data[0];
    assert!(row.get("results").is_some(), "must contain results key");
    assert!(
        row.get("total_found").is_some(),
        "must contain total_found key"
    );
    assert_eq!(row["total_found"], Value::from(0u64));
}

/// total_found should equal resp.total (consistency check).
#[test]
fn search_total_found_matches_resp_total() {
    let executor = make_executor();
    let vec = vec![0.9_f32; 128];
    let req = search_req("consistency", Some(vec), None, None);

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search should succeed");

    let total_found = resp.data[0]["total_found"]
        .as_u64()
        .expect("total_found u64");
    assert_eq!(total_found, resp.total.expect("resp.total should be Some"));
}

/// Non-u64 dim value (e.g. string) falls back to default 128.
#[test]
fn search_non_numeric_dim_falls_back_to_default() {
    let executor = make_executor();
    let vec = vec![1.0_f32; 128];
    let mut data = serde_json::Map::new();
    data.insert("dim".into(), json!("not-a-number"));
    let req = DsqpRequest {
        table: "fallback".into(),
        vector: Some(vec),
        top_k: None,
        data: Value::Object(data),
        ..Default::default()
    };

    let resp = executor
        .execute_diskann_search(&req)
        .expect("non-numeric dim should fall back, not error");

    assert_eq!(resp.status, "success");
}

/// Empty filters HashMap is irrelevant for diskann_search; verify request
/// with extra unrelated fields still works.
#[test]
fn search_ignores_unrelated_request_fields() {
    let executor = make_executor();
    let vec = vec![0.05_f32; 128];
    let req = DsqpRequest {
        table: "unrelated".into(),
        vector: Some(vec),
        top_k: Some(7),
        data: json!({"dim": 128, "unrelated_field": "ignored"}),
        filters: HashMap::from([("status".into(), json!("active"))]),
        ..Default::default()
    };

    let resp = executor
        .execute_diskann_search(&req)
        .expect("search should succeed despite extra fields");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.table, "unrelated");
}

// ============================================================
// build_diskann_from_vector_store - 数据重建路径（私有 helper 间接覆盖）
// ============================================================

/// 插入若干带 $vector 字段的行，触发 index_vector_if_present 写入 VectorStore。
/// 覆盖 build_diskann_from_vector_store 的 stores.get(table)=Some 分支
/// （纯表名 store，对应 $vector 主字段）以及 index.build 调用。
fn insert_vector_rows(executor: &DsqpExecutor, table: &str, vectors: &[Vec<f32>]) {
    let rows: Vec<Value> = vectors
        .iter()
        .enumerate()
        .map(|(i, v)| {
            json!({
                "name": format!("item_{}", i),
                "$vector": v.iter().map(|f| json!(f)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: Value::Array(rows),
        ..Default::default()
    };
    executor
        .execute_insert(&req)
        .expect("insert with $vector must succeed");
}

/// 插入带自定义多向量字段（$vector_emb）的行。
/// store key 为 "table::$vector_emb"，覆盖 build_diskann_from_vector_store
/// 的 stores.get(table)=None 后退到前缀查找的分支。
fn insert_multivector_rows(executor: &DsqpExecutor, table: &str, vectors: &[Vec<f32>]) {
    let rows: Vec<Value> = vectors
        .iter()
        .enumerate()
        .map(|(i, v)| {
            json!({
                "name": format!("mv_{}", i),
                "$vector_emb": v.iter().map(|f| json!(f)).collect::<Vec<_>>(),
            })
        })
        .collect();
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.to_string(),
        data: Value::Array(rows),
        ..Default::default()
    };
    executor
        .execute_insert(&req)
        .expect("insert with $vector_emb must succeed");
}

/// 插入 $vector 数据后搜索应返回命中结果（store 非空，触发 index.build）。
#[test]
fn search_after_insert_returns_matching_results() {
    let executor = make_executor();
    // 3 条 128 维向量，彼此差异明显
    let mut v1 = vec![0.0_f32; 128];
    v1[0] = 1.0;
    let mut v2 = vec![0.0_f32; 128];
    v2[1] = 1.0;
    let mut v3 = vec![0.0_f32; 128];
    v3[2] = 1.0;
    insert_vector_rows(&executor, "vec_tbl", &[v1.clone(), v2, v3]);

    // 查询向量接近 v1，应能在重建后的 DiskANN 索引中找到邻居
    let req = search_req("vec_tbl", Some(v1), Some(3), None);
    let resp = executor
        .execute_diskann_search(&req)
        .expect("search after insert should succeed");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "diskann_search");
    assert_eq!(resp.table, "vec_tbl");
    let total_found = resp.data[0]["total_found"]
        .as_u64()
        .expect("total_found must be u64");
    assert!(
        total_found > 0,
        "重建后应返回非空结果，实际 total_found = {}",
        total_found
    );
    let results = resp.data[0]["results"]
        .as_array()
        .expect("results must be array");
    assert!(!results.is_empty(), "results 数组不应为空（store 有数据）");
    // 每条结果应含 id 与 distance 字段
    for r in results {
        assert!(r.get("id").is_some(), "result 缺少 id 字段");
        assert!(r.get("distance").is_some(), "result 缺少 distance 字段");
    }
}

/// 插入 $vector_emb 多字段数据后，前缀查找路径应命中并重建索引。
#[test]
fn search_after_multivector_insert_uses_prefix_lookup() {
    let executor = make_executor();
    let mut a = vec![0.0_f32; 64];
    a[0] = 2.0;
    let mut b = vec![0.0_f32; 64];
    b[1] = 2.0;
    insert_multivector_rows(&executor, "mv_tbl", &[a.clone(), b]);

    // store key 为 "mv_tbl::$vector_emb"，纯表名查找失败后退到前缀查找
    let req = search_req("mv_tbl", Some(a), Some(2), Some(64));
    let resp = executor
        .execute_diskann_search(&req)
        .expect("search after multivector insert should succeed");

    assert_eq!(resp.status, "success");
    let total_found = resp.data[0]["total_found"]
        .as_u64()
        .expect("total_found must be u64");
    assert!(
        total_found > 0,
        "前缀查找重建后应返回非空结果，实际 total_found = {}",
        total_found
    );
}

/// 先插入数据搜索一次（重建索引），再次搜索命中已缓存的索引条目。
#[test]
fn search_twice_after_insert_still_consistent() {
    let executor = make_executor();
    let mut v = vec![0.0_f32; 128];
    v[5] = 3.0;
    insert_vector_rows(&executor, "twice_tbl", &[v.clone()]);

    let req1 = search_req("twice_tbl", Some(v.clone()), Some(1), None);
    let resp1 = executor
        .execute_diskann_search(&req1)
        .expect("first search should succeed");
    let tf1 = resp1.data[0]["total_found"].as_u64().expect("total_found1");

    let req2 = search_req("twice_tbl", Some(v), Some(1), None);
    let resp2 = executor
        .execute_diskann_search(&req2)
        .expect("second search should succeed");
    let tf2 = resp2.data[0]["total_found"].as_u64().expect("total_found2");

    assert_eq!(tf1, tf2, "两次搜索的 total_found 应一致");
    assert!(tf1 > 0, "应有命中结果");
}
