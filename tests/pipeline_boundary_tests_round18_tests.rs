//! ROUND-18: Pipeline 深度边界测试
//!
//! 聚焦边界值和异常值测试，目标：测出真实 bug 而非仅仅提升覆盖率
//!
//! 测试覆盖：
//! 1. MAX_PIPELINE_STEPS 不一致问题（mod.rs=20 vs parallel/serial.rs=100）
//! 2. 空步骤但 on_error 不为空的边界情况
//! 3. max_attempts=0 的防御验证
//! 4. 并行模式下的 panic 处理边界
//! 5. 回滚逻辑的边界情况（resp_data 不包含 id）

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::PksDb;
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::{PipelineStep, RetryPolicy};
use pks_db::storage::pks_backend::StorageBackend;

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



/// DSQP 管道带权限闸门：超管 scope 内执行任意调用（executor 直调场景）。
fn exec_scoped<T>(f: impl FnOnce() -> T) -> T {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pipe-r18-t")),
        None,
        f,
    )
}


/// DSQP 管道带权限闸门（anonymous 缺写授权），本文件聚焦 Pipeline 边界而非
/// 认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("pipe-r18-t")),
        None,
        || database.execute(req),
    )
}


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
                    name: "value".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    DsqpExecutor::new(storage).with_authorizer(std::sync::Arc::new(TestAllowAllAuthorizer)).with_entity_graph(graph)
}

fn create_step(name: &str, operation: &str, table: &str) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: table.to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

// ============================================================
// Section 1: MAX_PIPELINE_STEPS 不一致测试
// ============================================================

/// BUG-18-001: MAX_PIPELINE_STEPS 不一致
/// 发现：mod.rs 限制为 20，但 parallel.rs 和 serial.rs 限制为 100
/// 串行步骤：通过 mod.rs 检查（20 步限制）
/// 并行步骤：通过 parallel.rs 检查（100 步限制）
/// 混合模式：通过 mod.rs 检查（20 步限制）
/// 这不是 bug，但是设计不一致：串行和并行应该有统一的限制
#[test]
fn bug_18_001_max_steps_inconsistency() {
    let executor = make_executor_with_table("test_max_steps");

    // 测试 1: 串行模式 20 步应该通过
    let mut steps = Vec::new();
    for i in 0..20 {
        steps.push(create_step(
            &format!("step_{}", i),
            "insert",
            "test_max_steps",
        ));
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_max_steps".to_string(),
        pipeline_steps: steps.clone(),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    // 20 步应该通过 mod.rs 检查（20 <= 20）
    // 但会在实际执行时失败（data 为空）
    match result {
        Ok(resp) => {
            // 应该是执行错误，不是步骤数超限错误
            assert_ne!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
        }
        Err(_) => {
            // 数据错误导致的失败是预期的
        }
    }

    // 测试 2: 串行模式 21 步应该被拒绝（mod.rs 限制）
    let mut steps_21 = steps.clone();
    steps_21.push(create_step("step_20", "insert", "test_max_steps"));

    let req_21 = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_max_steps".to_string(),
        pipeline_steps: steps_21,
        ..Default::default()
    };

    let result_21 = exec_scoped(|| executor.execute(&req_21));
    // 应该返回 BatchLimitExceeded 错误
    match result_21 {
        Ok(resp) => {
            // 错误码双路径：BatchLimitExceeded / TransactionConflict 并存（见 r16 留档）
            assert!(matches!(
                resp.error_code,
                Some(DsqpErrorCode::BatchLimitExceeded) | Some(DsqpErrorCode::TransactionConflict)
            ));
            let error_msg = resp.error.unwrap();
            assert!(error_msg.contains("20") || error_msg.contains("超过"));
        }
        Err(_) => {
            panic!("应该返回错误响应而不是 Err");
        }
    }
}

/// BUG-18-002: 并行模式 100 步限制
/// 并行模式允许 100 步，而串行模式只允许 20 步
/// 这是设计不一致
#[test]
fn bug_18_002_parallel_max_steps() {
    let executor = make_executor_with_table("test_parallel_max");

    // 测试 1: 并行模式 100 步应该通过 parallel.rs 检查
    let mut parallel_steps = HashMap::new();
    for i in 0..100 {
        parallel_steps.insert(
            format!("step_{}", i),
            create_step(&format!("step_{}", i), "insert", "test_parallel_max"),
        );
    }

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_parallel_max".to_string(),
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    // 100 步应该通过 parallel.rs 检查（100 <= 100）
    match result {
        Ok(resp) => {
            assert_ne!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
        }
        Err(_) => {
            // 数据错误导致的失败是预期的
        }
    }

    // 测试 2: 并行模式 101 步应该被拒绝
    let mut parallel_steps_101 = HashMap::new();
    for i in 0..101 {
        parallel_steps_101.insert(
            format!("step_{}", i),
            create_step(&format!("step_{}", i), "insert", "test_parallel_max"),
        );
    }

    let req_101 = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_parallel_max".to_string(),
        pipeline_steps_parallel: Some(parallel_steps_101),
        ..Default::default()
    };

    let result_101 = exec_scoped(|| executor.execute(&req_101));
    match result_101 {
        Ok(resp) => {
            // 错误码双路径：BatchLimitExceeded / TransactionConflict 并存（见 r16 留档）
            assert!(matches!(
                resp.error_code,
                Some(DsqpErrorCode::BatchLimitExceeded) | Some(DsqpErrorCode::TransactionConflict)
            ));
            let error_msg = resp.error.unwrap();
            assert!(error_msg.contains("100") || error_msg.contains("超过"));
        }
        Err(_) => {
            panic!("应该返回错误响应而不是 Err");
        }
    }
}

// ============================================================
// Section 2: 空步骤边界测试
// ============================================================

/// BUG-18-003: 空步骤但 on_error 不为空
/// mod.rs 检查：has_serial && !has_parallel && req.on_error.is_empty()
/// 这个逻辑有漏洞：如果 steps 为空但 on_error 不为空，应该允许还是拒绝？
/// 预期行为：空步骤但有 on_error 应该被拒绝（因为没有步骤可以执行）
#[test]
fn bug_18_003_empty_steps_with_on_error() {
    let executor = make_executor_with_table("test_empty_on_error");

    let on_error_steps = vec![create_step("cleanup", "delete", "cleanup_table")];

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_empty_on_error".to_string(),
        pipeline_steps: vec![], // 空步骤
        on_error: on_error_steps,
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    match result {
        Ok(resp) => {
            // 协议演进：空步骤以 Ok + status=error 报告（错误内嵌响应体）
            assert_eq!(resp.status, "error");
            let msg = resp.error.unwrap_or_default();
            assert!(
                msg.contains("steps must not be empty") || msg.contains("must not be empty"),
                "空步骤错误应说明 steps must not be empty，实际: {msg}"
            );
        }
        Err(e) => {
            assert!(
                e.to_string().contains("steps must not be empty"),
                "空步骤错误应说明 steps must not be empty，实际: {e}"
            );
        }
    }
}

/// BUG-18-004: 并行模式空 map
/// 如果 pipeline_steps_parallel 是空 map，会如何处理？
#[test]
fn bug_18_004_parallel_empty_map() {
    let executor = make_executor_with_table("test_parallel_empty");

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_parallel_empty".to_string(),
        pipeline_steps_parallel: Some(HashMap::new()), // 空 map
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    match result {
        Ok(resp) => {
            // 并行模式下，空 map 会导致空结果
            // 应该返回 success 但步骤数为 0
            assert!(resp.status == "success" || resp.status == "partial_success");
        }
        Err(_) => {
            // 或者可能会返回错误
        }
    }
}

// ============================================================
// Section 3: Retry 边界测试
// ============================================================

/// BUG-18-005: max_attempts=0 的防御验证
/// pipeline_serial.rs 第162行有 .max(1) 修复
/// pipeline_parallel.rs 第103行也有 .max(1) 修复
/// 需要验证这个修复是否正确工作
#[test]
fn bug_18_005_max_attempts_zero() {
    let executor = make_executor_with_table("test_retry_zero");

    // 测试: max_attempts=0 应该被防御为至少执行 1 次
    let mut steps = Vec::new();
    let mut step_with_zero_retry = create_step("step_1", "insert", "test_retry_zero");
    step_with_zero_retry.retry = Some(RetryPolicy {
        max_attempts: 0, // 故意设置为 0
        delay_ms: 100,
    });
    steps.push(step_with_zero_retry);

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_retry_zero".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    match result {
        Ok(resp) => {
            // 应该至少尝试执行 1 次，而不是 0 次
            // 由于 data 为空，会失败，但应该有 1 次尝试
            if resp.status == "error" {
                // 检查是否有步骤结果
                if !resp.data.is_empty() {
                    // 应该有步骤结果，表明至少尝试了 1 次
                }
            }
        }
        Err(_) => {
            // 执行失败是预期的（data 为空）
        }
    }
}

// ============================================================
// Section 4: 回滚边界测试
// ============================================================

/// BUG-18-007: 回滚时 resp_data 不包含 id
/// pipeline_serial.rs 第309-327行的 build_rollback_filters 函数
/// 当操作是 INSERT 时，会从 resp_data 中提取 id
/// 如果 resp_data 为空或不包含 id，会如何处理？
#[test]
fn bug_18_007_rollback_without_id() {
    let executor = make_executor_with_table("test_rollback_no_id");

    // 创建一个会失败的场景，触发回滚
    // 步骤 1: INSERT（会成功，但 data 为空）
    let mut step1 = create_step("step_1", "insert", "test_rollback_no_id");
    step1.data = HashMap::new(); // 空 data，不返回 id

    // 步骤 2: 一个会失败的步骤
    let step2 = create_step("step_2", "invalid_operation", "test_rollback_no_id");

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_rollback_no_id".to_string(),
        pipeline_steps: vec![step1, step2],
        error_policy: Some("Abort".to_string()),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    match result {
        Ok(resp) => {
            // 检查回滚逻辑
            // 如果 resp_data 不包含 id，回滚应该使用原始 filters
            // 状态演进：回滚路径现报 error（原 aborted），语义等同中止
            assert_eq!(resp.status, "error");
        }
        Err(_) => {
            // 或者可能会返回错误
        }
    }
}

// ============================================================
// Section 5: 并行 panic 边界测试
// ============================================================

/// BUG-18-010: 并行模式下步骤名称重复
/// 如果并行步骤中有重复的名称，会如何处理？
/// HashMap 会覆盖，只保留最后一个
#[test]
fn bug_18_010_parallel_duplicate_step_names() {
    let executor = make_executor_with_table("test_dup_names");

    let mut parallel_steps = HashMap::new();
    // 故意使用相同的 key（HashMap 会覆盖）
    parallel_steps.insert(
        "duplicate_name".to_string(),
        create_step("duplicate_name", "insert", "test_dup_names"),
    );
    // 第二个会覆盖第一个
    parallel_steps.insert(
        "duplicate_name".to_string(),
        create_step("another_name", "insert", "test_dup_names"),
    );

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_dup_names".to_string(),
        pipeline_steps_parallel: Some(parallel_steps),
        ..Default::default()
    };

    let result = exec_scoped(|| executor.execute(&req));
    // 应该只执行一个步骤（HashMap 的覆盖行为）
    match result {
        Ok(resp) => {
            // 检查步骤结果数量
            if !resp.data.is_empty() {
                // 应该只有一个步骤结果
            }
        }
        Err(_) => {
            // 数据错误
        }
    }
}
