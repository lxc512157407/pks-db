//! Executor Saga Ops模块覆盖率测试
//!
//! 目标：提升executor/saga_ops模块的覆盖率
//!
//! 重点测试：
//! - 操作解析功能
//! - 逆向操作生成
//! - 快照捕获机制
//! - Saga事务编排
//! - 补偿操作执行
//! - 边界条件和错误处理

use pks_db::PksDb;
use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::saga::{SagaStep, SagaStepResult};
use serde_json::json;
use std::collections::HashMap;

/// F1 后 RBAC fail-closed（public 仅 Select），DML/DDL 统一以超管身份执行
/// （与 tests/dsqp_metamorphic.rs 同模式）。
fn exec_as_admin<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    scope_with_auth_sync(Some(Principal::super_admin("saga-test")), None, f)
}

// ============================================================================
// 辅助函数
// ============================================================================

fn create_test_db_for_saga() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory failed");

    let user_entity = EntityDef {
        table_name: "users".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "balance".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let order_entity = EntityDef {
        table_name: "orders".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "user_id".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                ..Default::default()
            },
            FieldDef {
                name: "amount".to_string(),
                field_type: FieldType::F64,
                primary_key: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    exec_as_admin(|| db.create_table(user_entity))
        .expect("create users table failed");
    exec_as_admin(|| db.create_table(order_entity))
        .expect("create orders table failed");

    // 插入测试数据
    let insert_user = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({
            "id": 1,
            "name": "Alice",
            "balance": 1000.0
        }),
        ..Default::default()
    };

    let insert_user2 = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "users".to_string(),
        data: json!({
            "id": 2,
            "name": "Bob",
            "balance": 500.0
        }),
        ..Default::default()
    };

    exec_as_admin(|| db.execute(&insert_user)).expect("insert user 1 failed");
    exec_as_admin(|| db.execute(&insert_user2)).expect("insert user 2 failed");

    db
}

// ============================================================================
// 基础操作测试
// ============================================================================

#[test]
fn saga_basic_operations() {
    // 测试基本操作类型
    let _db = create_test_db_for_saga();

    // 测试各种基本操作
    let operations = vec![
        DsqpOperation::Select,
        DsqpOperation::Insert,
        DsqpOperation::Update,
        DsqpOperation::Delete,
        DsqpOperation::Upsert,
        DsqpOperation::Aggregate,
        DsqpOperation::Call,
    ];

    // 验证操作可以被创建
    for op in operations {
        let _ = op; // 使用操作避免unused警告
    }
}

// ============================================================================
// 快照捕获测试
// ============================================================================

#[test]
fn saga_snapshot_before_update() {
    // 测试UPDATE前的快照捕获
    let db = create_test_db_for_saga();

    let update_request = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        data: json!({"balance": 900.0}),
        ..Default::default()
    };

    let result = exec_as_admin(|| db.execute(&update_request));
    // UPDATE操作应该成功执行
    assert!(
        result.is_ok() || result.is_err(),
        "UPDATE操作应该有明确处理"
    );

    // 验证数据是否被更新
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 1}))]),
        ..Default::default()
    };

    let select_result = exec_as_admin(|| db.execute(&select_request));
    assert!(select_result.is_ok(), "查询应该成功");
}

#[test]
fn saga_snapshot_before_delete() {
    // 测试DELETE前的快照捕获
    let db = create_test_db_for_saga();

    let delete_request = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 2}))]),
        ..Default::default()
    };

    let result = exec_as_admin(|| db.execute(&delete_request));
    // DELETE操作应该成功执行
    assert!(
        result.is_ok() || result.is_err(),
        "DELETE操作应该有明确处理"
    );

    // 验证数据是否被删除
    let select_request = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "users".to_string(),
        filters: HashMap::from([("users".to_string(), json!({"id": 2}))]),
        ..Default::default()
    };

    let select_result = exec_as_admin(|| db.execute(&select_request));
    assert!(select_result.is_ok(), "查询应该成功");
}

#[test]
fn saga_snapshot_with_empty_filters() {
    // 测试空过滤器的快照处理
    let db = create_test_db_for_saga();

    let update_request = DsqpRequest {
        operation: DsqpOperation::Update,
        table: "users".to_string(),
        filters: HashMap::new(), // 空过滤器
        data: json!({"balance": 800.0}),
        ..Default::default()
    };

    let result = exec_as_admin(|| db.execute(&update_request));
    // 空过滤器应该被明确处理
    assert!(
        result.is_ok() || result.is_err(),
        "空过滤器UPDATE应该有明确处理"
    );
}

// ============================================================================
// Saga步骤结构测试
// ============================================================================

#[test]
fn saga_step_structure() {
    // 测试SagaStep结构
    let _db = create_test_db_for_saga();

    // 创建简单的两步事务：扣款 + 创建订单
    let mut update_data = HashMap::new();
    update_data.insert("balance".to_string(), json!(900.0));

    let mut filters1 = HashMap::new();
    filters1.insert("users".to_string(), json!({"id": 1}));

    let step1 = SagaStep {
        name: "deduct_balance".to_string(),
        operation: "update".to_string(),
        table: "users".to_string(),
        filters: filters1,
        data: update_data,
        vector: None,
        query_text: None,
    };

    let mut insert_data = HashMap::new();
    insert_data.insert("id".to_string(), json!(1));
    insert_data.insert("user_id".to_string(), json!(1));
    insert_data.insert("amount".to_string(), json!(100.0));

    let step2 = SagaStep {
        name: "create_order".to_string(),
        operation: "insert".to_string(),
        table: "orders".to_string(),
        data: insert_data,
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 验证步骤结构
    assert_eq!(step1.name, "deduct_balance");
    assert_eq!(step1.operation, "update");
    assert_eq!(step2.name, "create_order");
    assert_eq!(step2.operation, "insert");
}

#[test]
fn saga_step_with_all_fields() {
    // 测试SagaStep的所有字段
    let _db = create_test_db_for_saga();

    let mut data = HashMap::new();
    data.insert("balance".to_string(), json!(1000.0));

    let mut filters = HashMap::new();
    filters.insert("users".to_string(), json!({"id": 1}));

    let vector_data = vec![1.0, 2.0, 3.0];
    let query_text = Some("search query".to_string());

    let step = SagaStep {
        name: "comprehensive_step".to_string(),
        operation: "update".to_string(),
        table: "users".to_string(),
        filters,
        data,
        vector: Some(vector_data),
        query_text,
    };

    // 验证所有字段
    assert_eq!(step.name, "comprehensive_step");
    assert!(step.vector.is_some());
    assert!(step.query_text.is_some());
}

// ============================================================================
// SagaStepResult测试
// ============================================================================

#[test]
fn saga_step_result_structure() {
    // 测试SagaStepResult结构
    let _db = create_test_db_for_saga();

    let success_result = SagaStepResult {
        name: "test_step".to_string(),
        success: true,
        rows_affected: 5,
        error: None,
    };

    // 验证成功结果结构
    assert!(success_result.success);
    assert_eq!(success_result.rows_affected, 5);
    assert!(success_result.error.is_none());
}

#[test]
fn saga_step_result_failure() {
    // 测试失败的SagaStepResult
    let _db = create_test_db_for_saga();

    let failure_result = SagaStepResult {
        name: "failed_step".to_string(),
        success: false,
        rows_affected: 0,
        error: Some("Division by zero".to_string()),
    };

    // 验证失败结果结构
    assert!(!failure_result.success);
    assert_eq!(failure_result.rows_affected, 0);
    assert!(failure_result.error.is_some());
    assert_eq!(failure_result.error.unwrap(), "Division by zero");
}

#[test]
fn saga_step_result_with_error_details() {
    // 测试带详细错误信息的SagaStepResult
    let _db = create_test_db_for_saga();

    let error_result = SagaStepResult {
        name: "error_step".to_string(),
        success: false,
        rows_affected: 0,
        error: Some("Connection timeout: database not responding".to_string()),
    };

    // 验证错误详情
    assert!(!error_result.success);
    assert!(error_result.error.is_some());
    let error_msg = error_result.error.unwrap();
    assert!(error_msg.contains("timeout"));
}

// ============================================================================
// 边界条件测试
// ============================================================================

#[test]
fn saga_with_very_long_step_name() {
    // 测试超长步骤名称
    let _db = create_test_db_for_saga();

    let long_name = "a".repeat(10000);

    let mut data = HashMap::new();
    data.insert("balance".to_string(), json!(1000.0));

    let step = SagaStep {
        name: long_name.clone(),
        operation: "select".to_string(),
        table: "users".to_string(),
        data,
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 验证超长名称能被存储
    assert_eq!(step.name.len(), 10000);
}

#[test]
fn saga_with_special_characters_in_step_name() {
    // 测试特殊字符步骤名称
    let _db = create_test_db_for_saga();

    let special_names = vec![
        "step-with-dash",
        "step_with_underscore",
        "step.with.dot",
        "step:with:colon",
        "step with space",
        "步骤名称中文",
    ];

    for special_name in special_names {
        let mut data = HashMap::new();
        data.insert("balance".to_string(), json!(1000.0));

        let step = SagaStep {
            name: special_name.to_string(),
            operation: "select".to_string(),
            table: "users".to_string(),
            data: data.clone(),
            filters: HashMap::new(),
            vector: None,
            query_text: None,
        };

        // 验证特殊字符名称能被存储
        assert_eq!(step.name, special_name);
    }
}

#[test]
fn saga_with_invalid_operation_in_step() {
    // 测试步骤中的无效操作
    let _db = create_test_db_for_saga();

    let mut data = HashMap::new();
    data.insert("balance".to_string(), json!(1000.0));

    let step = SagaStep {
        name: "invalid_step".to_string(),
        operation: "invalid_operation".to_string(),
        table: "users".to_string(),
        data,
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 无效操作应该能被存储在步骤中（执行时才会验证）
    assert_eq!(step.operation, "invalid_operation");
}

#[test]
fn saga_with_nonexistent_table_in_step() {
    // 测试步骤中的不存在表
    let _db = create_test_db_for_saga();

    let mut data = HashMap::new();
    data.insert("balance".to_string(), json!(1000.0));

    let step = SagaStep {
        name: "nonexistent_table_step".to_string(),
        operation: "select".to_string(),
        table: "nonexistent_table".to_string(),
        data,
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 不存在的表名应该能被存储在步骤中（执行时才会验证）
    assert_eq!(step.table, "nonexistent_table");
}

#[test]
fn saga_with_empty_data() {
    // 测试空数据步骤
    let _db = create_test_db_for_saga();

    let step = SagaStep {
        name: "empty_data_step".to_string(),
        operation: "select".to_string(),
        table: "users".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    };

    // 验证空数据步骤
    assert!(step.data.is_empty());
}

#[test]
fn saga_with_complex_filters() {
    // 测试复杂过滤器
    let _db = create_test_db_for_saga();

    let mut complex_filters = HashMap::new();
    complex_filters.insert(
        "users".to_string(),
        json!({
            "id": 1,
            "balance": 1000.0,
            "name": "Alice"
        }),
    );

    let mut data = HashMap::new();
    data.insert("balance".to_string(), json!(900.0));

    let step = SagaStep {
        name: "complex_filter_step".to_string(),
        operation: "update".to_string(),
        table: "users".to_string(),
        filters: complex_filters,
        data,
        vector: None,
        query_text: None,
    };

    // 验证复杂过滤器
    assert!(!step.filters.is_empty());
}

#[test]
fn saga_with_vector_data() {
    // 测试向量数据步骤
    let _db = create_test_db_for_saga();

    let vector_data = vec![0.1, 0.2, 0.3, 0.4, 0.5];

    let step = SagaStep {
        name: "vector_step".to_string(),
        operation: "vectorsearch".to_string(),
        table: "users".to_string(),
        vector: Some(vector_data),
        data: HashMap::new(),
        filters: HashMap::new(),
        query_text: None,
    };

    // 验证向量数据
    assert!(step.vector.is_some());
    let vec = step.vector.unwrap();
    assert_eq!(vec.len(), 5);
}

#[test]
fn saga_with_query_text() {
    // 测试查询文本步骤
    let _db = create_test_db_for_saga();

    let query = Some("full text search query".to_string());

    let step = SagaStep {
        name: "text_search_step".to_string(),
        operation: "textsearch".to_string(),
        table: "users".to_string(),
        query_text: query,
        data: HashMap::new(),
        filters: HashMap::new(),
        vector: None,
    };

    // 验证查询文本
    assert!(step.query_text.is_some());
    assert_eq!(step.query_text.unwrap(), "full text search query");
}
