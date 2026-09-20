//! executor/select_gsi.rs 覆盖率驱动集成测试
//!
//! select_gsi.rs 全部方法为 pub(crate)/pub(super)，通过 public API 间接覆盖：
//! - gsi_update: Insert 操作自动触发
//! - gsi_remove: Upsert update 分支自动触发
//! - ensure_global_secondary_index: 冷启动 / Select 触发
//!
//! 对标铁律 16（测试分离）+ 铁律 17（私有函数通过 public API 间接测试）。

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

// ============================================================
// GSI 间接覆盖：Insert → gsi_update
// ============================================================

/// Insert 后 GSI 已构建，Select 按 name 过滤能找到。
#[test]
fn gsi_insert_triggers_update_select_by_name_finds_row() {
    let exec = make_executor_with_table("gsi1");
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "gsi1".into(),
        data: json!([{"name": "Alice", "age": 30}]),
        ..Default::default()
    })
    .expect("插入");

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("Alice"));
    let resp = exec
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "gsi1".into(),
            filters,
            ..Default::default()
        })
        .expect("Select 应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], "Alice");
}

/// 多行 Insert → GSI 覆盖所有行。
#[test]
fn gsi_multiple_inserts_all_tracked() {
    let exec = make_executor_with_table("gsi2");
    for i in 0..3 {
        exec.execute_insert(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "gsi2".into(),
            data: json!([{"name": format!("user{}", i), "age": 20 + i}]),
            ..Default::default()
        })
        .expect("插入");
    }

    let resp = exec
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "gsi2".into(),
            ..Default::default()
        })
        .expect("Select");

    assert_eq!(resp.total, Some(3));
}

// ============================================================
// GSI 间接覆盖：Upsert update → gsi_remove + gsi_update
// ============================================================

/// Upsert 更新分支触发 gsi_remove → gsi_update 循环，不 panic。
#[test]
fn gsi_upsert_update_does_not_panic() {
    let exec = make_executor_with_table("gsi3");
    let ins = exec
        .execute_insert(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "gsi3".into(),
            data: json!([{"name": "Old", "age": 25}]),
            ..Default::default()
        })
        .expect("插入");
    let pk = ins.data[0]["id"].as_i64().unwrap();

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(pk));
    exec.execute_upsert(&DsqpRequest {
        operation: DsqpOperation::Upsert,
        table: "gsi3".into(),
        filters,
        data: json!({"name": "Updated"}),
        ..Default::default()
    })
    .expect("Upsert 应成功");

    // 验证更新后的值
    let resp = exec
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "gsi3".into(),
            ..Default::default()
        })
        .expect("Select");

    assert_eq!(resp.data[0]["name"], "Updated");
}

// ============================================================
// GSI 间接覆盖：ensure_global_secondary_index（冷启动）
// ============================================================

/// 空表 Select 触发 ensure_global_secondary_index，不 panic。
#[test]
fn gsi_ensure_cold_start_on_empty_table_does_not_panic() {
    let exec = make_executor_with_table("gsi4");

    let resp = exec
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "gsi4".into(),
            ..Default::default()
        })
        .expect("空表 Select 应成功");

    assert_eq!(resp.total, Some(0));
}
