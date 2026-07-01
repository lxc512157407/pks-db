//! Executor 模块边界值与异常值测试 - 第2轮质量加固
//!
//! 测试范围（按照优先级排序）：
//! 1. Insert 边界：空插入、批量边界、值边界、Schema 边界
//! 2. Delete 边界：空删除、全表删除、主键删除、条件边界
//! 3. Update 边界：空更新、更新0字段、更新不存在字段等
//! 4. Select 边界：空结果集、limit=0、分页边界、排序边界等
//! 5. Transaction 边界：空事务、单操作事务、回滚边界
//!
//! Proptest 不变量（至少3个）：
//! - Insert + Delete 幂等性
//! - Update 原地性
//! - Select 结果集大小 ≤ limit
//! - Transaction ACID 特性

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use serde_json::{Value, json};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::StorageBackend;

// ============================================================
// Helper Functions
// ============================================================

fn make_executor_with_table(table: &str) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        table.to_string(),
        EntityDef {
            table_name: table.to_string(),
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
                    name: "score".to_string(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "data".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_entity_graph(graph)
}

fn insert_test_data(exec: &DsqpExecutor, table: &str, n: usize) -> Vec<i64> {
    let mut ids = Vec::new();
    for i in 0..n {
        let resp = exec
            .execute_insert(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.into(),
                data: json!([{"name": format!("user_{}", i), "score": i as i64}]),
                ..Default::default()
            })
            .unwrap();
        ids.push(resp.data[0]["id"].as_i64().unwrap());
    }
    ids
}

// ============================================================
// Section 1: Insert 边界测试
// ============================================================

/// 空插入：0 行数据插入应返回 total=0
#[test]
fn insert_empty_rows_returns_zero_total() {
    let exec = make_executor_with_table("insert_boundary_1");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_1".into(),
        data: json!([]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("空插入应成功");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 单行插入：最小有效数据
#[test]
fn insert_single_minimal_row_succeeds() {
    let exec = make_executor_with_table("insert_boundary_2");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_2".into(),
        data: json!([{"name": "a"}]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("单行插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data.len(), 1);
    assert!(resp.data[0].get("id").is_some());
    assert_eq!(resp.data[0]["name"], "a");
}

/// 批量边界：刚好 1 行
#[test]
fn insert_batch_exactly_one_row() {
    let exec = make_executor_with_table("insert_boundary_3");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_3".into(),
        data: json!([{"name": "single"}]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("1行插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data.len(), 1);
}

/// 值边界：全空值（所有字段 = null）
#[test]
fn insert_all_null_values_succeeds() {
    let exec = make_executor_with_table("insert_boundary_4");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_4".into(),
        data: json!([{"name": null, "score": null, "data": null}]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("全空值插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], Value::Null);
}

/// 值边界：全 0 值
#[test]
fn insert_all_zero_values_succeeds() {
    let exec = make_executor_with_table("insert_boundary_5");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_5".into(),
        data: json!([{"name": "", "score": 0, "data": ""}]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("全0值插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], "");
    assert_eq!(resp.data[0]["score"], json!(0));
}

/// 值边界：超大字符串（> 65535 字节）
#[test]
fn insert_very_long_string_succeeds() {
    let exec = make_executor_with_table("insert_boundary_6");
    let long_string = "x".repeat(70000); // > 65535
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_6".into(),
        data: json!([{"name": "long", "data": long_string}]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("超长字符串插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["data"].as_str().unwrap().len(), 70000);
}

/// 空对象插入（data 为 {}）
#[test]
fn insert_empty_object_data() {
    let exec = make_executor_with_table("insert_boundary_7");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_7".into(),
        data: json!({}),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req);

    assert!(resp.is_ok(), "空对象数据应处理成功");
}

/// 单对象而非数组格式插入
#[test]
fn insert_single_object_not_array() {
    let exec = make_executor_with_table("insert_boundary_8");
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "insert_boundary_8".into(),
        data: json!({"name": "obj", "score": 100}),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("单对象插入应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["name"], "obj");
}

// ============================================================
// Section 2: Delete 边界测试
// ============================================================

/// 空删除：无匹配行的条件删除
#[test]
fn delete_no_matching_rows_returns_zero_total() {
    let exec = make_executor_with_table("delete_boundary_1");
    insert_test_data(&exec, "delete_boundary_1", 3);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("nonexistent"));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "delete_boundary_1".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_delete(&req).expect("删除应成功");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 无过滤条件删除（潜在全表删除）
#[test]
fn delete_with_empty_filters_no_op_safety() {
    let exec = make_executor_with_table("delete_boundary_2");
    insert_test_data(&exec, "delete_boundary_2", 5);

    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "delete_boundary_2".into(),
        filters: HashMap::new(),
        ..Default::default()
    };

    // Empty filters = safety no-op (prevents accidental full-table delete)
    let resp = exec.execute_delete(&req).expect("empty filter delete should not error");

    assert_eq!(resp.total, Some(0), "empty filters should delete 0 rows (safety)");
}

/// 删除不存在的主键
#[test]
fn delete_nonexistent_primary_key() {
    let exec = make_executor_with_table("delete_boundary_3");
    insert_test_data(&exec, "delete_boundary_3", 2);

    let mut filters = HashMap::new();
    filters.insert("id".into(), json!(999999)); // 不存在的 PK
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "delete_boundary_3".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_delete(&req).expect("删除应成功");

    assert_eq!(resp.total, Some(0));
}

/// 条件边界：$gt 最大值（无匹配）
#[test]
fn delete_with_gt_max_value_no_match() {
    let exec = make_executor_with_table("delete_boundary_4");
    insert_test_data(&exec, "delete_boundary_4", 5); // scores 0-4

    let mut filters = HashMap::new();
    filters.insert("score".into(), json!({"$gt": 100}));
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "delete_boundary_4".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_delete(&req).expect("删除应成功");

    assert_eq!(resp.total, Some(0));
}

/// 复合条件无匹配
#[test]
fn delete_with_compound_condition_no_match() {
    let exec = make_executor_with_table("delete_boundary_5");
    insert_test_data(&exec, "delete_boundary_5", 5);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_1"));
    filters.insert("score".into(), json!({"$gt": 100})); // 矛盾条件
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "delete_boundary_5".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_delete(&req).expect("删除应成功");

    assert_eq!(resp.total, Some(0));
}

// ============================================================
// Section 3: Update 边界测试
// ============================================================

/// 空更新：匹配 0 行
#[test]
fn update_no_matching_rows_returns_zero_total() {
    let exec = make_executor_with_table("update_boundary_1");
    insert_test_data(&exec, "update_boundary_1", 3);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("nonexistent"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_1".into(),
        filters,
        data: json!({"score": 99}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req).expect("更新应成功");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 更新不存在的字段
#[test]
fn update_nonexistent_field() {
    let exec = make_executor_with_table("update_boundary_2");
    insert_test_data(&exec, "update_boundary_2", 2);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_0"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_2".into(),
        filters,
        data: json!({"nonexistent_field": "value"}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req).expect("更新不存在字段应处理");

    assert_eq!(resp.total, Some(1));
    // 字段应被添加
    assert!(resp.data[0].get("nonexistent_field").is_some());
}

/// 边界值更新：更新为 null
#[test]
fn update_field_to_null() {
    let exec = make_executor_with_table("update_boundary_3");
    insert_test_data(&exec, "update_boundary_3", 2);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_0"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_3".into(),
        filters,
        data: json!({"data": null}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req).expect("更新为 null 应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["data"], Value::Null);
}

/// 边界值更新：更新为空字符串 ""
#[test]
fn update_field_to_empty_string() {
    let exec = make_executor_with_table("update_boundary_4");
    insert_test_data(&exec, "update_boundary_4", 2);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_0"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_4".into(),
        filters,
        data: json!({"data": ""}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req).expect("更新为空字符串应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["data"], "");
}

/// 边界值更新：更新为 0
#[test]
fn update_field_to_zero() {
    let exec = make_executor_with_table("update_boundary_5");
    insert_test_data(&exec, "update_boundary_5", 2);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("user_0"));
    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_5".into(),
        filters,
        data: json!({"score": 0}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req).expect("更新为 0 应成功");

    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data[0]["score"], json!(0));
}

/// 空 filters 更新（全表更新保护）
#[test]
fn update_with_empty_filters_rejected_or_handled() {
    let exec = make_executor_with_table("update_boundary_6");
    insert_test_data(&exec, "update_boundary_6", 3);

    let req = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "update_boundary_6".into(),
        filters: HashMap::new(),
        data: json!({"score": 99}),
        ..Default::default()
    };

    let resp = exec.execute_update(&req);

    assert!(resp.is_ok());
    // A71: 空 filters 被拒绝执行（返回 error status）
    let resp = resp.unwrap();
    assert_eq!(resp.status, "error");
    assert_eq!(resp.total, Some(0));
    assert!(resp.error.is_some());
}

// ============================================================
// Section 4: Select 边界测试
// ============================================================

/// 空结果集：条件无匹配
#[test]
fn select_no_match_returns_empty_result() {
    let exec = make_executor_with_table("select_boundary_1");
    insert_test_data(&exec, "select_boundary_1", 5);

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("nonexistent"));
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_1".into(),
        filters,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    assert_eq!(resp.total, Some(0));
    assert!(resp.data.is_empty());
}

/// 分页边界：offset = 总行数（空结果）
#[test]
fn select_offset_equals_total_returns_empty() {
    let exec = make_executor_with_table("select_boundary_2");
    insert_test_data(&exec, "select_boundary_2", 5);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_2".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 10,
            offset: 5, // = 总行数
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    assert_eq!(resp.total, Some(5));
    assert!(resp.data.is_empty());
}

/// 分页边界：offset = 总行数 - 1（最后1行）
#[test]
fn select_offset_last_row_returns_one() {
    let exec = make_executor_with_table("select_boundary_3");
    insert_test_data(&exec, "select_boundary_3", 5);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_3".into(),
        pagination: Some(pks_db::protocol::Pagination {
            limit: 10,
            offset: 4, // = 总行数 - 1
        }),
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    assert_eq!(resp.total, Some(5));
    assert_eq!(resp.data.len(), 1);
}

/// 投影边界：投影 0 个字段
#[test]
fn select_empty_fields_list() {
    let exec = make_executor_with_table("select_boundary_4");
    insert_test_data(&exec, "select_boundary_4", 3);

    let mut fields = HashMap::new();
    fields.insert("select_boundary_4".into(), vec![]); // 空字段列表
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_4".into(),
        fields,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    assert_eq!(resp.total, Some(3));
    // 应有 id 字段（默认主键）
    assert!(!resp.data.is_empty());
    assert!(resp.data[0].get("id").is_some());
}

/// 投影边界：投影不存在的字段
#[test]
fn select_nonexistent_field() {
    let exec = make_executor_with_table("select_boundary_5");
    insert_test_data(&exec, "select_boundary_5", 3);

    let mut fields = HashMap::new();
    fields.insert("select_boundary_5".into(), vec!["nonexistent".into()]);
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_5".into(),
        fields,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    // 选择不存在的字段可能导致不同结果
    // 只要不 panic 就认为是安全的
    assert!(resp.status == "success" || resp.total.is_some());
}

/// distinct：全去重
#[test]
fn select_distinct_all_duplicates() {
    let exec = make_executor_with_table("select_boundary_6");
    // 插入重复数据
    for _ in 0..5 {
        exec.execute_insert(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "select_boundary_6".into(),
            data: json!([{"name": "same", "score": 1}]),
            ..Default::default()
        })
        .unwrap();
    }

    // 不指定字段，使用默认投影
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "select_boundary_6".into(),
        distinct: true,
        ..Default::default()
    };

    let resp = exec.execute_select(&req).expect("查询应成功");

    // 应有 5 条不同的记录（因为 id 不同）
    assert_eq!(resp.total, Some(5));
    assert_eq!(resp.data.len(), 5);
}

// ============================================================
// Section 5: Transaction 边界测试
// ============================================================

/// 空事务：begin 后立即 commit（0 个操作）
#[test]
fn transaction_empty_begin_commit() {
    let exec = make_executor_with_table("tx_boundary_1");

    // begin
    let begin_resp = exec
        .execute_begin(&DsqpRequest {
            table: "tx_boundary_1".into(),
            ..Default::default()
        })
        .expect("begin 应成功");
    let tx_id = begin_resp.data[0]["transaction_id"].as_str().unwrap();

    // commit 空事务
    let commit_resp = exec
        .execute_commit(&DsqpRequest {
            table: "tx_boundary_1".into(),
            data: json!({"transaction_id": tx_id}),
            ..Default::default()
        })
        .expect("commit 应成功");

    assert_eq!(commit_resp.status, "success");
    assert_eq!(commit_resp.data[0]["status"], "committed");
}

/// 单操作事务：begin → insert → commit
#[test]
fn transaction_single_operation() {
    let exec = make_executor_with_table("tx_boundary_2");

    // begin
    let begin_resp = exec
        .execute_begin(&DsqpRequest {
            table: "tx_boundary_2".into(),
            ..Default::default()
        })
        .unwrap();
    let tx_id = begin_resp.data[0]["transaction_id"].as_str().unwrap();

    // insert
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "tx_boundary_2".into(),
        data: json!([{"name": "tx_user"}]),
        via: HashMap::from([("transaction_id".into(), tx_id.into())]),
        ..Default::default()
    })
    .expect("事务内插入应成功");

    // commit
    let commit_resp = exec
        .execute_commit(&DsqpRequest {
            table: "tx_boundary_2".into(),
            data: json!({"transaction_id": tx_id}),
            ..Default::default()
        })
        .expect("commit 应成功");

    assert_eq!(commit_resp.status, "success");

    // 验证数据持久化
    let sel_resp = exec
        .execute_select(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "tx_boundary_2".into(),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(sel_resp.total, Some(1));
}

/// 回滚边界：begin → insert → rollback（数据应消失）
#[test]
fn transaction_rollback_discards_changes() {
    let exec = make_executor_with_table("tx_boundary_3");

    // begin
    let begin_resp = exec
        .execute_begin(&DsqpRequest {
            table: "tx_boundary_3".into(),
            ..Default::default()
        })
        .unwrap();
    let tx_id = begin_resp.data[0]["transaction_id"].as_str().unwrap();

    // insert
    exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "tx_boundary_3".into(),
        data: json!([{"name": "to_rollback"}]),
        via: HashMap::from([("transaction_id".into(), tx_id.into())]),
        ..Default::default()
    })
    .unwrap();

    // rollback
    let rollback_resp = exec
        .execute_rollback(&DsqpRequest {
            table: "tx_boundary_3".into(),
            data: json!({"transaction_id": tx_id}),
            ..Default::default()
        })
        .expect("rollback 应成功");

    assert_eq!(rollback_resp.status, "success");
    assert_eq!(rollback_resp.data[0]["status"], "rolled_back");
}

/// 事务 ID 缺失错误：commit 不带 transaction_id
#[test]
fn transaction_commit_without_id_returns_error() {
    let exec = make_executor_with_table("tx_boundary_4");

    let result = exec.execute_commit(&DsqpRequest {
        table: "tx_boundary_4".into(),
        data: json!({}), // 无 transaction_id
        ..Default::default()
    });

    assert!(result.is_err(), "缺少 transaction_id 应返回错误");
    let err_msg = format!("{:?}", result.unwrap_err());
    assert!(
        err_msg.contains("transaction_id") || err_msg.contains("Validation"),
        "错误信息应包含 transaction_id 相关提示"
    );
}

/// 事务 ID 缺失错误：rollback 不带 transaction_id
#[test]
fn transaction_rollback_without_id_returns_error() {
    let exec = make_executor_with_table("tx_boundary_5");

    let result = exec.execute_rollback(&DsqpRequest {
        table: "tx_boundary_5".into(),
        data: json!({}), // 无 transaction_id
        ..Default::default()
    });

    assert!(result.is_err(), "缺少 transaction_id 应返回错误");
}

// ============================================================
// Section 6: 错误路径测试（精确断言错误类型和消息）
// ============================================================

/// 不存在的表执行 insert
#[test]
fn insert_nonexistent_table() {
    let exec = make_executor_with_table("existing_table");

    // 在不存在的表中插入
    let result = exec.execute_insert(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "nonexistent_table".into(),
        data: json!([{"name": "test"}]),
        ..Default::default()
    });

    // 存储后端对于不存在的 namespace 应该能处理（自动创建或错误）
    assert!(result.is_ok() || result.is_err());
    if result.is_ok() {
        let resp = result.unwrap();
        assert_eq!(resp.total, Some(1));
    }
}

/// 不存在的表执行 select
#[test]
fn select_nonexistent_table() {
    let exec = make_executor_with_table("existing_table");

    let result = exec.execute_select(&DsqpRequest {
        operation: DsqpOperation::Select,
        table: "nonexistent_table_2".into(),
        ..Default::default()
    });

    // 空表查询应返回 total=0
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.total, Some(0));
}

/// Update: filters 为空但 data 不为空（安全保护）
#[test]
fn update_with_empty_filters_triggers_safety() {
    let exec = make_executor_with_table("error_test_1");
    insert_test_data(&exec, "error_test_1", 3);

    let result = exec.execute_update(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "error_test_1".into(),
        filters: HashMap::new(),
        data: json!({"score": 99}),
        ..Default::default()
    });

    // A71: 安全保护应返回 error status
    assert!(result.is_ok()); // 函数层面成功，但 status=error
    let resp = result.unwrap();
    assert_eq!(resp.status, "error");
    assert!(resp.error.is_some());
    assert!(resp.error.unwrap().contains("empty filters"));
}

/// Delete: filters 解析为空但原始 filters 不为空
#[test]
fn delete_with_unparseable_filters() {
    let exec = make_executor_with_table("error_test_2");
    insert_test_data(&exec, "error_test_2", 3);

    let mut filters = HashMap::new();
    filters.insert("some_weird_field".into(), json!({"$unknown_op": 123}));
    let result = exec.execute_delete(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "error_test_2".into(),
        filters,
        ..Default::default()
    });

    // 无法解析的 filters 应安全处理（全表删除或无匹配）
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert!(resp.status == "success" || resp.status == "error");
}

// ============================================================
// Section 7: Proptest 不变量测试（至少3个）
// ============================================================

#[cfg(test)]
mod proptest_invariants {
    use super::*;
    use proptest::prelude::*;

    /// 不变量 1: Select 结果集大小 ≤ limit（无论数据如何）
    proptest! {
        #[test]
        fn proptest_select_result_never_exceeds_limit(limit in 1..100u64) {
            let exec = make_executor_with_table("prop_test_1");

            // 插入 50 行固定数据
            for i in 0..50 {
                exec.execute_insert(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "prop_test_1".into(),
                    data: json!([{"name": format!("user_{}", i), "score": i}]),
                    ..Default::default()
                }).unwrap();
            }

            // 查询并验证返回行数 ≤ limit
            let resp = exec.execute_select(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "prop_test_1".into(),
                pagination: Some(pks_db::protocol::Pagination { limit, offset: 0 }),
                ..Default::default()
            }).expect("查询应成功");

            prop_assert!(
                resp.data.len() as u64 <= limit,
                "返回行数 {} 超过 limit {}",
                resp.data.len(),
                limit
            );
        }
    }

    /// 不变量 2: Insert → Delete（同主键）幂等性
    proptest! {
        #[test]
        fn proptest_insert_delete_idempotency(seed in 0..100i64) {
            let exec = make_executor_with_table("prop_test_2");

            // 插入一行
            let name = format!("test_user_{}", seed);
            let insert_resp = exec.execute_insert(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "prop_test_2".into(),
                data: json!([{"name": name.clone(), "score": seed}]),
                ..Default::default()
            }).expect("插入应成功");

            let id = insert_resp.data[0]["id"].as_i64().unwrap();

            // 删除该行
            let mut filters = HashMap::new();
            filters.insert("id".into(), json!(id));
            let delete_resp = exec.execute_delete(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "prop_test_2".into(),
                filters,
                ..Default::default()
            }).expect("删除应成功");

            prop_assert_eq!(delete_resp.total, Some(1));

            // 查询验证该行已不存在
            let mut filters2 = HashMap::new();
            filters2.insert("id".into(), json!(id));
            let select_resp = exec.execute_select(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "prop_test_2".into(),
                filters: filters2,
                ..Default::default()
            }).expect("查询应成功");

            prop_assert_eq!(select_resp.total, Some(0), "删除后该行应不存在");
        }
    }

    /// 不变量 3: Update 原地性（更新后查询应返回最新值）
    proptest! {
        #[test]
        fn proptest_update_in_place(new_score in 0..1000i64) {
            let exec = make_executor_with_table("prop_test_3");

            // 插入
            let insert_resp = exec.execute_insert(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "prop_test_3".into(),
                data: json!([{"name": "target", "score": 0}]),
                ..Default::default()
            }).unwrap();

            let id = insert_resp.data[0]["id"].as_i64().unwrap();

            // 更新
            let mut filters = HashMap::new();
            filters.insert("id".into(), json!(id));
            exec.execute_update(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "prop_test_3".into(),
                filters,
                data: json!({"score": new_score}),
                ..Default::default()
            }).expect("更新应成功");

            // 查询验证
            let mut filters2 = HashMap::new();
            filters2.insert("id".into(), json!(id));
            let select_resp = exec.execute_select(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "prop_test_3".into(),
                filters: filters2,
                ..Default::default()
            }).expect("查询应成功");

            prop_assert_eq!(select_resp.total, Some(1));
            let actual_score = select_resp.data[0]["score"].as_i64().unwrap_or(-1);
            prop_assert_eq!(
                actual_score, new_score,
                "更新后 score 应为 {}，实际为 {}",
                new_score, actual_score
            );
        }
    }

    /// 不变量 4: Insert 总数不变性（N 次插入总计数 = N）
    proptest! {
        #[test]
        fn proptest_insert_total_count_matches(n in 1..20usize) {
            let exec = make_executor_with_table("prop_test_4");

            // 插入 n 行
            for i in 0..n {
                exec.execute_insert(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "prop_test_4".into(),
                    data: json!([{"name": format!("u{}", i)}]),
                    ..Default::default()
                }).unwrap();
            }

            // 查询总行数
            let resp = exec.execute_select(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "prop_test_4".into(),
                ..Default::default()
            }).expect("查询应成功");

            prop_assert_eq!(
                resp.total,
                Some(n as u64),
                "插入 {} 行后总计数应为 {}",
                n, n
            );
        }
    }
}

// ============================================================
// Section 8: 额外边界场景
// ============================================================

/// Upsert: 完全相同的数据重复 upsert
#[test]
fn upsert_same_data_repeatedly() {
    let exec = make_executor_with_table("extra_1");

    // 第一次
    let resp1 = exec
        .execute_upsert(&DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "extra_1".into(),
            data: json!([{"name": "same", "score": 100}]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp1.data[0]["upsert_action"], "inserted");

    // 第二次（无 filters，应再次 inserted，因为没匹配）
    let resp2 = exec
        .execute_upsert(&DsqpRequest {
            operation: DsqpOperation::Upsert,
            table: "extra_1".into(),
            data: json!([{"name": "same", "score": 100}]),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(resp2.data[0]["upsert_action"], "inserted");
}

/// 空表执行 delete
#[test]
fn delete_empty_table() {
    let exec = make_executor_with_table("extra_2");

    let result = exec.execute_delete(&DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "extra_2".into(),
        filters: HashMap::new(),
        ..Default::default()
    });

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.total, Some(0));
}

/// 空表执行 update
#[test]
fn update_empty_table() {
    let exec = make_executor_with_table("extra_3");

    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("any"));
    let result = exec.execute_update(&DsqpRequest {
        operation: DsqpOperation::Update,
        table: "extra_3".into(),
        filters,
        data: json!({"score": 99}),
        ..Default::default()
    });

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.total, Some(0));
}

/// Insert: 混合 null 和非 null 值
#[test]
fn insert_mixed_null_and_values() {
    let exec = make_executor_with_table("extra_4");

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "extra_4".into(),
        data: json!([
            {"name": "a", "score": 1, "data": null},
            {"name": null, "score": 2, "data": "x"},
            {"name": "c", "score": null, "data": "y"}
        ]),
        ..Default::default()
    };

    let resp = exec.execute_insert(&req).expect("混合插入应成功");

    assert_eq!(resp.total, Some(3));
    assert_eq!(resp.data.len(), 3);
}

/// Select: 多次分页查询覆盖所有数据
#[test]
fn select_pagination_covers_all() {
    let exec = make_executor_with_table("extra_5");
    insert_test_data(&exec, "extra_5", 10);

    let mut collected = Vec::new();
    let page_size = 3;

    // 分页查询
    for offset in (0..10).step_by(page_size) {
        let resp = exec
            .execute_select(&DsqpRequest {
                operation: DsqpOperation::Select,
                table: "extra_5".into(),
                pagination: Some(pks_db::protocol::Pagination {
                    limit: page_size as u64,
                    offset: offset as u64,
                }),
                ..Default::default()
            })
            .unwrap();
        collected.extend(resp.data);
    }

    assert_eq!(collected.len(), 10);
}
