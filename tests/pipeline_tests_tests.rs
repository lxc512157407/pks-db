use pks_db::storage::pipeline::*;
use serde_json::json;
use std::collections::HashMap;

#[test]
fn test_pipeline_step_deserialize() {
    let json_str = r#"{
        "name": "get_user",
        "operation": "select",
        "table": "users",
        "filters": {"id": 1}
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.name, "get_user");
    assert_eq!(step.operation, "select");
}

#[test]
fn test_pipeline_step_with_legacy_condition() {
    let json_str = r#"{
        "name": "check",
        "operation": "select",
        "table": "items",
        "when": "${prev.result[0].active} == true"
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert!(matches!(step.when, Some(WhenCondition::Expr(_))));
}

#[test]
fn test_pipeline_step_with_structured_condition() {
    let json_str = r#"{
        "name": "查VIP",
        "operation": "query",
        "table": "vip",
        "when": {
            "and": [
                {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
                {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
            ]
        }
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert!(matches!(step.when, Some(WhenCondition::Cond(_))));
}

#[test]
fn test_pipeline_step_with_retry() {
    let json_str = r#"{
        "name": "api_call",
        "operation": "insert",
        "table": "logs",
        "retry": {"max_attempts": 3, "delay_ms": 100}
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.retry.unwrap().max_attempts, 3);
}

#[test]
fn test_pipeline_step_with_repeat() {
    let json_str = r#"{
        "name": "poll",
        "operation": "select",
        "table": "status",
        "repeat": {"max": 10, "until": "done"}
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.repeat.unwrap().max, 10);
}

// ── 条件评估测试 ──

#[test]
fn test_eval_legacy_empty() {
    let ctx = HashMap::new();
    let cond = WhenCondition::Expr("".into());
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_legacy_true() {
    let ctx = HashMap::new();
    let cond = WhenCondition::Expr("true".into());
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_legacy_false() {
    let ctx = HashMap::new();
    let cond = WhenCondition::Expr("false".into());
    assert!(!PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_legacy_var_equality() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"output": [{"status": "active"}]}));
    let cond = WhenCondition::Expr("${step1.result[0].status} == active".into());
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_legacy_var_not_found() {
    let ctx = HashMap::new();
    let cond = WhenCondition::Expr("${nonexistent.result[0].field} == true".into());
    assert!(!PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_structured_and() {
    let mut ctx = HashMap::new();
    ctx.insert(
        "查用户".into(),
        json!({"success": true, "output": [{"level": "premium"}]}),
    );
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "and": [
            {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
            {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
        ]
    }"#,
        )
        .unwrap(),
    );
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_structured_or() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"success": true, "output": []}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "or": [
            {"step": "s1", "field": "result_count", "operator": "greaterThan", "value": 0},
            {"step": "s1", "field": "status", "operator": "equals", "value": "success"}
        ]
    }"#,
        )
        .unwrap(),
    );
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_structured_not() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"output": [{"level": "basic"}]}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "not": {
            "step": "s1", "field": "result[0].level", "operator": "equals", "value": "premium"
        }
    }"#,
        )
        .unwrap(),
    );
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_structured_contains() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"output": [{"name": "张三"}]}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "step": "s1", "field": "result[0].name", "operator": "contains", "value": "张"
    }"#,
        )
        .unwrap(),
    );
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

#[test]
fn test_eval_structured_is_empty() {
    let mut ctx = HashMap::new();
    ctx.insert("s1".into(), json!({"output": []}));
    let cond = WhenCondition::Cond(
        serde_json::from_str(
            r#"{
        "step": "s1", "field": "result_count", "operator": "isEmpty"
    }"#,
        )
        .unwrap(),
    );
    assert!(PipelineExecutor::evaluate_condition(&cond, &ctx));
}

// ── Pipeline 结果测试 ──

#[test]
fn test_pipeline_success_result() {
    let results = vec![
        PipelineStepResult {
            name: "s1".into(),
            success: true,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        },
        PipelineStepResult {
            name: "s2".into(),
            success: true,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        },
    ];
    let result = PipelineExecutor::success(results);
    assert_eq!(result.status, PipelineStatus::Completed);
    assert_eq!(result.completed_steps, 2);
}

#[test]
fn test_pipeline_failure_result() {
    let step_results = vec![
        PipelineStepResult {
            name: "s1".into(),
            success: true,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        },
        PipelineStepResult {
            name: "s2".into(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts: 1,
            error: Some("err".into()),
            output: vec![],
        },
    ];
    let result = PipelineExecutor::failure(step_results, "s2".into(), "err".into(), false);
    assert_eq!(result.status, PipelineStatus::PartiallyCompleted);
    assert_eq!(result.completed_steps, 1);
}

#[test]
fn test_pipeline_all_failed() {
    let step_results = vec![PipelineStepResult {
        name: "s1".into(),
        success: false,
        skipped: false,
        rows_affected: 0,
        attempts: 1,
        error: Some("err".into()),
        output: vec![],
    }];
    let result = PipelineExecutor::failure(step_results, "s1".into(), "err".into(), false);
    assert_eq!(result.status, PipelineStatus::Failed);
}

#[test]
fn test_error_policy_default() {
    assert_eq!(ErrorPolicy::default(), ErrorPolicy::FailFast);
}

#[test]
fn test_error_policy_abort() {
    let policy: ErrorPolicy = serde_json::from_str("\"abort\"").unwrap();
    assert_eq!(policy, ErrorPolicy::Abort);
}

#[test]
fn test_pipeline_step_optional_fields() {
    let json_str = r#"{"name": "minimal", "operation": "insert", "table": "t"}"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert!(step.filters.is_empty());
    assert!(step.when.is_none());
    assert!(step.retry.is_none());
}

#[test]
fn test_pipeline_result_serialize() {
    let result = PipelineResult {
        status: PipelineStatus::Completed,
        total_steps: 1,
        completed_steps: 1,
        failed_step: None,
        error: None,
        error_handler_triggered: false,
        step_results: vec![],
    };
    let json_str = serde_json::to_string(&result).unwrap();
    assert!(json_str.contains("\"status\":\"completed\""));
}
