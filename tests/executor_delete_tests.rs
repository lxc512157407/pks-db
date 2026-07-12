//! executor/delete.rs 覆盖率测试
//!
//! 覆盖 DsqpExecutor::execute_delete 全部可达分支：
//! 空表删除 / 空 filters 全删 / 安全拒绝 / 过滤删除 / TTL 跳过

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::{StorageBackend, bitcask_backend::BitcaskBackend};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

fn to_map(v: Value) -> HashMap<String, Value> {
    serde_json::from_value(v).expect("json! object 应可转为 HashMap")
}

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

fn make_req(table: &str, filters: HashMap<String, Value>) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.to_string(),
        filters,
        ..Default::default()
    }
}

// ═══════════════════════════════════════════════════════════════════
// 空表删除
// ═══════════════════════════════════════════════════════════════════

/// 空表删除返回 count=0
///
/// 注意（EXEC-001 安全修复后）：空 filters 会被拒绝（防误删全表），
/// 必须提供具体过滤条件。这里用一条不匹配任何记录的过滤来验证空表/无匹配 → count=0。
#[test]
fn delete_empty_table_returns_zero_count() {
    let executor = make_executor();
    let mut filters = HashMap::new();
    filters.insert("x".to_string(), json!(1));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("空表删除不应失败");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(0));
    assert!(resp.error.is_none());
}

// ═══════════════════════════════════════════════════════════════════
// 空 filters = 删除全表
// ═══════════════════════════════════════════════════════════════════

/// 共享字段值删除所有匹配记录（EXEC-001 后：空 filters 被拒绝，
/// 改用匹配所有行的具体过滤条件来覆盖"批量删除多行"的意图）
#[test]
fn delete_empty_filters_removes_all_records() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    let data = to_map(json!({"x": 1}));
    storage.insert("t", 1, data.clone()).expect("insert 1");
    storage.insert("t", 2, data.clone()).expect("insert 2");
    storage.insert("t", 3, data).expect("insert 3");
    assert_eq!(storage.count("t").expect("count"), 3);

    // 三行 x 均为 1 → 过滤 x=1 命中全部，等价于"清空全表"的批量语义
    let mut filters = HashMap::new();
    filters.insert("x".to_string(), json!(1));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("批量删除不应失败");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(3));
    assert_eq!(resp.data.len(), 3);
    assert_eq!(storage.count("t").expect("count after delete"), 0);
}

/// 空 filters 但表本身就为空 → count=0
#[test]
fn delete_empty_filters_on_empty_table_returns_zero() {
    let executor = make_executor();
    let req = make_req("empty_table", HashMap::new());
    let resp = executor.execute_delete(&req).expect("空表删除不应失败");
    assert_eq!(resp.total, Some(0));
}

// ═══════════════════════════════════════════════════════════════════
// 安全拒绝：filters 非空但解析后为空
// ═══════════════════════════════════════════════════════════════════

/// 纯 compound filters（$or 等）无法解析为具体条件 → 安全拒绝
#[test]
fn delete_pure_compound_filters_triggers_safety_reject() {
    let executor = make_executor();
    let mut filters = HashMap::new();
    filters.insert(
        "$or".to_string(),
        json!([{"field": "x", "operator": "equals", "value": 1}]),
    );
    let req = make_req("t", filters);
    let resp = executor
        .execute_delete(&req)
        .expect("安全拒绝应返回 Ok 而非 Err");
    assert_eq!(resp.status, "error");
    assert!(
        resp.error
            .as_deref()
            .unwrap()
            .contains("no matching conditions")
    );
}

/// filters 全部 $ 前缀 → extract 为空 → 安全拒绝
#[test]
fn delete_all_dollar_keys_triggers_safety() {
    let executor = make_executor();
    let mut filters = HashMap::new();
    filters.insert("$and".to_string(), json!([]));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("安全拒绝应 Ok");
    assert_eq!(resp.status, "error");
}

// ═══════════════════════════════════════════════════════════════════
// 过滤删除
// ═══════════════════════════════════════════════════════════════════

/// 按字段值过滤删除：删除所有 status="inactive" 的记录
#[test]
fn delete_filtered_removes_matching_records() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    storage
        .insert("t", 1, to_map(json!({"status": "active"})))
        .unwrap();
    storage
        .insert("t", 2, to_map(json!({"status": "inactive"})))
        .unwrap();
    storage
        .insert("t", 3, to_map(json!({"status": "active"})))
        .unwrap();
    assert_eq!(storage.count("t").unwrap(), 3);

    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!("inactive"));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("过滤删除不应失败");

    assert_eq!(resp.status, "success");
    // 恰好 1 条 inactive 记录被删除
    assert_eq!(resp.total, Some(1));
    assert_eq!(storage.count("t").unwrap(), 2);
    // 删除响应包含被删记录信息
    assert!(!resp.data.is_empty());
}

/// 过滤条件不匹配任何记录 → count=0，原数据保留
#[test]
fn delete_filtered_no_match_returns_zero() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    storage.insert("t", 1, to_map(json!({"x": 1}))).unwrap();

    let mut filters = HashMap::new();
    filters.insert("x".to_string(), json!(999));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("无匹配删除不应失败");

    assert_eq!(resp.total, Some(0));
    assert_eq!(resp.data.len(), 0);
    assert_eq!(storage.count("t").unwrap(), 1);
}

// ═══════════════════════════════════════════════════════════════════
// 响应结构验证
// ═══════════════════════════════════════════════════════════════════

/// 删除响应包含正确的 operation 和 table
///
/// EXEC-001 后：必须提供非空 filters 才能执行删除。
#[test]
fn delete_response_has_correct_metadata() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    storage
        .insert("users", 42, to_map(json!({"name": "test"})))
        .unwrap();

    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("test"));
    let req = make_req("users", filters);
    let resp = executor.execute_delete(&req).expect("删除不应失败");
    assert_eq!(resp.operation, "delete");
    assert_eq!(resp.table, "users");
    assert!(resp.error.is_none());
    assert!(resp.error_code.is_none());
}

/// 被删记录的 data 包含 id 字段
///
/// EXEC-001 后：必须提供非空 filters。两行共享 v 值，过滤 v∈{1,2} 命中两行。
#[test]
fn delete_response_data_contains_ids() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    storage.insert("t", 100, to_map(json!({"v": 1}))).unwrap();
    storage.insert("t", 200, to_map(json!({"v": 1}))).unwrap();

    let mut filters = HashMap::new();
    filters.insert("v".to_string(), json!(1));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("删除不应失败");
    assert_eq!(resp.total, Some(2));

    let ids: Vec<i64> = resp
        .data
        .iter()
        .map(|m| m.get("id").and_then(|v| v.as_i64()).unwrap())
        .collect();
    assert!(ids.contains(&100));
    assert!(ids.contains(&200));
}

// ═══════════════════════════════════════════════════════════════════
// TTL 相关
// ═══════════════════════════════════════════════════════════════════

/// TTL 未设置时删除正常执行（has_ttl 返回 false 的路径）
#[test]
fn delete_no_ttl_deletes_normally() {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    let executor = DsqpExecutor::new(Arc::clone(&storage));

    storage.insert("t", 1, to_map(json!({"v": 1}))).unwrap();
    storage.insert("t", 2, to_map(json!({"v": 2}))).unwrap();

    let mut filters = HashMap::new();
    filters.insert("v".to_string(), json!(1));
    let req = make_req("t", filters);
    let resp = executor.execute_delete(&req).expect("无 TTL 删除不应失败");
    assert_eq!(resp.total, Some(1));
}
