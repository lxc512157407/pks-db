//! executor/compound/mod.rs 覆盖率驱动集成测试
//!
//! 覆盖 DsqpExecutor::execute_compound_query：
//! - $or 单表复合过滤
//! - $and 交集过滤
//! - $not 补集过滤
//! - $nor 反并集过滤
//! - 仅简单过滤（无复合）直接委托 Select
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use std::collections::HashMap;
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

fn make_executor_with_users() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "users".to_string(),
        EntityDef {
            table_name: "users".to_string(),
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
                    name: "name".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".to_string(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn insert_user(exec: &DsqpExecutor, name: &str, age: i64) {
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".into(),
        data: json!([{"name": name, "age": age}]),
        ..Default::default()
    })
    .expect("插入用户");
}

// ============================================================
// $or 复合查询
// ============================================================

/// $or 两个条件：name=Alice OR name=Bob。
/// 当前单表复合查询语义：主表先按 base filter 扫描，$or 在此基础上**并集**追加匹配行。
/// 要验证"$or 把 OR 命中行拉入结果"的并集语义，先用 base filter `name=Alice`
/// 把基底缩到 {Alice}，再 $or {name:Bob} 把 Bob 拉回，最终结果应为 {Alice, Bob}。
/// Carol 不在基底也未被 $or 命中，故不出现。
#[test]
fn compound_or_two_names_returns_union() {
    let exec = make_executor_with_users();
    insert_user(&exec, "Alice", 30);
    insert_user(&exec, "Bob", 25);
    insert_user(&exec, "Carol", 35);

    let mut filters = HashMap::new();
    // base filter（多表对象形式，单表复合查询解析器才认）：
    // 先把基底限定为 Alice
    filters.insert("users".into(), json!({"name": "Alice"}));
    // $or：再把 Bob 并入结果
    filters.insert(
        "$or".into(),
        json!([
            {"name": "Bob"}
        ]),
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_compound_query(&req).expect("$or 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2));
    let names: Vec<String> = resp
        .data
        .iter()
        .filter_map(|m| m["name"].as_str().map(|s| s.to_string()))
        .collect();
    assert!(
        names.contains(&"Alice".to_string()),
        "应含 Alice: {names:?}"
    );
    assert!(names.contains(&"Bob".to_string()), "应含 Bob: {names:?}");
}

// ============================================================
// $and 复合查询
// ============================================================

/// $and 两个条件同时满足。
#[test]
fn compound_and_name_and_age_returns_intersection() {
    let exec = make_executor_with_users();
    insert_user(&exec, "Alice", 30);
    insert_user(&exec, "Alice", 25);
    insert_user(&exec, "Bob", 30);

    let mut filters = HashMap::new();
    filters.insert(
        "$and".into(),
        json!([
            {"name": "Alice"},
            {"age": 30}
        ]),
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_compound_query(&req).expect("$and 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], "Alice");
    assert_eq!(resp.data[0]["age"], json!(30));
}

// ============================================================
// $not 补集
// ============================================================

/// $not 排除条件。
#[test]
fn compound_not_excludes_matching_rows() {
    let exec = make_executor_with_users();
    insert_user(&exec, "Alice", 30);
    insert_user(&exec, "Bob", 25);
    insert_user(&exec, "Carol", 35);

    let mut filters = HashMap::new();
    filters.insert("$not".into(), json!({"name": "Alice"}));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_compound_query(&req).expect("$not 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(2));
    // Alice 不应出现
    for row in &resp.data {
        assert_ne!(row["name"], "Alice");
    }
}

// ============================================================
// $nor 反并集
// ============================================================

/// $nor 排除多个条件。
#[test]
fn compound_nor_excludes_all_matching() {
    let exec = make_executor_with_users();
    insert_user(&exec, "Alice", 30);
    insert_user(&exec, "Bob", 25);
    insert_user(&exec, "Carol", 35);

    let mut filters = HashMap::new();
    filters.insert(
        "$nor".into(),
        json!([
            {"name": "Alice"},
            {"name": "Bob"}
        ]),
    );
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_compound_query(&req).expect("$nor 应成功");

    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], "Carol");
}

// ============================================================
// 简单过滤（无复合关键字）直接委托 Select
// ============================================================

/// 无 $or/$and 等复合关键字的普通过滤正常执行。
#[test]
fn compound_simple_filter_delegates_to_select() {
    let exec = make_executor_with_users();
    insert_user(&exec, "Alice", 30);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("Alice"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_compound_query(&req).expect("简单过滤应成功");

    assert_eq!(resp.total, Some(1));
}
