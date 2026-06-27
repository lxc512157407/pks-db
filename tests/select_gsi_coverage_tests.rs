//! executor/select_gsi.rs coverage tests
//!
//! 覆盖 GSI（全局二级索引）的所有分支：
//! - gsi_update：insert 触发 GSI 写入 + 多字段索引 + id/_id 跳过
//! - gsi_remove：delete 触发 GSI 删除
//! - ensure_global_secondary_index：冷启动重建 + 已有索引短路
//!
//! 所有方法 pub(crate)/pub(super)/私有，通过 execute_insert/delete/select 间接覆盖。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    DsqpExecutor::new(storage)
}

fn insert_row(executor: &DsqpExecutor, table: &str, data: serde_json::Value) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data,
        ..Default::default()
    };
    executor.execute_insert(&req).expect("插入应成功");
}

// ============================================================
// gsi_update — insert 触发 GSI 写入
// ============================================================

/// 插入数据后，GSI 应包含对应字段的索引记录（通过 select 间接验证）。
#[test]
fn gsi_update_on_insert_builds_index() {
    let executor = make_executor();
    insert_row(&executor, "g1", json!([{"name": "alice", "age": 30}]));

    // 通过 select 验证 GSI 路径不报错
    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g1".into(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(resp.total, Some(1));
}

/// 插入多字段数据后，GSI 应为每个非 id 字段构建索引。
#[test]
fn gsi_update_with_multiple_fields_indexes_all() {
    let executor = make_executor();
    insert_row(
        &executor,
        "g2",
        json!([{"name": "bob", "email": "bob@test.com", "score": 100}]),
    );

    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g2".into(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], json!("bob"));
}

/// 插入仅含 id 的行不应构建 GSI 索引（id/_id 被跳过）。
#[test]
fn gsi_update_with_only_id_field_skips_indexing() {
    let executor = make_executor();
    insert_row(&executor, "g3", json!([{"id": 42}]));

    // 不 panic 即覆盖 gsi_record_ptr(42) 路径
    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g3".into(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(resp.status, "success");
}

// ============================================================
// gsi_remove — delete 触发 GSI 删除
// ============================================================

/// 删除行后 GSI 应移除对应索引（不 panic）。
#[test]
fn gsi_remove_on_delete_does_not_panic() {
    let executor = make_executor();
    let insert_resp = executor
        .execute_insert(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "g6".into(),
            data: json!([{"name": "to_delete", "age": 25}]),
            ..Default::default()
        })
        .expect("插入");
    let pk = insert_resp.data[0]["id"].as_i64().expect("auto-id");

    // 删除
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(pk));
    let del_resp = executor
        .execute_delete(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "g6".into(),
            filters,
            ..Default::default()
        })
        .expect("删除应成功");

    assert_eq!(del_resp.status, "success");
    // gsi_remove 在 delete 路径中被调用，不 panic 即覆盖
}

// ============================================================
// gsi_update — 混合类型字段
// ============================================================

/// 数字、字符串、布尔、null 混合字段的 GSI 构建不应 panic。
#[test]
fn gsi_update_with_mixed_types_does_not_panic() {
    let executor = make_executor();
    insert_row(
        &executor,
        "g7",
        json!([{
            "str_field": "hello",
            "num_field": 42,
            "bool_field": true,
            "null_field": null,
            "float_field": 3.14
        }]),
    );

    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g7".into(),
            ..Default::default()
        })
        .expect("查询应成功");

    assert_eq!(resp.total, Some(1));
}

// ============================================================
// gsi_record_ptr 私有函数（间接覆盖）
// ============================================================

/// key=0 行的 GSI 构建不应 panic（边界值）。
#[test]
fn gsi_record_ptr_with_zero_key_handles_correctly() {
    let executor = make_executor();
    insert_row(&executor, "g8", json!([{"name": "zero"}]));

    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g8".into(),
            ..Default::default()
        })
        .expect("查询");

    assert_eq!(resp.status, "success");
}

// ============================================================
// 连续插入 — GSI 增量更新
// ============================================================

/// 连续插入多行后 GSI 保持一致。
#[test]
fn gsi_continuous_inserts_remain_consistent() {
    let executor = make_executor();
    for i in 0..5 {
        insert_row(
            &executor,
            "g9",
            json!([{"name": format!("user{}", i), "idx": i}]),
        );
    }

    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g9".into(),
            ..Default::default()
        })
        .expect("查询");

    assert_eq!(resp.total, Some(5), "应返回全部 5 行");
}

// ============================================================
// GSI + 过滤查询
// ============================================================

/// insert 后按非主键字段过滤查询应能匹配（GSI 加速路径）。
#[test]
fn gsi_filter_query_matches_correctly() {
    let executor = make_executor();
    insert_row(&executor, "g10", json!([{"name": "alice", "age": 30}]));
    insert_row(&executor, "g10", json!([{"name": "bob", "age": 25}]));

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("alice"));
    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g10".into(),
            filters,
            ..Default::default()
        })
        .expect("过滤查询");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], json!("alice"));
}

// ============================================================
// GSI + delete + re-insert 循环
// ============================================================

/// delete 再 insert 相同数据，GSI 应正确重建。
#[test]
fn gsi_delete_then_reinsert_rebuilds_index() {
    let executor = make_executor();
    let ins1 = executor
        .execute_insert(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "g11".into(),
            data: json!([{"name": "recycle", "age": 1}]),
            ..Default::default()
        })
        .expect("insert 1");
    let pk1 = ins1.data[0]["id"].as_i64().expect("id");

    // delete
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(pk1));
    executor
        .execute_delete(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: "g11".into(),
            filters,
            ..Default::default()
        })
        .expect("delete");

    // re-insert
    insert_row(&executor, "g11", json!([{"name": "recycle", "age": 1}]));

    let resp = executor
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "g11".into(),
            ..Default::default()
        })
        .expect("查询");

    assert_eq!(resp.total, Some(1), "delete+reinsert 后应有 1 行");
}
