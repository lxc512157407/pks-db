#![allow(clippy::unnecessary_get_then_check)]
//! executor/admin.rs 覆盖率补充测试
//!
//! 覆盖目标：DsqpExecutor::execute_metrics — 100% 可达行
//! admin.rs 仅 1 个 pub fn，通过 DsqpExecutor public API 间接测试。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::Value;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

/// 验证 execute_metrics 返回 status="ok"
#[test]
fn metrics_returns_ok_status() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    assert_eq!(resp.status, "ok");
}

/// 验证 execute_metrics 返回正确的 operation 字段
#[test]
fn metrics_has_correct_operation_field() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    assert_eq!(resp.operation, "metrics");
}

/// 验证 execute_metrics 返回单个数据行
#[test]
fn metrics_has_single_data_row() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    assert_eq!(resp.data.len(), 1, "应返回恰好 1 行数据");
    assert_eq!(resp.total, Some(1), "total 应为 Some(1)");
}

/// 验证 execute_metrics 返回所有必需的指标字段
#[test]
fn metrics_contains_required_fields() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    let row = &resp.data[0];
    assert!(row.get("query_count").is_some(), "缺少 query_count");
    assert!(row.get("error_count").is_some(), "缺少 error_count");
    assert!(
        row.get("total_latency_us").is_some(),
        "缺少 total_latency_us"
    );
    assert!(row.get("avg_latency_us").is_some(), "缺少 avg_latency_us");
}

/// 新创建的 executor 所有计数器应为零
#[test]
fn metrics_default_values_are_zero() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    let row = &resp.data[0];
    assert_eq!(
        row["query_count"],
        Value::from(0u64),
        "新 executor query_count 应为 0"
    );
    assert_eq!(
        row["error_count"],
        Value::from(0u64),
        "新 executor error_count 应为 0"
    );
    assert_eq!(
        row["total_latency_us"],
        Value::from(0u64),
        "新 executor total_latency_us 应为 0"
    );
}

/// avg_latency_us 在无查询时应为 0（避免除零）
#[test]
fn metrics_avg_latency_is_zero_when_no_queries() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    let row = &resp.data[0];
    assert_eq!(
        row["avg_latency_us"],
        Value::from(0u64),
        "无查询时 avg_latency_us 应为 0"
    );
}

/// 验证 metrics 响应的 table 字段为空字符串
#[test]
fn metrics_response_table_is_empty() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    assert!(resp.table.is_empty(), "table 应为空字符串");
}

/// 验证 metrics 响应无错误
#[test]
fn metrics_response_has_no_error() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    assert!(resp.error.is_none(), "error 应为 None");
    assert!(resp.error_code.is_none(), "error_code 应为 None");
}

/// 验证所有字段值的类型均为数值
#[test]
fn metrics_field_values_are_numeric() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    let row = &resp.data[0];
    for field in &[
        "query_count",
        "error_count",
        "total_latency_us",
        "avg_latency_us",
    ] {
        assert!(
            row[*field].is_number(),
            "字段 {} 应为数值类型，实际为 {:?}",
            field,
            row[*field]
        );
    }
}

/// 验证 execute_metrics 可重复调用且幂等（无副作用）
#[test]
fn metrics_is_idempotent() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let resp1 = executor.execute_metrics(&req).expect("首次调用失败");
    let resp2 = executor.execute_metrics(&req).expect("二次调用失败");
    // 两次调用结果应一致（metrics 快照无副作用）
    assert_eq!(resp1.data, resp2.data, "metrics 快照应幂等一致");
}

/// 验证 execute_metrics 忽略请求内容（_req 前缀约定）
#[test]
fn metrics_ignores_request_content() {
    let executor = make_executor();
    // 即使请求包含任意 table，metrics 也不受影响
    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        ..Default::default()
    };
    let resp = executor
        .execute_metrics(&req)
        .expect("execute_metrics 失败");
    // 仍应成功返回（metrics 不依赖请求中的 table）
    assert_eq!(resp.status, "ok");
    assert!(resp.table.is_empty(), "metrics 的 table 应始终为空字符串");
}
