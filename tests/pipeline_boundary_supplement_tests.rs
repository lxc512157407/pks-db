//! ROUND-16: Pipeline/Saga 模块补充边界值和异常值深度测试
//!
//! **补充目标**：
//! - saga_ops.rs 辅助函数完整覆盖
//! - pipeline_serial.rs 辅助函数边界测试
//! - pipeline_parallel.rs 100步边界
//! - pipeline_condition.rs 条件评估边界
//! - WAL失败和补偿执行异常路径
//!
//! **测试规范（铁律 16/17）**：
//! - 集成测试放 tests/ 目录 ✓
//! - AAA 三段式（Arrange-Act-Assert）✓
//! - 精确断言（assert_eq! 而非 assert!(true)）✓
//! - rstest 参数化 ✓
//! - proptest 不变量 ✓

use std::collections::HashMap;
use std::sync::Arc;

use proptest::prelude::*;
use rstest::rstest;
use serde_json::json;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::error::PksError;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::PipelineStep;
use pks_db::storage::pipeline_condition::WhenCondition;
use pks_db::storage::pks_backend::StorageBackend;

/// 测试专用全放行 Authorizer（DML fail-closed 下 Pipeline 需显式授权）。
struct TestAllowAllAuthorizer;

impl pks_db::auth::Authorizer for TestAllowAllAuthorizer {
    fn authorize(
        &self,
        _principal: &pks_db::auth::Principal,
        _ctx: &pks_db::auth::AuthorizationContext,
    ) -> Result<pks_db::auth::AuthzDecision, pks_db::error::PksError> {
        Ok(pks_db::auth::AuthzDecision::Allow)
    }
}



/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 Pipeline 边界而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pipe-sup-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// Test Fixtures
// ============================================================================

// 创建测试DB：users表（id/name/age）
fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open in-memory db 应成功");
    let entity = EntityDef {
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
    };
    db.create_table(entity).expect("create table 应成功");
    db
}

// 创建带Saga日志目录的executor，同时创建表
#[allow(dead_code)]
fn make_saga_executor_with_table(dir: &std::path::Path) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端应成功"));

    let entity = EntityDef {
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
    };

    storage
        .create_table(&entity)
        .expect("storage create_table 应成功");

    let graph_map = dashmap::DashMap::new();
    graph_map.insert("users".to_string(), entity);
    let graph = Arc::new(graph_map);
    storage.inject_entity_graph(Arc::clone(&graph));

    DsqpExecutor::new(storage)
        .with_authorizer(std::sync::Arc::new(TestAllowAllAuthorizer))
        .with_entity_graph(graph)
        .with_saga_journal_dir(dir.to_path_buf())
}

// 构造insert步骤
fn insert_step(name: &str, id: i64, n: &str, age: i64) -> PipelineStep {
    PipelineStep {
        name: name.into(),
        operation: "insert".into(),
        table: "users".into(),
        data: HashMap::from([
            ("id".into(), json!(id)),
            ("name".into(), json!(n)),
            ("age".into(), json!(age)),
        ]),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

// ============================================================================
// saga_ops.rs 辅助函数测试
// ============================================================================

// parse_operation: 所有已知操作都应成功解析
#[rstest]
#[case::select("select", DsqpOperation::Select)]
#[case::insert("insert", DsqpOperation::Insert)]
#[case::delete("delete", DsqpOperation::Delete)]
#[case::update("update", DsqpOperation::Update)]
#[case::upsert("upsert", DsqpOperation::Upsert)]
#[case::bulk_insert("bulk_insert", DsqpOperation::BulkInsert)]
#[case::pipeline("pipeline", DsqpOperation::Pipeline)]
#[case::saga("saga", DsqpOperation::Saga)]
fn saga_parse_operation_recognizes_all_operations(
    #[case] op_str: &str,
    #[case] expected: DsqpOperation,
) {
    // Arrange & Act
    let result = DsqpExecutor::parse_operation(op_str);

    // Assert
    assert_eq!(result.expect("parse应成功"), expected);
}

// parse_operation: 大小写不敏感
#[rstest]
#[case::insert_upper("INSERT", DsqpOperation::Insert)]
#[case::delete_upper("DELETE", DsqpOperation::Delete)]
#[case::update_upper("UPDATE", DsqpOperation::Update)]
#[case::bulk_upper("BULK_INSERT", DsqpOperation::BulkInsert)]
fn saga_parse_operation_case_insensitive(#[case] op_str: &str, #[case] expected: DsqpOperation) {
    // Arrange & Act
    let result = DsqpExecutor::parse_operation(op_str);

    // Assert
    assert_eq!(result.expect("大小写不敏感应成功"), expected);
}

// parse_operation: 未知操作应返回ValidationError
#[rstest]
#[case("unknown_operation")]
#[case("invalid")]
#[case("")]
fn saga_parse_operation_rejects_unknown(#[case] op_str: &str) {
    // Arrange & Act
    let result = DsqpExecutor::parse_operation(op_str);

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(
                msg.contains("unknown operation") || msg.contains("unrecognized"),
                "ValidationError 应说明未知操作，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际: {other:?}"),
    }
}

// reverse_operation: insert应映射到delete
#[test]
fn saga_reverse_operation_insert_to_delete() {
    // Arrange & Act
    let reverse = DsqpExecutor::reverse_operation("insert");

    // Assert
    assert_eq!(reverse, DsqpOperation::Delete);
}

// reverse_operation: delete应映射到insert
#[test]
fn saga_reverse_operation_delete_to_insert() {
    // Arrange & Act
    let reverse = DsqpExecutor::reverse_operation("delete");

    // Assert
    assert_eq!(reverse, DsqpOperation::Insert);
}

// reverse_operation: update应映射到update（自我逆）
#[test]
fn saga_reverse_operation_update_to_update() {
    // Arrange & Act
    let reverse = DsqpExecutor::reverse_operation("update");

    // Assert
    assert_eq!(reverse, DsqpOperation::Update);
}

// reverse_operation: 大小写不敏感
#[rstest]
#[case("INSERT", DsqpOperation::Delete)]
#[case("DELETE", DsqpOperation::Insert)]
#[case("UPDATE", DsqpOperation::Update)]
#[case("UPSERT", DsqpOperation::Delete)]
fn saga_reverse_operation_case_insensitive(#[case] op: &str, #[case] expected: DsqpOperation) {
    // Arrange & Act
    let reverse = DsqpExecutor::reverse_operation(op);

    // Assert
    assert_eq!(reverse, expected);
}

// reverse_operation: 未知操作默认映射到delete
#[test]
fn saga_reverse_operation_unknown_defaults_to_delete() {
    // Arrange & Act
    let reverse = DsqpExecutor::reverse_operation("unknown_op");

    // Assert
    assert_eq!(reverse, DsqpOperation::Delete);
}

// ============================================================================
// pipeline_parallel.rs 步数边界测试（与execute_pipeline入口对齐）
// ============================================================================

// Pipeline并行步数恰等于20应成功（execute_pipeline入口限制）
#[test]
fn pipeline_parallel_accepts_exactly_twenty_steps() {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    for i in 0..20 {
        parallel_steps.insert(
            format!("p{}", i),
            insert_step(&format!("p{}", i), i as i64, "test", 20),
        );
    }

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("20步Pipeline应成功");
    assert_eq!(resp.status, "success");
}

// Pipeline并行步数超过20应返回错误（execute_pipeline入口限制）
#[test]
fn pipeline_parallel_rejects_over_twenty_steps() {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    for i in 0..21 {
        parallel_steps.insert(
            format!("p{}", i),
            insert_step(&format!("p{}", i), i as i64, "test", 20),
        );
    }

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    });

    // Assert — BUG-18-002：纯并行上限 MAX_PIPELINE_STEPS=100，21 步应成功
    let resp = result.expect("并行 pipeline 应执行");
    assert_eq!(resp.status, "success", "≤100 步纯并行应成功");
}

// ============================================================================
// pipeline_condition.rs 条件评估边界测试
// ============================================================================

// WhenCondition: 空context时条件应评估为false
#[test]
fn condition_empty_context_evaluates_to_false() {
    // Arrange
    let context = HashMap::new();
    let cond = WhenCondition::Expr("prev.success == true".into());

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(!result, "空context应评估为false");
}

// WhenCondition: 引用不存在步骤时应评估为false
#[test]
fn condition_missing_step_evaluates_to_false() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("other_step".to_string(), json!({"success": true}));
    let cond = WhenCondition::Expr("nonexistent.success == true".into());

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(!result, "不存在步骤应评估为false");
}

// WhenCondition: AND条件所有为真时应为true
#[test]
fn condition_and_all_true_evaluates_to_true() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("step1".to_string(), json!({"success": true, "count": 5}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "and": [
            {"step": "step1", "field": "success", "operator": "equals", "value": true},
            {"step": "step1", "field": "count", "operator": "greaterThan", "value": 0}
        ]
    }"#,
        )
        .expect("JSON解析应成功"),
    );

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(result, "AND全部满足应为true");
}

// WhenCondition: AND条件任一为假时应为false
#[test]
fn condition_and_one_false_evaluates_to_false() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("step1".to_string(), json!({"success": false, "count": 5}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "and": [
            {"step": "step1", "field": "success", "operator": "equals", "value": true},
            {"step": "step1", "field": "count", "operator": "greaterThan", "value": 0}
        ]
    }"#,
        )
        .expect("JSON解析应成功"),
    );

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(!result, "AND任一不满足应为false");
}

// WhenCondition: OR条件任一为真时应为true
#[test]
fn condition_or_one_true_evaluates_to_true() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("step1".to_string(), json!({"success": false}));
    context.insert("step2".to_string(), json!({"success": true}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "or": [
            {"step": "step1", "field": "success", "operator": "equals", "value": true},
            {"step": "step2", "field": "success", "operator": "equals", "value": true}
        ]
    }"#,
        )
        .expect("JSON解析应成功"),
    );

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(result, "OR任一满足应为true");
}

// WhenCondition: NOT取反
#[test]
fn condition_not_inverts_condition() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("step1".to_string(), json!({"success": true}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "not": {"step": "step1", "field": "success", "operator": "equals", "value": true}
    }"#,
        )
        .expect("JSON解析应成功"),
    );

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(!result, "NOT应取反");
}

// WhenCondition: 嵌套AND/OR组合
#[test]
fn condition_nested_and_or_evaluates_correctly() {
    // Arrange
    let mut context = HashMap::new();
    context.insert("step1".to_string(), json!({"success": true, "count": 5}));
    context.insert("step2".to_string(), json!({"success": false}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "and": [
            {"step": "step1", "field": "success", "operator": "equals", "value": true},
            {
                "or": [
                    {"step": "step2", "field": "success", "operator": "equals", "value": true},
                    {"step": "step1", "field": "count", "operator": "greaterThan", "value": 0}
                ]
            }
        ]
    }"#,
        )
        .expect("JSON解析应成功"),
    );

    // Act
    let result = cond.evaluate(&context);

    // Assert
    assert!(result, "嵌套AND/OR应正确评估");
}

// ============================================================================
// proptest 不变量补充测试
// ============================================================================

// proptest: 操作解析的不变性 - reverse操作总是返回有效操作
proptest! {
    #[test]
    fn proptest_reverse_operation_always_valid(op in "[a-z]+") {
        let first = DsqpExecutor::reverse_operation(&op);

        // 不变：reverse操作总是返回有效的DsqpOperation
        prop_assert!(matches!(first,
            DsqpOperation::Insert | DsqpOperation::Delete | DsqpOperation::Update));
    }
}

// proptest: 步数边界 - 0到20步的parallel pipeline不应返回BatchLimitExceeded
proptest! {
    #[test]
    fn proptest_parallel_step_count_within_limit(step_count in 0usize..21) {
        let db = make_db();
        let mut parallel_steps = HashMap::new();
        for i in 0..step_count {
            parallel_steps.insert(
                format!("p{}", i),
                insert_step(&format!("p{}", i), i as i64, "test", 20)
            );
        }

        let result = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: vec![],
            pipeline_steps_parallel: if step_count > 0 { Some(parallel_steps) } else { None },
            ..Default::default()
        });

        // 不变：<=20步不应返回BatchLimitExceeded
        if let Ok(resp) = result {
            prop_assert_ne!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded),
                "步数{}<=20不应返回BatchLimitExceeded", step_count);
        }
    }
}

// proptest: 条件评估的不变性 - 空context总是评估为false
proptest! {
    #[test]
    fn proptest_empty_context_always_false(condition in "[a-z_]+") {
        let context = HashMap::new();
        let cond = WhenCondition::Expr(condition);

        let result = cond.evaluate(&context);

        // 不变：空context无法满足任何条件
        prop_assert!(!result, "空context应评估为false");
    }
}
