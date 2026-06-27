//! executor/vector_search.rs coverage tests
//!
//! 覆盖 execute_vector_range_search 和 execute_vector_dedup 的所有分支：
//! - range_search：缺 vector/score_threshold 校验 + 表无索引空结果 + 有结果路径
//! - dedup：缺 vector 校验 + 表无索引返回 is_duplicate=false +
//!   默认阈值 0.01 + 自定义阈值 + 找到近重复 + 未找到近重复

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage)
}

fn insert_vector(executor: &DsqpExecutor, table: &str, name: &str, vector: Vec<f32>) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: json!([{"name": name, "$vector": vector.iter().map(|f| json!(f)).collect::<Vec<_>>()}]),
        ..Default::default()
    };
    executor.execute_insert(&req).expect("插入含 $vector 应成功");
}

// ============================================================
// execute_vector_range_search - 参数校验
// ============================================================

/// 缺 vector 应返回 ValidationError。
#[test]
fn range_search_missing_vector_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "v1".into(),
        score_threshold: Some(1.0),
        ..Default::default()
    };

    let err = executor
        .execute_vector_range_search(&req)
        .expect_err("缺 vector 必须报错");

    let msg = format!("{}", err);
    assert!(
        msg.contains("vector"),
        "错误应提及 vector，实际：{}",
        msg
    );
}

/// 缺 score_threshold 应返回 ValidationError。
#[test]
fn range_search_missing_threshold_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "v2".into(),
        vector: Some(vec![1.0, 0.0, 0.0]),
        ..Default::default()
    };

    let err = executor
        .execute_vector_range_search(&req)
        .expect_err("缺 score_threshold 必须报错");

    let msg = format!("{}", err);
    assert!(
        msg.contains("score_threshold") || msg.contains("半径"),
        "错误应提及 score_threshold，实际：{}",
        msg
    );
}

// ============================================================
// execute_vector_range_search - 无索引空结果
// ============================================================

/// 表无向量索引时返回空成功。
#[test]
fn range_search_no_index_returns_empty() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "ghost".into(),
        vector: Some(vec![1.0, 0.0]),
        score_threshold: Some(1.0),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_range_search(&req)
        .expect("无索引应返回空成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "VectorRangeSearch");
    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

// ============================================================
// execute_vector_range_search - 有结果
// ============================================================

/// 有向量索引 + 大半径应返回匹配结果。
#[test]
fn range_search_with_index_returns_results() {
    let executor = make_executor();
    insert_vector(&executor, "v3", "a", vec![1.0, 0.0, 0.0]);
    insert_vector(&executor, "v3", "b", vec![0.9, 0.1, 0.0]);
    insert_vector(&executor, "v3", "c", vec![0.0, 1.0, 0.0]);

    let req = DsqpRequest {
        table: "v3".into(),
        vector: Some(vec![1.0, 0.0, 0.0]),
        score_threshold: Some(0.5),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_range_search(&req)
        .expect("范围搜索应成功");

    assert_eq!(resp.status, "success");
    assert!(resp.total.unwrap_or(0) > 0, "应至少找到 1 个结果");
}

// ============================================================
// execute_vector_dedup - 参数校验
// ============================================================

/// dedup 缺 vector 应返回 ValidationError。
#[test]
fn dedup_missing_vector_returns_validation_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "v4".into(),
        ..Default::default()
    };

    let err = executor
        .execute_vector_dedup(&req)
        .expect_err("缺 vector 必须报错");

    let msg = format!("{}", err);
    assert!(
        msg.contains("vector"),
        "错误应提及 vector，实际：{}",
        msg
    );
}

// ============================================================
// execute_vector_dedup - 无索引返回 is_duplicate=false
// ============================================================

/// 表无向量索引时 dedup 返回 is_duplicate=false。
#[test]
fn dedup_no_index_returns_not_duplicate() {
    let executor = make_executor();
    let req = DsqpRequest {
        table: "ghost".into(),
        vector: Some(vec![1.0, 0.0]),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_dedup(&req)
        .expect("无索引应返回 not_duplicate");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.data[0]["is_duplicate"], json!(false));
}

// ============================================================
// execute_vector_dedup - 默认阈值 + 找到近重复
// ============================================================

/// 相同向量 dedup 应找到近重复（默认阈值 0.01）。
#[test]
fn dedup_identical_vector_finds_duplicate_with_default_threshold() {
    let executor = make_executor();
    let v = vec![1.0, 0.0, 0.0];
    insert_vector(&executor, "v5", "original", v.clone());

    let req = DsqpRequest {
        table: "v5".into(),
        vector: Some(v),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_dedup(&req)
        .expect("dedup 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(
        resp.data[0]["is_duplicate"], json!(true),
        "完全相同向量应被检测为重复"
    );
    assert!(
        resp.data[0].get("duplicate_id").is_some(),
        "应返回 duplicate_id"
    );
    assert!(
        resp.data[0].get("distance").is_some(),
        "应返回 distance"
    );
}

// ============================================================
// execute_vector_dedup - 自定义阈值 + 未找到
// ============================================================

/// 不同向量 + 极小阈值应返回 is_duplicate=false。
#[test]
fn dedup_different_vector_with_small_threshold_returns_not_duplicate() {
    let executor = make_executor();
    insert_vector(&executor, "v6", "a", vec![1.0, 0.0, 0.0]);

    let req = DsqpRequest {
        table: "v6".into(),
        vector: Some(vec![0.0, 1.0, 0.0]),
        score_threshold: Some(0.001),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_dedup(&req)
        .expect("dedup 应成功");

    assert_eq!(
        resp.data[0]["is_duplicate"], json!(false),
        "正交向量 + 小阈值不应重复"
    );
    assert_eq!(resp.total, Some(0));
}

// ============================================================
// execute_vector_dedup - 自定义阈值 + 找到近重复
// ============================================================

/// 近似向量 + 大阈值应找到近重复。
#[test]
fn dedup_near_vector_with_large_threshold_finds_duplicate() {
    let executor = make_executor();
    insert_vector(&executor, "v7", "ref", vec![1.0, 0.0, 0.0]);

    let req = DsqpRequest {
        table: "v7".into(),
        vector: Some(vec![0.99, 0.01, 0.0]),
        score_threshold: Some(1.0),
        ..Default::default()
    };

    let resp = executor
        .execute_vector_dedup(&req)
        .expect("dedup 应成功");

    assert_eq!(
        resp.data[0]["is_duplicate"], json!(true),
        "近似向量 + 大阈值应检测为重复"
    );
}
