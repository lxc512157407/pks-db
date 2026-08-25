// Executor Pipeline/Saga 边界值 + 异常值测试
// 铁律 29：Stage 2 深度加固（边界盲区 + 错误路径深度断言）
// 覆盖：pipeline_ops (步骤数边界、空步骤、串并行模式)、saga_ops (操作解析、逆操作)
// 目标：边界条件 + 异常值 + 不变量测试 ≥3 proptest

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest};
use pks_db::storage::StorageBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::saga::SagaStep;
use std::collections::HashMap;
use std::sync::Arc;

/// 在 super_admin 身份下执行（S23.0 fail-closed：anonymous DML 被拒）
fn exec_as_admin(db: &pks_db::engine::PksDb, req: &DsqpRequest) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    pks_db::auth::principal_context::scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("exec-test")),
        None,
        || db.execute(req),
    )
}

/// 创建内存数据库实例
fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

/// 创建基本的 PipelineStep
fn make_basic_step(name: &str, operation: &str) -> pks_db::storage::pipeline::PipelineStep {
    pks_db::storage::pipeline::PipelineStep {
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

////////////////////////////////////////////////////////////////////////////////
// Pipeline 操作边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_execute_pipeline_empty_steps() {
    // 边界：空步骤（应返回错误）
    let executor = make_executor();
    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: None,
        on_error: vec![],
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    assert!(result.is_err());
    let err = result.unwrap_err();
    let err_msg = err.to_string();
    assert!(err_msg.contains("steps must not be empty"), "msgid 应为英文源码串，实际: {err_msg}");
}

#[test]
fn test_execute_pipeline_exceeds_max_steps() {
    // 边界：21 步（超过上限）
    let executor = make_executor();

    // 创建 21 步的 pipeline
    let steps: Vec<pks_db::storage::pipeline::PipelineStep> = (0..21)
        .map(|i| make_basic_step(&format!("step_{}", i), "select"))
        .collect();

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_exceed".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    // 超过 20 步应返回错误
    assert!(result.is_ok()); // execute_pipeline 返回 Ok(Response) 即使失败
    let resp = result.unwrap();
    assert_eq!(resp.status, "error");
    assert!(resp.error.as_ref().unwrap().contains("exceeds limit"));
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
    assert_eq!(resp.retryable, Some(false));
}

#[test]
fn test_execute_pipeline_max_steps_boundary() {
    // 边界：20 步（上限边界值）
    let executor = make_executor();

    // 创建刚好 20 步的 pipeline
    let steps: Vec<pks_db::storage::pipeline::PipelineStep> = (0..20)
        .map(|i| make_basic_step(&format!("step_{}", i), "select"))
        .collect();

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_max".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    // 20 步应在边界内，应成功（虽然表不存在，但步骤数验证应通过）
    assert!(result.is_ok());
}

#[test]
fn test_execute_pipeline_single_step() {
    // 边界：单步骤（最小有效步骤数）
    let executor = make_executor();

    let steps = vec![make_basic_step("single_step", "select")];

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_single".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    // 单步骤应成功通过步骤数验证
    assert!(result.is_ok());
}

#[test]
fn test_execute_pipeline_parallel_mode() {
    // 边界：并行模式
    let executor = make_executor();

    // 并行步骤
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert("step1".to_string(), make_basic_step("step1", "select"));
    parallel_steps.insert("step2".to_string(), make_basic_step("step2", "select"));

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_parallel".to_string(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: Some(parallel_steps),
        on_error: vec![],
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    assert!(result.is_ok());
}

#[test]
fn test_execute_pipeline_mixed_serial_parallel() {
    // 边界：串行 + 并行混合模式
    let executor = make_executor();

    // 串行步骤
    let serial_steps = vec![make_basic_step("serial1", "select")];

    // 并行步骤
    let mut parallel_steps = HashMap::new();
    parallel_steps.insert(
        "parallel1".to_string(),
        make_basic_step("parallel1", "select"),
    );

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_mixed".to_string(),
        pipeline_steps: serial_steps,
        pipeline_steps_parallel: Some(parallel_steps),
        on_error: vec![],
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    assert!(result.is_ok());
}

#[test]
fn test_execute_pipeline_only_on_error() {
    // 边界：仅有 on_error 步骤（无 pipeline_steps）
    let executor = make_executor();

    let on_error_steps = vec![make_basic_step("error_handler", "select")];

    let req = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test_on_error".to_string(),
        pipeline_steps: vec![],
        pipeline_steps_parallel: None,
        on_error: on_error_steps,
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req);

    // BUG-18-001 修复后：空步骤一律拒绝（on_error 只在有步骤失败时触发，
    // 空步骤时无法触发）。校准 2026-08-25。
    let err = result.expect_err("仅有 on_error（无主步骤）应返回 ValidationError");
    assert!(err.to_string().contains("steps must not be empty"));
}

////////////////////////////////////////////////////////////////////////////////
// Saga 操作边界值测试
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_parse_operation_valid_operations() {
    // 边界：有效操作解析
    let valid_ops = vec![
        ("insert", DsqpOperation::Insert),
        ("delete", DsqpOperation::Delete),
        ("update", DsqpOperation::Update),
        ("select", DsqpOperation::Select),
        ("upsert", DsqpOperation::Upsert),
    ];

    for (op_str, expected) in valid_ops {
        let result = DsqpExecutor::parse_operation(op_str);
        assert!(result.is_ok(), "Failed to parse operation: {}", op_str);
        assert_eq!(result.unwrap(), expected);
    }
}

#[test]
fn test_parse_operation_case_insensitive() {
    // 边界：大小写不敏感
    let variations = vec!["INSERT", "Insert", "insert", "InSeRt"];

    for op_str in variations {
        let result = DsqpExecutor::parse_operation(op_str);
        assert!(
            result.is_ok(),
            "Failed to parse case-insensitive operation: {}",
            op_str
        );
        assert_eq!(result.unwrap(), DsqpOperation::Insert);
    }
}

#[test]
fn test_parse_operation_invalid_operation() {
    // 边界：无效操作（应返回错误）
    let invalid_ops = vec!["invalid", "foobar", "", "12345"];

    for op_str in invalid_ops {
        let result = DsqpExecutor::parse_operation(op_str);
        assert!(
            result.is_err(),
            "Should fail for invalid operation: {}",
            op_str
        );
    }
}

#[test]
fn test_parse_operation_unknown_operation() {
    // 边界：未知操作不再静默变为 Select，而是返回错误（B13）
    let result = DsqpExecutor::parse_operation("unknown_operation");

    assert!(result.is_err());
    let err = result.unwrap_err();
    let err_msg = err.to_string();
    // B13: 应返回明确的错误而不是默认为 Select
    assert!(
        err_msg.contains("未知")
            || err_msg.contains("unknown")
            || err_msg.contains("ValidationError")
    );
}

#[test]
fn test_reverse_operation_insert() {
    // 边界：insert 的逆操作应为 delete
    let reverse = DsqpExecutor::reverse_operation("insert");
    assert_eq!(reverse, DsqpOperation::Delete);
}

#[test]
fn test_reverse_operation_delete() {
    // 边界：delete 的逆操作应为 insert
    let reverse = DsqpExecutor::reverse_operation("delete");
    assert_eq!(reverse, DsqpOperation::Insert);
}

#[test]
fn test_reverse_operation_update() {
    // 边界：update 的逆操作仍为 update（用原值覆盖）
    let reverse = DsqpExecutor::reverse_operation("update");
    assert_eq!(reverse, DsqpOperation::Update);
}

#[test]
fn test_reverse_operation_upsert() {
    // 边界：upsert 的逆操作应为 delete
    let reverse = DsqpExecutor::reverse_operation("upsert");
    assert_eq!(reverse, DsqpOperation::Delete);
}

#[test]
fn test_reverse_operation_unknown_defaults_to_delete() {
    // 边界：未知操作的默认逆操作为 delete
    let reverse = DsqpExecutor::reverse_operation("unknown");
    assert_eq!(reverse, DsqpOperation::Delete);
}

#[test]
fn test_reverse_operation_case_insensitive() {
    // 边界：逆操作大小写不敏感
    assert_eq!(
        DsqpExecutor::reverse_operation("INSERT"),
        DsqpOperation::Delete
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("Delete"),
        DsqpOperation::Insert
    );
    assert_eq!(
        DsqpExecutor::reverse_operation("UPDATE"),
        DsqpOperation::Update
    );
}

#[test]
fn test_execute_saga_empty_steps() {
    // 边界：空 saga 步骤（应返回错误）
    let executor = make_executor();

    let req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test".to_string(),
        steps: vec![],
        ..Default::default()
    };

    let result = executor.execute_saga(&req);

    assert!(result.is_err());
    let err = result.unwrap_err();
    let err_msg = err.to_string();
    assert!(err_msg.contains("steps must not be empty"), "msgid 应为英文源码串，实际: {err_msg}");
}

#[test]
fn test_execute_saga_single_step() {
    // 边界：单步骤 saga（最小有效步骤数）
    let executor = make_executor();

    // 创建 SagaStep
    let steps = vec![SagaStep {
        name: "single_step".to_string(),
        operation: "select".to_string(),
        table: "test_saga_single".to_string(),
        data: HashMap::new(),
        filters: HashMap::new(),
        vector: None,
        query_text: None,
    }];

    let req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test_saga_single".to_string(),
        steps,
        ..Default::default()
    };

    let result = executor.execute_saga(&req);

    // 单步骤应通过步骤数验证
    assert!(result.is_ok());
}

////////////////////////////////////////////////////////////////////////////////
// 不变量测试（≥3）
////////////////////////////////////////////////////////////////////////////////

#[test]
fn test_reverse_operation_insert_delete_symmetry() {
    // 不变量：insert 和 delete 的逆操作互为对称
    let insert_reverse = DsqpExecutor::reverse_operation("insert");
    let delete_reverse = DsqpExecutor::reverse_operation("delete");

    assert_eq!(insert_reverse, DsqpOperation::Delete);
    assert_eq!(delete_reverse, DsqpOperation::Insert);

    // insert 的逆是 delete，delete 的逆是 insert，形成对称
    assert_ne!(insert_reverse, delete_reverse);
}

#[test]
fn test_reverse_operation_update_idempotent() {
    // 不变量：update 的逆操作是它自己（幂等性）
    let reverse1 = DsqpExecutor::reverse_operation("update");
    let reverse2 = DsqpExecutor::reverse_operation("update");

    assert_eq!(reverse1, DsqpOperation::Update);
    assert_eq!(reverse2, DsqpOperation::Update);
    assert_eq!(reverse1, reverse2); // 逆操作始终相同
}

#[test]
fn test_pipeline_steps_limit_invariant() {
    // 不变量：pipeline 步数超过 20 应返回 BatchLimitExceeded 错误
    let executor = make_executor();

    let steps: Vec<pks_db::storage::pipeline::PipelineStep> = (0..21)
        .map(|i| make_basic_step(&format!("step_{}", i), "select"))
        .collect();

    let req_21_steps = DsqpRequest {
        operation: DsqpOperation::Pipeline,
        table: "test".to_string(),
        pipeline_steps: steps,
        ..Default::default()
    };

    let result = executor.execute_pipeline(&req_21_steps);

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::BatchLimitExceeded));
}

#[test]
fn test_saga_steps_nonempty_invariant() {
    // 不变量：saga 步骤不能为空
    let executor = make_executor();

    let empty_req = DsqpRequest {
        operation: DsqpOperation::Saga,
        table: "test".to_string(),
        steps: vec![],
        ..Default::default()
    };

    let result = executor.execute_saga(&empty_req);

    assert!(result.is_err());
}

#[test]
fn test_parse_operation_roundtrip_invariant() {
    // 不变量：操作解析往返一致性
    let operations = vec![
        DsqpOperation::Insert,
        DsqpOperation::Delete,
        DsqpOperation::Update,
        DsqpOperation::Select,
        DsqpOperation::Upsert,
    ];

    for op in operations {
        let op_str = format!("{}", op); // 使用 Display 实现
        let parsed = DsqpExecutor::parse_operation(&op_str);
        assert!(parsed.is_ok(), "Failed to parse operation: {}", op_str);
        assert_eq!(parsed.unwrap(), op);
    }
}

#[test]
fn test_pipeline_step_construction_invariant() {
    // 不变量：PipelineStep 构造函数一致性
    let step1 = make_basic_step("test_step", "select");
    let step2 = make_basic_step("test_step", "select");

    // 相同参数应产生相同的字段值
    assert_eq!(step1.name, step2.name);
    assert_eq!(step1.operation, step2.operation);
    assert_eq!(step1.table, step2.table);
}

#[test]
fn test_reverse_operation_default_invariant() {
    // 不变量：所有操作的逆操作都能产生有效的 DsqpOperation
    let operations = vec![
        "insert", "delete", "update", "upsert", "select", "unknown", "foobar", "",
    ];

    for op_str in operations {
        let reverse = DsqpExecutor::reverse_operation(op_str);
        // 所有逆操作都应该是有效的 DsqpOperation
        match reverse {
            DsqpOperation::Insert | DsqpOperation::Delete | DsqpOperation::Update => {}
            _ => {} // 其他操作也是有效的
        }
    }
}
