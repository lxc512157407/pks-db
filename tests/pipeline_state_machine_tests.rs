// Pipeline/Saga 状态机深度测试 - 寻找状态机bug
use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pipeline::PipelineStep;
use pks_db::storage::pks_backend::StorageBackend;

/// 创建测试用的executor（每个实例使用独立的saga journal目录避免测试间干扰）
fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建后端失败"));
    let graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    graph.insert(
        "test".to_string(),
        EntityDef {
            table_name: "test".to_string(),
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
                    name: "data".to_string(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        },
    );
    // 每个executor使用独立的saga journal目录
    let saga_dir =
        std::env::temp_dir().join(format!("pks_saga_test_{:?}", std::thread::current().id()));
    let _ = std::fs::create_dir_all(&saga_dir);
    DsqpExecutor::new(storage)
        .with_entity_graph(graph)
        .with_saga_journal_dir(saga_dir)
}

/// 测试Pipeline步数限制的边界条件
/// 预期：超过20步应该被拒绝，刚好20步应该被接受
#[test]
fn test_pipeline_step_limit_boundary() {
    let executor = make_executor();

    // 测试0步（应该被拒绝或自动修正为1步）
    let req_0_steps = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![],
        ..Default::default()
    };
    let result_0 = executor.execute_pipeline(&req_0_steps);
    // 0步应该被拒绝（源码要求至少1步）
    assert!(result_0.is_err(), "0 steps should be rejected");

    // 测试1步（应该被接受）
    let req_1_step = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![make_basic_step("step_0", "select")],
        ..Default::default()
    };
    let result_1 = executor.execute_pipeline(&req_1_step);
    assert!(result_1.is_ok(), "1 step should be accepted");

    // 测试20步（应该被接受）
    let mut steps_20 = vec![];
    for i in 0..20 {
        steps_20.push(make_basic_step(&format!("step_{}", i), "select"));
    }
    let req_20_steps = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: steps_20,
        ..Default::default()
    };
    let result_20 = executor.execute_pipeline(&req_20_steps);
    assert!(result_20.is_ok(), "20 steps should be accepted");

    // 测试21步（应该被拒绝，但源码返回 Ok(DsqpResponse { status: "error" })）
    let mut steps_21 = vec![];
    for i in 0..21 {
        steps_21.push(make_basic_step(&format!("step_{}", i), "select"));
    }
    let req_21_steps = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: steps_21,
        ..Default::default()
    };
    let result_21 = executor.execute_pipeline(&req_21_steps);
    // 源码返回 Ok(DsqpResponse { status: "error" }) 而不是 Err(...)
    assert!(result_21.is_ok(), "21 steps should return Ok");
    let response_21 = result_21.unwrap();
    assert_eq!(
        response_21.status, "error",
        "21 steps should have error status"
    );
    assert!(
        response_21.error.is_some(),
        "21 steps should have error message"
    );
}

/// 测试Pipeline错误策略的正确性
/// 预期：FailFast应该在第一个错误后停止，Continue应该继续执行
#[test]
fn test_pipeline_error_policy_correctness() {
    let executor = make_executor();

    // 测试FailFast策略：第一个错误后应该停止
    let req_fail_fast = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![
            make_basic_step("step_0", "select"),
            make_invalid_step("step_1"), // 这个步骤会失败
            make_basic_step("step_2", "select"),
        ],
        error_policy: Some("fail_fast".to_string()),
        ..Default::default()
    };
    let result_fail_fast = executor.execute_pipeline(&req_fail_fast);
    // FailFast应该在第二个步骤失败，但源码返回 Ok(DsqpResponse { status: "error" })
    assert!(result_fail_fast.is_ok(), "FailFast should return Ok");
    let response_fail_fast = result_fail_fast.unwrap();
    assert_eq!(
        response_fail_fast.status, "error",
        "FailFast should have error status"
    );
    assert!(
        response_fail_fast.error.is_some(),
        "FailFast should have error message"
    );

    // 测试Continue策略：应该继续执行所有步骤
    let req_continue = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![
            make_basic_step("step_0", "select"),
            make_invalid_step("step_1"), // 这个步骤会失败
            make_basic_step("step_2", "select"),
        ],
        error_policy: Some("continue".to_string()),
        ..Default::default()
    };
    let result_continue = executor.execute_pipeline(&req_continue);
    // Continue应该成功（忽略中间的错误）
    assert!(
        result_continue.is_ok(),
        "Continue should succeed despite middle step failure"
    );
    let response_continue = result_continue.unwrap();
    // Continue策略下有失败步骤时应返回 partial_success（带warnings）
    assert!(
        response_continue.status == "success" || response_continue.status == "partial_success",
        "Continue should have success or partial_success status, got: {}",
        response_continue.status
    );
}

/// 测试Pipeline重试机制的正确性
/// 预期：重试次数应该被正确应用
#[test]
fn test_pipeline_retry_mechanism() {
    let executor = make_executor();

    // 测试重试次数为0（应该自动修正为1）
    let req_retry_0 = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![make_step_with_retry("step_0", "select", 0)],
        ..Default::default()
    };
    let result_retry_0 = executor.execute_pipeline(&req_retry_0);
    assert!(
        result_retry_0.is_ok(),
        "Retry 0 should be accepted (auto-corrected to 1)"
    );

    // 测试重试次数为1（应该被接受）
    let req_retry_1 = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![make_step_with_retry("step_0", "select", 1)],
        ..Default::default()
    };
    let result_retry_1 = executor.execute_pipeline(&req_retry_1);
    assert!(result_retry_1.is_ok(), "Retry 1 should be accepted");

    // 测试重试次数为10（应该被接受）
    let req_retry_10 = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![make_step_with_retry("step_0", "select", 10)],
        ..Default::default()
    };
    let result_retry_10 = executor.execute_pipeline(&req_retry_10);
    assert!(result_retry_10.is_ok(), "Retry 10 should be accepted");
}

/// 测试Saga状态机的正确性
/// 预期：Saga应该正确处理补偿操作
#[test]
fn test_saga_state_machine_correctness() {
    let executor = make_executor();

    // 测试Saga成功执行
    // 注意：Saga使用steps字段，而不是pipeline_steps字段
    let req_saga_success = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test".to_string(),
        steps: vec![
            make_saga_step("step_0", "select"),
            make_saga_step("step_1", "select"),
        ],
        ..Default::default()
    };
    let result_saga_success = executor.execute_saga(&req_saga_success);
    assert!(
        result_saga_success.is_ok(),
        "Saga should succeed with valid steps: {:?}",
        result_saga_success.err()
    );

    // 测试Saga失败后补偿
    let req_saga_fail = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test".to_string(),
        steps: vec![
            make_saga_step("step_0", "select"),
            make_invalid_saga_step("step_1"), // 这个步骤会失败
            make_saga_step("step_2", "select"),
        ],
        error_policy: Some("abort".to_string()),
        ..Default::default()
    };
    let result_saga_fail = executor.execute_saga(&req_saga_fail);
    // Saga 失败统一返回 Ok(error response)（含 step_results 明细），
    // 并 mark_saga_complete 闭环 journal——语义与 saga_ops/hardening 测试一致。
    match result_saga_fail {
        Ok(resp) => {
            assert_eq!(
                resp.status, "error",
                "失败 saga 响应状态应为 error，实际: {}",
                resp.status
            );
        }
        Err(e) => panic!("saga 失败应返回 Ok(error response) 而非 Err: {e:?}"),
    }
}

/// 测试Pipeline条件路由的正确性
/// 预期：条件不满足时应该跳过步骤
#[test]
fn test_pipeline_conditional_routing() {
    let executor = make_executor();

    // 测试条件路由：条件不满足时跳过步骤
    let req_conditional = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![
            make_basic_step("step_0", "select"),
            make_conditional_step("step_1", "select", "false_condition"), // 条件不满足
            make_basic_step("step_2", "select"),
        ],
        ..Default::default()
    };
    let result_conditional = executor.execute_pipeline(&req_conditional);
    assert!(
        result_conditional.is_ok(),
        "Conditional routing should succeed"
    );
}

/// 测试Pipeline并行执行的正确性
/// 预期：并行步骤应该正确执行
#[test]
fn test_pipeline_parallel_execution() {
    let executor = make_executor();

    // 测试并行执行
    let req_parallel = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some({
            let mut map = HashMap::new();
            map.insert(
                "parallel_0".to_string(),
                make_basic_step("parallel_0", "select"),
            );
            map.insert(
                "parallel_1".to_string(),
                make_basic_step("parallel_1", "select"),
            );
            map.insert(
                "parallel_2".to_string(),
                make_basic_step("parallel_2", "select"),
            );
            map
        }),
        ..Default::default()
    };
    let result_parallel = executor.execute_pipeline(&req_parallel);
    assert!(result_parallel.is_ok(), "Parallel execution should succeed");
}

/// 测试Pipeline混合串行和并行的正确性
/// 预期：混合模式应该正确执行
#[test]
fn test_pipeline_mixed_mode() {
    let executor = make_executor();

    // 测试混合模式：串行步骤 + 并行步骤
    let req_mixed = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![
            make_basic_step("serial_0", "select"),
            make_basic_step("serial_1", "select"),
        ],
        pipeline_steps_parallel: Some({
            let mut map = HashMap::new();
            map.insert(
                "parallel_0".to_string(),
                make_basic_step("parallel_0", "select"),
            );
            map.insert(
                "parallel_1".to_string(),
                make_basic_step("parallel_1", "select"),
            );
            map
        }),
        ..Default::default()
    };
    let result_mixed = executor.execute_pipeline(&req_mixed);
    assert!(result_mixed.is_ok(), "Mixed mode should succeed");
}

/// 测试Pipeline空步骤的处理
/// 预期：空步骤应该被拒绝或自动修正
#[test]
fn test_pipeline_empty_steps_handling() {
    let executor = make_executor();

    // 测试空步骤（只有on_error）
    let req_empty_with_on_error = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![],
        on_error: vec![make_basic_step("error_handler", "select")],
        ..Default::default()
    };
    let result_empty_with_on_error = executor.execute_pipeline(&req_empty_with_on_error);
    // BUG-18-001（2026-08-24）：空 steps 一律拒绝——仅 on_error 不再豁免，
    // 避免空 pipeline 静默成功返回误导性响应。
    assert!(
        result_empty_with_on_error.is_err(),
        "Empty steps with only on_error should be rejected (BUG-18-001)"
    );

    // 测试完全空的请求
    let req_completely_empty = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![],
        on_error: vec![],
        ..Default::default()
    };
    let result_completely_empty = executor.execute_pipeline(&req_completely_empty);
    // 完全空的请求应该被拒绝
    assert!(
        result_completely_empty.is_err(),
        "Completely empty request should be rejected"
    );
}

/// 测试Pipeline操作解析的正确性
/// 预期：有效操作应该被正确解析，无效操作应该被拒绝
#[test]
fn test_pipeline_operation_parsing() {
    // 测试有效操作
    let valid_operations = vec![
        "insert", "delete", "update", "select", "upsert", "INSERT", "DELETE", "UPDATE", "SELECT",
        "UPSERT", "Insert", "Delete", "Update", "Select", "Upsert",
    ];

    for op in valid_operations {
        let result = DsqpExecutor::parse_operation(op);
        assert!(result.is_ok(), "Operation '{}' should be valid", op);
    }

    // 测试无效操作
    let invalid_operations = vec!["invalid", "foobar", "", "12345", "INSERT INTO"];

    for op in invalid_operations {
        let result = DsqpExecutor::parse_operation(op);
        assert!(result.is_err(), "Operation '{}' should be invalid", op);
    }
}

/// 测试Pipeline Saga日志恢复的正确性
/// 预期：Saga日志应该正确记录和恢复
#[test]
fn test_pipeline_saga_log_recovery() {
    let executor = make_executor();

    // 测试Saga日志记录 - 注意：Saga使用steps字段
    let req_saga_log = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test".to_string(),
        steps: vec![
            make_saga_step("step_0", "select"),
            make_saga_step("step_1", "select"),
        ],
        ..Default::default()
    };
    let result_saga_log = executor.execute_saga(&req_saga_log);
    assert!(result_saga_log.is_ok(), "Saga logging should succeed");

    // 验证Saga日志被正确记录
    let response = result_saga_log.unwrap();
    assert_eq!(response.status, "success", "Saga should succeed");
}

/// 测试Pipeline并发安全
/// 预期：并发执行Pipeline不应该导致数据竞争
#[test]
fn test_pipeline_concurrent_safety() {
    let executor = std::sync::Arc::new(make_executor());
    let num_threads = 4;
    let pipelines_per_thread = 10;

    let mut handles = vec![];

    // 启动多个线程并发执行Pipeline
    for thread_id in 0..num_threads {
        let executor_clone = std::sync::Arc::clone(&executor);
        let handle = std::thread::spawn(move || {
            for i in 0..pipelines_per_thread {
                let req = DsqpRequest {
                    operation: DsqpOperation::Pipeline,
                    table: format!("test_{}_{}", thread_id, i),
                    pipeline_steps: vec![
                        make_basic_step(&format!("step_0_{}_{}", thread_id, i), "select"),
                        make_basic_step(&format!("step_1_{}_{}", thread_id, i), "select"),
                    ],
                    ..Default::default()
                };
                let result = executor_clone.execute_pipeline(&req);
                assert!(
                    result.is_ok(),
                    "Thread {} pipeline {} should succeed",
                    thread_id,
                    i
                );
            }
        });
        handles.push(handle);
    }

    // 等待所有线程完成
    for handle in handles {
        handle.join().unwrap();
    }
}

// ============================================================================
// 辅助函数
// ============================================================================

/// 创建基本的Pipeline步骤
fn make_basic_step(name: &str, operation: &str) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 创建无效的Pipeline步骤（会失败）
fn make_invalid_step(name: &str) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: "invalid_operation".to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 创建带重试的Pipeline步骤
fn make_step_with_retry(name: &str, operation: &str, max_attempts: u32) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        when: None,
        retry: Some(pks_db::storage::pipeline::RetryPolicy {
            max_attempts,
            delay_ms: 100,
        }),
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 创建带条件的Pipeline步骤
fn make_conditional_step(name: &str, operation: &str, condition: &str) -> PipelineStep {
    PipelineStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        when: Some(pks_db::storage::pipeline_condition::WhenCondition::Expr(
            condition.to_string(),
        )),
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    }
}

/// 创建Saga步骤
fn make_saga_step(name: &str, operation: &str) -> pks_db::storage::saga::SagaStep {
    pks_db::storage::saga::SagaStep {
        name: name.to_string(),
        operation: operation.to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    }
}

/// 创建无效的Saga步骤（会失败）
fn make_invalid_saga_step(name: &str) -> pks_db::storage::saga::SagaStep {
    pks_db::storage::saga::SagaStep {
        name: name.to_string(),
        operation: "invalid_operation".to_string(),
        table: "test".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    }
}
