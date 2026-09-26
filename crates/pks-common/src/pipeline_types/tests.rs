use super::*;
use serde_json::json;

fn ctx() -> HashMap<String, Value> {
    HashMap::from([(
        "step1".to_string(),
        json!({
            "success": true,
            "rows_affected": 5,
            "output": [{"id": 1, "name": "alice"}, {"id": 2, "name": "bob"}],
            "count": 42
        }),
    )])
}

fn leaf(field: &str, op: &str, value: Option<Value>) -> WhenCondition {
    WhenCondition::Cond(ConditionNode {
        and: None,
        or: None,
        not: None,
        step: Some("step1".into()),
        field: Some(field.into()),
        operator: Some(op.into()),
        value,
    })
}

// ── 新格式（ConditionNode）──

#[test]
fn cond_equals_on_direct_field() {
    assert!(leaf("count", "equals", Some(json!(42))).evaluate(&ctx()));
    assert!(!leaf("count", "equals", Some(json!(99))).evaluate(&ctx()));
}

#[test]
fn cond_special_field_status_maps_success_bool() {
    assert!(leaf("status", "equals", Some(json!("success"))).evaluate(&ctx()));
}

#[test]
fn cond_special_field_result_count() {
    assert!(leaf("result_count", "greaterThan", Some(json!(1))).evaluate(&ctx()));
    assert!(!leaf("result_count", "greaterThan", Some(json!(2))).evaluate(&ctx()));
}

#[test]
fn cond_numeric_operators_matrix() {
    assert!(leaf("count", "greaterThan", Some(json!(41))).evaluate(&ctx()));
    assert!(!leaf("count", "greaterThan", Some(json!(42))).evaluate(&ctx()));
    assert!(leaf("count", "greaterThanOrEqual", Some(json!(42))).evaluate(&ctx()));
    assert!(leaf("count", "lessThan", Some(json!(43))).evaluate(&ctx()));
    assert!(leaf("count", "lessThanOrEqual", Some(json!(42))).evaluate(&ctx()));
    assert!(leaf("count", "notEquals", Some(json!(41))).evaluate(&ctx()));
}

#[test]
fn cond_contains_on_string_field() {
    let mut c = ctx();
    c.insert("s".into(), json!({"name": "hello world"}));
    let cond = WhenCondition::Cond(ConditionNode {
        and: None, or: None, not: None,
        step: Some("s".into()), field: Some("name".into()),
        operator: Some("contains".into()), value: Some(json!("world")),
    });
    assert!(cond.evaluate(&c));
}

#[test]
fn cond_result_index_field_access() {
    assert!(leaf("result[0].name", "equals", Some(json!("alice"))).evaluate(&ctx()));
    assert!(!leaf("result[1].name", "equals", Some(json!("alice"))).evaluate(&ctx()));
}

#[test]
fn cond_and_or_not_combinators() {
    let node = |and: Option<Vec<ConditionNode>>, or: Option<Vec<ConditionNode>>, not: Option<Box<ConditionNode>>| {
        WhenCondition::Cond(ConditionNode { and, or, not, step: None, field: None, operator: None, value: None })
    };
    let t = |v: i64| ConditionNode {
        and: None, or: None, not: None,
        step: Some("step1".into()), field: Some("count".into()),
        operator: Some("equals".into()), value: Some(json!(v)),
    };
    // and 全真才真
    assert!(node(Some(vec![t(42), t(42)]), None, None).evaluate(&ctx()));
    assert!(!node(Some(vec![t(42), t(0)]), None, None).evaluate(&ctx()));
    // or 任一真即真
    assert!(node(None, Some(vec![t(0), t(42)]), None).evaluate(&ctx()));
    assert!(!node(None, Some(vec![t(0), t(1)]), None).evaluate(&ctx()));
    // not 取反
    assert!(node(None, None, Some(Box::new(t(0)))).evaluate(&ctx()));
}

#[test]
fn cond_missing_step_field_operator_false() {
    let no_step = WhenCondition::Cond(ConditionNode {
        and: None, or: None, not: None,
        step: None, field: Some("count".into()),
        operator: Some("equals".into()), value: Some(json!(42)),
    });
    assert!(!no_step.evaluate(&ctx()));

    let ghost = WhenCondition::Cond(ConditionNode {
        and: None, or: None, not: None,
        step: Some("ghost".into()), field: Some("count".into()),
        operator: Some("equals".into()), value: Some(json!(42)),
    });
    assert!(!ghost.evaluate(&ctx()));
}

#[test]
fn cond_exists_operator() {
    assert!(leaf("count", "exists", None).evaluate(&ctx()));
    assert!(!leaf("nope", "exists", None).evaluate(&ctx()));
}

#[test]
fn cond_isempty_operator_variants() {
    let mut c = ctx();
    c.insert("e".into(), json!({"arr": [], "s": "", "zero": 0, "n": 1}));
    let chk = |field: &str| {
        WhenCondition::Cond(ConditionNode {
            and: None, or: None, not: None,
            step: Some("e".into()), field: Some(field.into()),
            operator: Some("isEmpty".into()), value: None,
        }).evaluate(&c)
    };
    assert!(chk("arr"));
    assert!(chk("s"));
    assert!(chk("zero"));
    assert!(!chk("n"));
    assert!(chk("missing"), "缺失字段视为空");
}

#[test]
fn cond_unknown_operator_is_false() {
    assert!(!leaf("count", "regex", Some(json!(42))).evaluate(&ctx()));
}

// ── 旧格式（Expr）──

#[test]
fn legacy_empty_condition_is_true() {
    assert!(WhenCondition::Expr(String::new()).evaluate(&ctx()));
}

#[test]
fn legacy_literal() {
    assert!(WhenCondition::Expr("true".into()).evaluate(&ctx()));
    assert!(!WhenCondition::Expr("false".into()).evaluate(&ctx()));
    assert!(!WhenCondition::Expr("whatever".into()).evaluate(&ctx()));
}

#[test]
fn legacy_var_equals_and_not_equals() {
    assert!(WhenCondition::Expr("${step1.count} == 42".into()).evaluate(&ctx()));
    assert!(!WhenCondition::Expr("${step1.count} == 0".into()).evaluate(&ctx()));
    assert!(!WhenCondition::Expr("${step1.count} != 42".into()).evaluate(&ctx()));
    assert!(WhenCondition::Expr("${step1.count} != 0".into()).evaluate(&ctx()));
}

#[test]
fn legacy_result_index_and_rows_affected() {
    assert!(WhenCondition::Expr("${step1.result[0].name} == alice".into()).evaluate(&ctx()));
    assert!(WhenCondition::Expr("${step1.rows_affected} == 5".into()).evaluate(&ctx()));
}

#[test]
fn legacy_unknown_var_is_false() {
    assert!(!WhenCondition::Expr("${ghost.field} == 1".into()).evaluate(&ctx()));
    assert!(!WhenCondition::Expr("bad.path == 1".into()).evaluate(&ctx()));
}

// ── PipelineExecutor 组装 ──

fn step_result(name: &str, success: bool) -> PipelineStepResult {
    PipelineStepResult {
        name: name.into(),
        success,
        skipped: false,
        rows_affected: 1,
        attempts: 1,
        error: None,
        output: vec![],
    }
}

#[test]
fn executor_success_assembly() {
    let r = PipelineExecutor::success(vec![step_result("a", true), step_result("b", true)]);
    assert_eq!(r.status, PipelineStatus::Completed);
    assert_eq!(r.total_steps, 2);
    assert_eq!(r.completed_steps, 2);
    assert!(r.failed_step.is_none());
    assert!(!r.error_handler_triggered);
}

#[test]
fn executor_failure_with_prior_success_is_partial() {
    let r = PipelineExecutor::failure(
        vec![step_result("a", true), step_result("b", false)],
        "b".into(),
        "boom".into(),
        true,
    );
    assert_eq!(r.status, PipelineStatus::PartiallyCompleted);
    assert_eq!(r.completed_steps, 1);
    assert_eq!(r.failed_step.as_deref(), Some("b"));
    assert_eq!(r.error.as_deref(), Some("boom"));
    assert!(r.error_handler_triggered);
}

#[test]
fn executor_failure_first_step_is_failed() {
    let r = PipelineExecutor::failure(
        vec![step_result("a", false)],
        "a".into(),
        "boom".into(),
        false,
    );
    assert_eq!(r.status, PipelineStatus::Failed);
    assert_eq!(r.completed_steps, 0);
}

// ── serde 契约 ──

#[test]
fn pipeline_step_deserializes_minimal_json() {
    let s: PipelineStep =
        serde_json::from_str(r#"{"name": "s1", "operation": "select"}"#)
            .expect("必填字段齐全即可反序列化");
    assert_eq!(s.name, "s1");
    assert_eq!(s.operation, "select");
    assert!(s.table.is_empty());
    assert!(s.filters.is_empty());
    assert!(s.when.is_none());
}

#[test]
fn when_condition_untagged_parses_both_formats() {
    let expr: WhenCondition = serde_json::from_str(r#""${a.b} == 1""#).unwrap();
    assert!(matches!(expr, WhenCondition::Expr(_)));
    let cond: WhenCondition = serde_json::from_str(
        r#"{"step": "a", "field": "b", "operator": "exists"}"#,
    )
    .unwrap();
    assert!(matches!(cond, WhenCondition::Cond(_)));
