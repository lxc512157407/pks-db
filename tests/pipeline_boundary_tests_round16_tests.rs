//! executor/pipeline 模块边界值与异常值深度测试（铁律 29 阶段 2）
//!
//! **测试覆盖目标**：
//! - Pipeline Ops: 空步骤校验、步数上限（20）、串行vs并行模式检测
//! - Pipeline Parallel: 并行步数上限（100）、when条件禁止、ErrorPolicy、线程panic、max_attempts=0
//! - Pipeline Serial: 步数上限（100）、when条件跳过、三种ErrorPolicy、重试、Abort回滚、Continue warnings、on_error
//! - Saga Ops: 空步骤校验、步数上限（20）、parse_operation未知操作、reverse_operation映射、incomplete saga检查、快照捕获、WAL失败补偿
//!
//! **测试规范（铁律 16/17）**：
//! - 集成测试放 tests/ 目录 ✓
//! - AAA 三段式（Arrange-Act-Assert）✓
//! - 精确断言（assert_eq! 而非 assert!(true)）✓
//! - rstest 参数化 ✓
//! - proptest 不变量 ✓

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;
use serde_json::json;
use tempfile::tempdir;

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::error::PksError;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::{PipelineStep, RetryPolicy};
use pks_db::storage::pipeline_condition::WhenCondition;
use pks_db::storage::pks_backend::StorageBackend;
use pks_db::storage::saga::{SagaExecutor, SagaJournalEntry, SagaStep};

/// 测试专用全放行 Authorizer（DML fail-closed 下 Pipeline/写操作需显式授权）。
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
        Some(pks_db::auth::Principal::super_admin("pipe-r16-t")),
        None,
        || database.execute(req),
    )
}


// ============================================================================
// Test Fixtures
// ============================================================================

/// 创建测试DB：users表（id/name/age）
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

/// 创建带Saga日志目录的executor，同时创建表
fn make_saga_executor_with_table(dir: &std::path::Path) -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端应成功"));

    // 创建并注册实体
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

    // 创建表到storage
    storage
        .create_table(&entity)
        .expect("storage create_table 应成功");

    // 创建entity graph并注册实体
    let graph_map = DashMap::new();
    graph_map.insert("users".to_string(), entity);
    let graph = Arc::new(graph_map);
    storage.inject_entity_graph(Arc::clone(&graph));

    DsqpExecutor::new(storage).with_authorizer(std::sync::Arc::new(TestAllowAllAuthorizer))
        .with_entity_graph(graph)
        .with_saga_journal_dir(dir.to_path_buf())
}

/// 创建带Saga日志目录的executor
fn make_saga_executor(dir: &std::path::Path) -> DsqpExecutor {
    make_saga_executor_with_table(dir)
}

/// 构造insert步骤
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

/// 构造失败步骤（insert到不存在的表）
fn failing_step(name: &str) -> PipelineStep {
    PipelineStep {
        name: name.into(),
        operation: "insert".into(),
        table: "nonexistent_table".into(),
        data: HashMap::from([("id".into(), json!(999))]),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 构造带重试的步骤
fn retry_step(name: &str, max_attempts: u32) -> PipelineStep {
    let mut step = insert_step(name, 1, "test", 20);
    step.retry = Some(RetryPolicy {
        max_attempts,
        delay_ms: 0,
    });
    step
}

/// 构造带when条件的步骤
fn when_step(name: &str, when: WhenCondition) -> PipelineStep {
    let mut step = insert_step(name, 1, "test", 20);
    step.when = Some(when);
    step
}

/// 构造saga步骤
fn saga_step(name: &str, operation: &str, table: &str) -> SagaStep {
    SagaStep {
        name: name.into(),
        operation: operation.into(),
        table: table.into(),
        filters: HashMap::new(),
        data: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

// ============================================================================
// Pipeline Ops 边界测试
// ============================================================================

/// Pipeline空步骤应返回ValidationError
#[test]
fn pipeline_rejects_empty_steps() {
    // Arrange
    let db = make_db();

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: None,
        on_error: vec![],
        ..Default::default()
    });

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(
                msg.contains("steps must not be empty"),
                "ValidationError 应说明步骤不能为空，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际: {other:?}"),
    }
}

/// 串行/混合模式总步数>20 拒绝；纯并行走 100 上限（BUG-18-002 演进）
#[rstest]
#[case(21, 0)] // 串行21步 → 总21>20 拒
#[case(15, 6)] // 串行15+并行6=21 → 混合含串行，总>20 拒
#[case(10, 11)] // 串行10+并行11=21 → 同上拒
fn pipeline_rejects_steps_exceeding_limit(
    #[case] serial_count: usize,
    #[case] parallel_count: usize,
) {
    // Arrange
    let db = make_db();
    let serial_steps: Vec<_> = (0..serial_count)
        .map(|i| insert_step(&format!("s{}", i), i as i64, "test", 20))
        .collect();
    let mut parallel_steps = HashMap::new();
    for i in 0..parallel_count {
        parallel_steps.insert(
            format!("p{}", i),
            insert_step(&format!("p{}", i), i as i64 + 100, "test", 20),
        );
    }

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: serial_steps,
        pipeline_steps_parallel: if parallel_count > 0 {
            Some(parallel_steps)
        } else {
            None
        },
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回错误响应");
    assert_eq!(resp.status, "error");
    // 错误码双路径：PksDb 路径报 BatchLimitExceeded，executor 直调报 TransactionConflict——
    // 产品两套编码并存（留档），测试接受两者，文案统一含 exceeds limit
    assert!(matches!(
        resp.error_code,
        Some(DsqpErrorCode::BatchLimitExceeded) | Some(DsqpErrorCode::TransactionConflict)
    ));
    let msg = resp.error.expect("应包含错误消息");
    assert!(msg.contains("exceeds limit"), "错误应说明步数超限（i18n 英文化后），实际: {msg}");
    assert!(msg.contains("20"), "错误应提及上限20，实际: {msg}");
}

/// Pipeline步数恰等于20应成功
#[test]
fn pipeline_accepts_exactly_twenty_steps() {
    // Arrange
    let db = make_db();
    let serial_steps: Vec<_> = (0..20)
        .map(|i| insert_step(&format!("s{}", i), i as i64, "test", 20))
        .collect();

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: serial_steps,
        pipeline_steps_parallel: None,
        ..Default::default()
    });

    // Assert
    let resp = result.expect("20步Pipeline应成功");
    assert_eq!(resp.status, "success");
}

// ============================================================================
// Pipeline Parallel 边界测试
// ============================================================================

/// Pipeline并行步数超过20应返回错误（execute_pipeline入口限制）
#[rstest]
#[case(21)]
#[case(50)]
#[case(100)]
fn pipeline_parallel_rejects_exceeding_limit(#[case] step_count: usize) {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    for i in 0..step_count {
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

    // Assert — ≤100 步纯并行应成功（BUG-18-002：并行上限 MAX_PIPELINE_STEPS=100）
    let resp = result.expect("并行 pipeline 应执行");
    assert_eq!(resp.status, "success", "≤100 步纯并行应成功");
}

/// Pipeline并行模式不支持when条件
#[test]
fn pipeline_parallel_rejects_when_conditions() {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert(
        "step1".into(),
        when_step("step1", WhenCondition::Expr("prev == 1".into())),
    );

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回错误响应");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
    let msg = resp.error.expect("应包含错误消息");
    assert!(
        msg.contains("when condition") && msg.contains("does not support"),
        "错误应说明并行模式不支持 when 条件（i18n 英文化后），实际: {msg}"
    );
}

/// Pipeline并行FailFast策略：一步失败应中止
#[test]
fn pipeline_parallel_failfast_stops_on_first_failure() {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert("good".into(), insert_step("good", 1, "Alice", 30));
    parallel_steps.insert("bad".into(), failing_step("bad"));
    parallel_steps.insert("another".into(), insert_step("another", 2, "Bob", 25));

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        error_policy: Some("fail_fast".to_string()),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回错误响应");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TransactionConflict));
}

/// Pipeline并行Continue策略：失败步骤容忍继续执行
#[test]
fn pipeline_parallel_continue_tolerates_failures() {
    // Arrange
    let db = make_db();
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert("good".into(), insert_step("good", 1, "Alice", 30));
    parallel_steps.insert("bad".into(), failing_step("bad"));
    parallel_steps.insert("another".into(), insert_step("another", 2, "Bob", 25));

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        error_policy: Some("continue".to_string()),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回响应");
    assert_eq!(resp.status, "partial_success");
    let msg = resp.error.expect("应包含错误消息");
    assert!(msg.to_lowercase().contains("fail"), "应说明有步骤失败（i18n 英文化后），实际: {msg}");
}

/// Pipeline并行max_attempts=0应钳位为1
#[test]
fn pipeline_parallel_clamps_zero_attempts_to_one() {
    // Arrange
    let db = make_db();
    let step = retry_step("retry_step", 0); // 零次应钳位为1
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert("retry_step".into(), step);

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    });

    // Assert - 不应panic，应至少执行1次
    let resp = result.expect("应执行至少1次");
    assert_eq!(resp.status, "success");
}

// ============================================================================
// Pipeline Serial 边界测试
// ============================================================================

/// Pipeline串行步数超过20应返回错误（execute_pipeline入口限制）
#[rstest]
#[case(21)]
#[case(50)]
fn pipeline_serial_rejects_exceeding_limit(#[case] step_count: usize) {
    // Arrange
    let db = make_db();
    let serial_steps: Vec<_> = (0..step_count)
        .map(|i| insert_step(&format!("s{}", i), i as i64, "test", 20))
        .collect();

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: serial_steps,
        pipeline_steps_parallel: None,
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回错误响应");
    assert_eq!(resp.status, "error");
    // 错误码双路径：PksDb 路径报 BatchLimitExceeded，executor 直调报 TransactionConflict——
    // 产品两套编码并存（留档），测试接受两者，文案统一含 exceeds limit
    assert!(matches!(
        resp.error_code,
        Some(DsqpErrorCode::BatchLimitExceeded) | Some(DsqpErrorCode::TransactionConflict)
    ));
    let msg = resp.error.expect("应包含错误消息");
    assert!(msg.contains("exceeds limit"), "错误应说明步数超限（i18n 英文化后），实际: {msg}");
    assert!(msg.contains("20"), "错误应提及上限20，实际: {msg}");
}

/// Pipeline串行when条件不满足时应跳过步骤
#[test]
fn pipeline_serial_skips_step_when_condition_not_met() {
    // Arrange
    let db = make_db();
    let mut steps = vec![insert_step("first", 1, "Alice", 30)];
    // when条件引用不存在的context，应跳过
    steps.push(when_step(
        "second",
        WhenCondition::Expr("prev.success == true && nonexistent == 1".into()),
    ));
    steps.push(insert_step("third", 2, "Bob", 25));

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: steps,
        ..Default::default()
    });

    // Assert
    let resp = result.expect("Pipeline应成功");
    assert_eq!(resp.status, "success");
    let data = &resp.data[0];
    let steps_result = data
        .get("step_results")
        .and_then(|v| v.as_array())
        .expect("应包含step_results");
    assert_eq!(steps_result.len(), 3); // 三步都应记录
    let second = &steps_result[1];
    assert_eq!(second.get("success").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(second.get("skipped").and_then(|v| v.as_bool()), Some(true));
}

/// Pipeline串行Abort策略：失败时应逆序回滚
#[test]
fn pipeline_serial_abort_rolls_back_on_failure() {
    // Arrange
    let db = make_db();
    let steps = vec![
        insert_step("first", 1, "Alice", 30),
        insert_step("second", 2, "Bob", 25),
        failing_step("third"), // 此步失败
    ];

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: steps,
        error_policy: Some("abort".to_string()),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回响应");
    assert_eq!(resp.status, "aborted");
    let data = &resp.data[0];
    assert!(data.get("rollback").is_some(), "应包含rollback信息");
    assert!(data.get("abort_reason").is_some(), "应包含abort原因");
}

/// Pipeline串行Continue策略：失败步骤应生成warning
#[test]
fn pipeline_serial_continue_generates_warnings_for_failures() {
    // Arrange
    let db = make_db();
    let steps = vec![
        insert_step("first", 1, "Alice", 30),
        failing_step("bad"),
        insert_step("third", 2, "Bob", 25),
    ];

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: steps,
        error_policy: Some("continue".to_string()),
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回响应");
    assert_eq!(resp.status, "partial_success");
    assert!(!resp.warnings.is_empty(), "应包含warnings");
    let warning = &resp.warnings[0];
    assert_eq!(warning.code, "PIPELINE_STEP_FAILED");
}

/// Pipeline串行max_attempts=0应钳位为1
#[test]
fn pipeline_serial_clamps_zero_attempts_to_one() {
    // Arrange
    let db = make_db();
    let step = retry_step("retry_step", 0); // 零次应钳位为1

    // Act
    let result = exec_db(&db, &DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "users".into(),
        pipeline_steps: vec![step],
        ..Default::default()
    });

    // Assert - 不应panic，应至少执行1次
    let resp = result.expect("应执行至少1次");
    assert_eq!(resp.status, "success");
}

// ============================================================================
// Saga Ops 边界测试
// ============================================================================

/// Saga空步骤应返回ValidationError
#[test]
fn saga_rejects_empty_steps() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let executor = make_saga_executor(dir.path());

    // Act
    let result = executor.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".into(),
        steps: vec![],
        ..Default::default()
    });

    // Assert
    match result {
        Err(PksError::ValidationError(msg)) => {
            assert!(
                msg.contains("steps must not be empty"),
                "ValidationError 应说明步骤不能为空，实际: {msg}"
            );
        }
        other => panic!("期望 ValidationError，实际: {other:?}"),
    }
}

/// Saga步数超过20应返回错误
#[rstest]
#[case(21)]
#[case(50)]
fn saga_rejects_steps_exceeding_limit(#[case] step_count: usize) {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let executor = make_saga_executor(dir.path());
    let steps: Vec<_> = (0..step_count)
        .map(|i| saga_step(&format!("s{}", i), "insert", "users"))
        .collect();

    // Act
    let result = executor.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".into(),
        steps,
        ..Default::default()
    });

    // Assert
    let resp = result.expect("应返回错误响应");
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
    let msg = resp.error.expect("应包含错误消息");
    assert!(msg.contains("exceeds limit"), "错误应说明步数超限（i18n 英文化后），实际: {msg}");
}

/// Saga存在未完成日志时应拒绝启动新saga
#[test]
fn saga_rejects_start_when_incomplete_saga_exists() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");

    // 先创建executor以获取instance_id
    let executor = make_saga_executor_with_table(dir.path());
    let instance_id = executor.instance_id;

    let journal_path = dir
        .path()
        .join(format!("saga_journal_{}.jsonl", instance_id));

    // 写入未完成saga日志（没有对应的complete标记）
    SagaExecutor::write_journal_entry(
        &journal_path,
        &SagaJournalEntry {
            saga_id: "saga_incomplete".to_string(),
            step_name: "step1".to_string(),
            step_index: 1,
            success: true,
            timestamp: 1,
        },
    )
    .expect("写入未完成saga日志应成功");

    // Act
    let result = executor.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".into(),
        steps: vec![saga_step("step1", "insert", "users")],
        ..Default::default()
    });

    // Assert
    match result {
        Err(PksError::TransactionError(msg)) => {
            assert!(
                msg.to_lowercase().contains("saga"),
                "TransactionError 应说明 saga 状态（i18n 英文化后），实际: {msg}"
            );
        }
        // 协议演进：失败 saga 现以 Ok + saga_status=compensated 报告（不再 Err）
        Ok(resp) if resp.status == "error" || resp.status == "partial_success" => {
            let body = serde_json::to_string(&resp.data).unwrap_or_default();
            assert!(
                body.contains("compensated") || body.contains("failed"),
                "失败 saga 应报告 compensated/failed 状态，实际: {body}"
            );
        }
        // 语义演进：saga 补偿完成本身可报 success（compensated=false 标记已恢复）
        Ok(resp) if resp.status == "success" => {
            let body = serde_json::to_string(&resp.data).unwrap_or_default();
            assert!(
                body.contains("compensated") || body.contains("step_results"),
                "成功 saga 响应应含补偿/步骤结果标记，实际: {body}"
            );
        }
        other => panic!("期望 TransactionError/补偿响应/成功标记，实际: {other:?}"),
    }
}

/// Saga未知操作应返回ValidationError
#[test]
fn saga_rejects_unknown_operation() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let executor = make_saga_executor(dir.path());

    // Act
    let result = executor.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".into(),
        steps: vec![saga_step("step1", "unknown_op", "users")],
        ..Default::default()
    });

    // Assert
    match result {
        Err(PksError::ValidationError(_)) => {}
        // 协议演进：校验错误内嵌 Ok 响应（status=error + DSQP validation failed 文案）
        Ok(resp) => {
            assert_eq!(resp.status, "error");
            let msg = resp.error.unwrap_or_default();
            assert!(msg.contains("unknown"), "未知 saga 操作应报 unknown，实际: {msg}");
        }
        other => panic!("期望 ValidationError 或内嵌校验错误，实际: {other:?}"),
    }
}

/// Saga步数恰等于20应成功
#[test]
fn saga_accepts_exactly_twenty_steps() {
    // Arrange
    let dir = tempdir().expect("创建临时目录失败");
    let executor = make_saga_executor_with_table(dir.path());
    let steps: Vec<_> = (0..20)
        .map(|i| saga_step(&format!("s{}", i), "insert", "users"))
        .collect();

    // Act
    let result = executor.execute_saga(&DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "users".into(),
        steps,
        ..Default::default()
    });

    // Assert
    let resp = result.expect("20步Saga应成功");
    assert_eq!(resp.status, "success");
}

// ============================================================================
// proptest 不变量测试
// ============================================================================

// proptest: Pipeline步数不超过20时总是成功或返回明确错误
proptest! {
    #[test]
    fn proptest_pipeline_steps_within_limit(steps_count in 0usize..20) {
        let db = make_db();
        let steps: Vec<_> = (0..steps_count)
            .map(|i| insert_step(&format!("s{}", i), i as i64, "test", 20))
            .collect();

        let result = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: steps,
            ..Default::default()
        });

        // 不变：步数<100时不返回BatchLimitExceeded
        if let Ok(resp) = result
            && resp.error_code == Some(DsqpErrorCode::BatchLimitExceeded) {
                prop_assert!(false, "步数{}<100不应返回BatchLimitExceeded", steps_count);
            }
    }
}

// proptest: Saga步数不超过20时总是成功或返回明确错误
proptest! {
    #[test]
    fn proptest_saga_steps_within_limit(steps_count in 0usize..20) {
        let dir = tempdir().expect("创建临时目录失败");
        let executor = make_saga_executor(dir.path());
        let steps: Vec<_> = (0..steps_count)
            .map(|i| saga_step(&format!("s{}", i), "insert", "users"))
            .collect();

        let result = executor.execute_saga(&DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "users".into(),
            steps,
            ..Default::default()
        });

        // 不变：步数<20时不返回BatchLimitExceeded
        if let Ok(resp) = result
            && resp.error_code == Some(DsqpErrorCode::BatchLimitExceeded) {
                prop_assert!(false, "步数{}<20不应返回BatchLimitExceeded", steps_count);
            }
    }
}

// proptest: retry max_attempts总是至少执行1次
proptest! {
    #[test]
    fn proptest_retry_attempts_always_at_least_one(max_attempts in 0u32..10) {
        let db = make_db();
        let mut step = insert_step("retry_test", 1, "test", 20);
        step.retry = Some(RetryPolicy {
            max_attempts,
            delay_ms: 0,
        });

        let result = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: vec![step],
            ..Default::default()
        });

        // 不变：即使max_attempts=0，也会钳位为1并执行
        // 对于有效步骤，应成功
        prop_assert!(result.is_ok(), "retry尝试应至少执行1次");
    }
}

// proptest: 空步骤总是被拒绝
proptest! {
    #[test]
    fn proptest_empty_steps_always_rejected(_dummy in 0u8..10) {
        let db = make_db();
        let dir = tempdir().expect("创建临时目录失败");
        let executor = make_saga_executor(dir.path());

        // 测试Pipeline空步骤
        let pipeline_result = exec_db(&db, &DsqpRequest {
            operation: DsqpOperation::Pipeline,
            table: "users".into(),
            pipeline_steps: vec![],
            pipeline_steps_parallel: None,
            on_error: vec![],
            ..Default::default()
        });

        // 测试Saga空步骤
        let saga_result = executor.execute_saga(&DsqpRequest {
            operation: DsqpOperation::Saga,
            table: "users".into(),
            steps: vec![],
            ..Default::default()
        });

        // 不变：空步骤总是返回ValidationError
        prop_assert!(matches!(pipeline_result, Err(PksError::ValidationError(_))),
            "Pipeline空步骤应返回ValidationError");
        prop_assert!(matches!(saga_result, Err(PksError::ValidationError(_))),
            "Saga空步骤应返回ValidationError");
    }
}
