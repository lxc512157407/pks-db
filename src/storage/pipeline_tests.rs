use super::*;
use serde_json::json;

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
fn test_pipeline_step_with_condition() {
    let json_str = r#"{
        "name": "check",
        "operation": "select",
        "table": "items",
        "when": "${prev.result[0].active} == true"
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.when, Some("${prev.result[0].active} == true".into()));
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
        "repeat": {"max": 10, "until": "${poll.result[0].done} == true"}
    }"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert_eq!(step.repeat.unwrap().max, 10);
}

#[test]
fn test_evaluate_condition_empty() {
    let ctx = HashMap::new();
    assert!(PipelineExecutor::evaluate_condition("", &ctx));
}

#[test]
fn test_evaluate_condition_true() {
    let ctx = HashMap::new();
    assert!(PipelineExecutor::evaluate_condition("true", &ctx));
}

#[test]
fn test_evaluate_condition_false() {
    let ctx = HashMap::new();
    assert!(!PipelineExecutor::evaluate_condition("false", &ctx));
}

#[test]
fn test_evaluate_condition_var_equality() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"output": [{"status": "active"}]}));
    assert!(PipelineExecutor::evaluate_condition(
        "${step1.result[0].status} == active", &ctx
    ));
    assert!(!PipelineExecutor::evaluate_condition(
        "${step1.result[0].status} == inactive", &ctx
    ));
}

#[test]
fn test_evaluate_condition_var_inequality() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"output": [{"status": "active"}]}));
    assert!(PipelineExecutor::evaluate_condition(
        "${step1.result[0].status} != inactive", &ctx
    ));
}

#[test]
fn test_evaluate_condition_var_not_found() {
    let ctx = HashMap::new();
    assert!(!PipelineExecutor::evaluate_condition(
        "${nonexistent.result[0].field} == true", &ctx
    ));
}

#[test]
fn test_extract_var() {
    assert_eq!(
        PipelineExecutor::extract_var("${step1.result[0].field} == value"),
        Some("step1.result[0].field".into())
    );
    assert_eq!(PipelineExecutor::extract_var("no var"), None);
}

#[test]
fn test_resolve_var_result_field() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"output": [{"name": "alice", "age": 30}]}));
    assert_eq!(
        PipelineExecutor::resolve_var("step1.result[0].name", &ctx),
        Some("alice".into())
    );
    assert_eq!(
        PipelineExecutor::resolve_var("step1.result[0].age", &ctx),
        Some("30".into())
    );
}

#[test]
fn test_resolve_var_rows_affected() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"rows_affected": 5}));
    assert_eq!(
        PipelineExecutor::resolve_var("step1.rows_affected", &ctx),
        Some("5".into())
    );
}

#[test]
fn test_resolve_var_success() {
    let mut ctx = HashMap::new();
    ctx.insert("step1".into(), json!({"success": true}));
    assert_eq!(
        PipelineExecutor::resolve_var("step1.success", &ctx),
        Some("true".into())
    );
}

#[test]
fn test_pipeline_success_result() {
    let results = vec![
        PipelineStepResult { name: "s1".into(), success: true, skipped: false, rows_affected: 1, attempts: 1, error: None, output: vec![] },
        PipelineStepResult { name: "s2".into(), success: true, skipped: false, rows_affected: 1, attempts: 1, error: None, output: vec![] },
    ];
    let result = PipelineExecutor::success(results);
    assert_eq!(result.status, PipelineStatus::Completed);
    assert_eq!(result.completed_steps, 2);
}

#[test]
fn test_pipeline_failure_result() {
    let step_results = vec![
        PipelineStepResult { name: "s1".into(), success: true, skipped: false, rows_affected: 1, attempts: 1, error: None, output: vec![] },
        PipelineStepResult { name: "s2".into(), success: false, skipped: false, rows_affected: 0, attempts: 1, error: Some("err".into()), output: vec![] },
    ];
    let result = PipelineExecutor::failure(step_results, "s2".into(), "err".into(), false);
    assert_eq!(result.status, PipelineStatus::PartiallyCompleted);
    assert_eq!(result.completed_steps, 1);
    assert!(!result.error_handler_triggered);
}

#[test]
fn test_pipeline_all_failed() {
    let step_results = vec![
        PipelineStepResult { name: "s1".into(), success: false, skipped: false, rows_affected: 0, attempts: 1, error: Some("err".into()), output: vec![] },
    ];
    let result = PipelineExecutor::failure(step_results, "s1".into(), "err".into(), false);
    assert_eq!(result.status, PipelineStatus::Failed);
    assert_eq!(result.completed_steps, 0);
}

#[test]
fn test_error_policy_default() {
    assert_eq!(ErrorPolicy::default(), ErrorPolicy::FailFast);
}

#[test]
fn test_error_policy_deserialize() {
    let policy: ErrorPolicy = serde_json::from_str("\"continue\"").unwrap();
    assert_eq!(policy, ErrorPolicy::Continue);
}

#[test]
fn test_pipeline_step_optional_fields() {
    let json_str = r#"{"name": "minimal", "operation": "insert", "table": "t"}"#;
    let step: PipelineStep = serde_json::from_str(json_str).unwrap();
    assert!(step.filters.is_empty());
    assert!(step.when.is_none());
    assert!(step.retry.is_none());
    assert!(step.repeat.is_none());
    assert!(step.vector.is_none());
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

#[test]
fn test_skipped_step() {
    let result = PipelineStepResult {
        name: "skipped".into(),
        success: false,
        skipped: true,
        rows_affected: 0,
        attempts: 0,
        error: None,
        output: vec![],
    };
    assert!(result.skipped);
    assert!(!result.success);
}
