/// saga 模块测试
///
/// --- 审计备注（Bitcask 模块 🟠-11） ---
/// 状态：刻意保留（测试质量优化，非安全 bug）
/// 原因：`test_saga_failure_result` 仅验证 `SagaExecutor::failure_with_compensation`
/// 返回的 `SagaResult` 结构体字段（total_steps/completed_steps/failed_step/compensated），
/// 未验证补偿函数是否被实际调用。要真实验证补偿执行，需：
///   1. 传入可观测的补偿闭包（记录调用次数/参数）；
///   2. 或对真实存储状态做 before/after 断言。
/// 当前测试覆盖 Saga 结果统计逻辑，补偿执行链路由集成测试覆盖。
use pks_db::storage::saga::*;
use serde_json::json;

#[test]
fn test_saga_step_deserialize() {
    let json_str = r#"{
        "name": "deduct_balance",
        "operation": "update",
        "table": "accounts",
        "filters": {"id": 1},
        "data": {"balance": {"$sub": 100}}
    }"#;
    let step: SagaStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.name, "deduct_balance");
    assert_eq!(step.operation, "update");
    assert_eq!(step.table, "accounts");
    assert_eq!(step.filters.get("id").unwrap(), &json!(1));
}

#[test]
fn test_saga_step_with_vector() {
    let json_str = r#"{
        "name": "insert_doc",
        "operation": "insert",
        "table": "docs",
        "data": {"title": "test"},
        "vector": [0.1, 0.2, 0.3]
    }"#;
    let step: SagaStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.vector, Some(vec![0.1, 0.2, 0.3]));
}

#[test]
fn test_saga_step_optional_fields() {
    let json_str = r#"{
        "name": "simple",
        "operation": "insert",
        "table": "items"
    }"#;
    let step: SagaStep = serde_json::from_str(json_str).unwrap();
    assert!(step.filters.is_empty());
    assert!(step.data.is_empty());
    assert!(step.vector.is_none());
    assert!(step.query_text.is_none());
}

#[test]
fn test_saga_success_result() {
    let results = vec![
        SagaStepResult {
            name: "step1".into(),
            success: true,
            rows_affected: 1,
            error: None,
        },
        SagaStepResult {
            name: "step2".into(),
            success: true,
            rows_affected: 1,
            error: None,
        },
    ];
    let result = SagaExecutor::success(results);
    assert_eq!(result.total_steps, 2);
    assert_eq!(result.completed_steps, 2);
    assert!(result.failed_step.is_none());
    assert!(!result.compensated);
}

#[test]
fn test_saga_failure_result() {
    let step_results = vec![
        SagaStepResult {
            name: "step1".into(),
            success: true,
            rows_affected: 1,
            error: None,
        },
        SagaStepResult {
            name: "step2".into(),
            success: false,
            rows_affected: 0,
            error: Some("constraint violation".into()),
        },
    ];
    let compensation_results = vec![SagaStepResult {
        name: "compensate_step1".into(),
        success: true,
        rows_affected: 1,
        error: None,
    }];
    let result = SagaExecutor::failure_with_compensation(
        step_results,
        "step2".into(),
        "constraint violation".into(),
        compensation_results,
    );
    assert_eq!(result.total_steps, 3);
    assert_eq!(result.completed_steps, 1);
    assert_eq!(result.failed_step, Some("step2".into()));
    assert!(result.compensated);
}

#[test]
fn test_saga_result_serialize() {
    let result = SagaResult {
        total_steps: 2,
        completed_steps: 2,
        failed_step: None,
        error: None,
        compensated: false,
        step_results: vec![],
    };
    let json_str = serde_json::to_string(&result).unwrap();
    assert!(json_str.contains("\"total_steps\":2"));
    assert!(json_str.contains("\"completed_steps\":2"));
}

#[test]
fn test_multiple_saga_steps() {
    let json_str = r#"[
        {"name": "step1", "operation": "insert", "table": "a"},
        {"name": "step2", "operation": "insert", "table": "b"},
        {"name": "step3", "operation": "update", "table": "c", "filters": {"id": 1}, "data": {"val": 42}}
    ]"#;
    let steps: Vec<SagaStep> = serde_json::from_str(json_str).unwrap();
    assert_eq!(steps.len(), 3);
    assert_eq!(steps[2].filters.get("id").unwrap(), &json!(1));
}

#[test]
fn test_saga_failure_no_compensation() {
    let step_results = vec![SagaStepResult {
        name: "step1".into(),
        success: false,
        rows_affected: 0,
        error: Some("table not found".into()),
    }];
    let compensation_results = vec![];
    let result = SagaExecutor::failure_with_compensation(
        step_results,
        "step1".into(),
        "table not found".into(),
        compensation_results,
    );
    assert_eq!(result.completed_steps, 0);
    assert!(!result.compensated);
}
