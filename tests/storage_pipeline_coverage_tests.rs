//! Pipeline 工作流引擎覆盖率测试
//!
//! 覆盖 src/storage/pipeline.rs（162 行）全部公开 API。

use pks_db::storage::pipeline::{
    ErrorPolicy, PipelineExecutor, PipelineResult, PipelineStatus, PipelineStep,
    PipelineStepResult, RepeatPolicy, RetryPolicy,
};
use serde_json::Value;
use std::collections::HashMap;

// ═══════════════════════════════════════════════════════════════════
// RetryPolicy 测试
// ═══════════════════════════════════════════════════════════════════

/// RetryPolicy serde 往返
#[test]
fn retry_policy_serde_roundtrip() {
    let rp = RetryPolicy {
        max_attempts: 3,
        delay_ms: 100,
    };
    let json = serde_json::to_string(&rp).expect("序列化失败");
    let restored: RetryPolicy = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.max_attempts, 3);
    assert_eq!(restored.delay_ms, 100);
}

/// delay_ms 默认 0（#[serde(default)]）
#[test]
fn retry_policy_delay_ms_defaults_to_zero() {
    let json = r#"{"max_attempts":5}"#;
    let rp: RetryPolicy = serde_json::from_str(json).expect("反序列化失败");
    assert_eq!(rp.max_attempts, 5);
    assert_eq!(rp.delay_ms, 0, "缺失 delay_ms 应默认为 0");
}

/// Clone + Debug
#[test]
fn retry_policy_clone_and_debug() {
    let rp = RetryPolicy {
        max_attempts: 2,
        delay_ms: 50,
    };
    let cloned = rp.clone();
    assert_eq!(cloned.max_attempts, rp.max_attempts);
    assert_eq!(cloned.delay_ms, rp.delay_ms);
    let debug = format!("{:?}", rp);
    assert!(debug.contains("RetryPolicy"));
}

// ═══════════════════════════════════════════════════════════════════
// RepeatPolicy 测试
// ═══════════════════════════════════════════════════════════════════

/// RepeatPolicy serde 往返
#[test]
fn repeat_policy_serde_roundtrip() {
    let rp = RepeatPolicy {
        max: 10,
        until: Some("{$rows_affected} < 100".to_string()),
    };
    let json = serde_json::to_string(&rp).expect("序列化失败");
    let restored: RepeatPolicy = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.max, 10);
    assert_eq!(restored.until.as_deref(), Some("{$rows_affected} < 100"));
}

/// until 默认 None（#[serde(default)]）
#[test]
fn repeat_policy_until_defaults_to_none() {
    let json = r#"{"max":3}"#;
    let rp: RepeatPolicy = serde_json::from_str(json).expect("反序列化失败");
    assert_eq!(rp.max, 3);
    assert!(rp.until.is_none(), "缺失 until 应默认为 None");
}

/// Clone + Debug
#[test]
fn repeat_policy_clone_and_debug() {
    let rp = RepeatPolicy {
        max: 5,
        until: None,
    };
    let cloned = rp.clone();
    assert_eq!(cloned.max, rp.max);
    let debug = format!("{:?}", rp);
    assert!(debug.contains("RepeatPolicy"));
}

// ═══════════════════════════════════════════════════════════════════
// ErrorPolicy 测试
// ═══════════════════════════════════════════════════════════════════

/// Default 为 FailFast
#[test]
fn error_policy_default_is_fail_fast() {
    let ep: ErrorPolicy = Default::default();
    assert_eq!(ep, ErrorPolicy::FailFast);
}

/// 3 变体 serde snake_case 往返
#[test]
fn error_policy_all_variants_serde() {
    let cases = vec![
        (ErrorPolicy::FailFast, r#""fail_fast""#),
        (ErrorPolicy::Continue, r#""continue""#),
        (ErrorPolicy::Abort, r#""abort""#),
    ];
    for (ep, expected) in &cases {
        let json = serde_json::to_string(ep).expect("序列化失败");
        assert_eq!(json, *expected);
        let back: ErrorPolicy = serde_json::from_str(expected).expect("反序列化失败");
        assert_eq!(back, *ep);
    }
}

/// PartialEq
#[test]
fn error_policy_partial_eq() {
    assert_eq!(ErrorPolicy::FailFast, ErrorPolicy::FailFast);
    assert_ne!(ErrorPolicy::FailFast, ErrorPolicy::Continue);
    assert_ne!(ErrorPolicy::Abort, ErrorPolicy::Continue);
}

/// Clone + Debug
#[test]
fn error_policy_clone_debug() {
    let ep = ErrorPolicy::Abort;
    assert_eq!(ep.clone(), ErrorPolicy::Abort);
    assert!(format!("{:?}", ep).contains("Abort"));
}

// ═══════════════════════════════════════════════════════════════════
// PipelineStep 测试
// ═══════════════════════════════════════════════════════════════════

/// PipelineStep 全字段 serde 往返
#[test]
fn pipeline_step_full_fields_serde() {
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), Value::String("active".to_string()));
    let mut data = HashMap::new();
    data.insert("name".to_string(), Value::String("test".to_string()));

    let step = PipelineStep {
        name: "step1".to_string(),
        operation: "insert".to_string(),
        table: "users".to_string(),
        filters,
        data,
        when: None,
        retry: Some(RetryPolicy {
            max_attempts: 3,
            delay_ms: 0,
        }),
        repeat: None,
        vector: Some(vec![1.0, 2.0, 3.0]),
        query_text: Some("search text".to_string()),
    };
    let json = serde_json::to_string(&step).expect("序列化失败");
    let restored: PipelineStep = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.name, "step1");
    assert_eq!(restored.operation, "insert");
    assert_eq!(restored.table, "users");
    assert_eq!(restored.filters.get("status").unwrap(), "active");
    assert_eq!(restored.data.get("name").unwrap(), "test");
    assert!(restored.when.is_none());
    assert!(restored.retry.is_some());
    assert_eq!(restored.retry.unwrap().max_attempts, 3);
    assert!(restored.repeat.is_none());
    assert_eq!(restored.vector, Some(vec![1.0, 2.0, 3.0]));
    assert_eq!(restored.query_text.as_deref(), Some("search text"));
}

/// PipelineStep 最小字段 serde（#[serde(default)] 字段省略）
#[test]
fn pipeline_step_minimal_fields_defaults() {
    let json = r#"{"name":"s","operation":"query"}"#;
    let step: PipelineStep = serde_json::from_str(json).expect("反序列化失败");
    assert_eq!(step.name, "s");
    assert_eq!(step.operation, "query");
    assert!(step.table.is_empty(), "table 默认空字符串");
    assert!(step.filters.is_empty());
    assert!(step.data.is_empty());
    assert!(step.when.is_none());
    assert!(step.retry.is_none());
    assert!(step.repeat.is_none());
    assert!(step.vector.is_none());
    assert!(step.query_text.is_none());
}

/// Clone + Debug
#[test]
fn pipeline_step_clone_debug() {
    let step = PipelineStep {
        name: "s".to_string(),
        operation: "query".to_string(),
        table: "t".to_string(),
        filters: HashMap::new(),
        data: HashMap::new(),
        when: None,
        retry: None,
        repeat: None,
        vector: None,
        query_text: None,
    };
    let cloned = step.clone();
    assert_eq!(cloned.name, step.name);
    let debug = format!("{:?}", step);
    assert!(debug.contains("PipelineStep"));
}

// ═══════════════════════════════════════════════════════════════════
// PipelineStatus 测试
// ═══════════════════════════════════════════════════════════════════

/// 3 变体 serde snake_case 往返
#[test]
fn pipeline_status_all_variants_serde() {
    let cases = vec![
        (PipelineStatus::Completed, r#""completed""#),
        (PipelineStatus::Failed, r#""failed""#),
        (
            PipelineStatus::PartiallyCompleted,
            r#""partially_completed""#,
        ),
    ];
    for (status, expected) in &cases {
        let json = serde_json::to_string(status).expect("序列化失败");
        assert_eq!(json, *expected);
        let back: PipelineStatus = serde_json::from_str(expected).expect("反序列化失败");
        assert_eq!(back, *status);
    }
}

/// PartialEq
#[test]
fn pipeline_status_partial_eq() {
    assert_eq!(PipelineStatus::Completed, PipelineStatus::Completed);
    assert_ne!(PipelineStatus::Completed, PipelineStatus::Failed);
}

// ═══════════════════════════════════════════════════════════════════
// PipelineStepResult 测试
// ═══════════════════════════════════════════════════════════════════

/// PipelineStepResult serde 往返
#[test]
fn pipeline_step_result_serde_roundtrip() {
    let sr = PipelineStepResult {
        name: "step-a".to_string(),
        success: true,
        skipped: false,
        rows_affected: 100,
        attempts: 1,
        error: None,
        output: vec![Value::String("result".to_string())],
    };
    let json = serde_json::to_string(&sr).expect("序列化失败");
    let restored: PipelineStepResult = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.name, "step-a");
    assert!(restored.success);
    assert!(!restored.skipped);
    assert_eq!(restored.rows_affected, 100);
    assert_eq!(restored.attempts, 1);
    assert!(restored.error.is_none());
    assert_eq!(restored.output.len(), 1);
}

/// output 默认空（#[serde(default)]）
#[test]
fn pipeline_step_result_output_defaults_empty() {
    let json = r#"{"name":"s","success":false,"skipped":true,"rows_affected":0,"attempts":3,"error":"fail"}"#;
    let sr: PipelineStepResult = serde_json::from_str(json).expect("反序列化失败");
    assert!(sr.output.is_empty(), "缺失 output 应默认为空 Vec");
    assert_eq!(sr.error.as_deref(), Some("fail"));
}

/// 失败步骤的字段
#[test]
fn pipeline_step_result_failed_step() {
    let sr = PipelineStepResult {
        name: "bad-step".to_string(),
        success: false,
        skipped: false,
        rows_affected: 0,
        attempts: 3,
        error: Some("timeout".to_string()),
        output: vec![],
    };
    assert!(!sr.success);
    assert_eq!(sr.attempts, 3);
    assert_eq!(sr.error.as_deref(), Some("timeout"));
}

// ═══════════════════════════════════════════════════════════════════
// PipelineResult 测试
// ═══════════════════════════════════════════════════════════════════

/// PipelineResult serde 往返（成功）
#[test]
fn pipeline_result_success_serde() {
    let pr = PipelineResult {
        status: PipelineStatus::Completed,
        total_steps: 3,
        completed_steps: 3,
        failed_step: None,
        error: None,
        error_handler_triggered: false,
        step_results: vec![PipelineStepResult {
            name: "s1".to_string(),
            success: true,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        }],
    };
    let json = serde_json::to_string(&pr).expect("序列化失败");
    let restored: PipelineResult = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.status, PipelineStatus::Completed);
    assert_eq!(restored.total_steps, 3);
    assert_eq!(restored.completed_steps, 3);
    assert!(restored.failed_step.is_none());
    assert!(restored.error.is_none());
}

/// PipelineResult serde 往返（失败）
#[test]
fn pipeline_result_failure_serde() {
    let pr = PipelineResult {
        status: PipelineStatus::PartiallyCompleted,
        total_steps: 5,
        completed_steps: 2,
        failed_step: Some("step3".to_string()),
        error: Some("timeout".to_string()),
        error_handler_triggered: true,
        step_results: vec![],
    };
    let json = serde_json::to_string(&pr).expect("序列化失败");
    let restored: PipelineResult = serde_json::from_str(&json).expect("反序列化失败");
    assert_eq!(restored.status, PipelineStatus::PartiallyCompleted);
    assert_eq!(restored.failed_step.as_deref(), Some("step3"));
    assert!(restored.error_handler_triggered);
}

// ═══════════════════════════════════════════════════════════════════
// PipelineExecutor 测试
// ═══════════════════════════════════════════════════════════════════

/// evaluate_condition 委托给 WhenCondition::evaluate
#[test]
fn pipeline_executor_evaluate_condition_delegates() {
    use pks_db::storage::pipeline_condition::{ConditionNode, WhenCondition};

    // context key = step 名，value = 该步骤的结果 JSON object
    let mut ctx = HashMap::new();
    let mut step_data = serde_json::Map::new();
    step_data.insert("success".to_string(), Value::Bool(true));
    ctx.insert("step1".to_string(), Value::Object(step_data));

    // 构造条件：step1.status equals "success"
    let cond = WhenCondition::Cond(ConditionNode {
        and: None,
        or: None,
        not: None,
        step: Some("step1".to_string()),
        field: Some("status".to_string()),
        operator: Some("equals".to_string()),
        value: Some(Value::String("success".to_string())),
    });
    assert!(
        PipelineExecutor::evaluate_condition(&cond, &ctx),
        "status=success 匹配条件应为 true"
    );

    // 不匹配：step1 不存在
    let empty_ctx: HashMap<String, Value> = HashMap::new();
    assert!(
        !PipelineExecutor::evaluate_condition(&cond, &empty_ctx),
        "空 context 条件应为 false"
    );
}

/// success() 创建 Completed 结果
#[test]
fn pipeline_executor_success_creates_completed() {
    let steps = vec![
        PipelineStepResult {
            name: "s1".to_string(),
            success: true,
            skipped: false,
            rows_affected: 10,
            attempts: 1,
            error: None,
            output: vec![],
        },
        PipelineStepResult {
            name: "s2".to_string(),
            success: true,
            skipped: false,
            rows_affected: 5,
            attempts: 1,
            error: None,
            output: vec![],
        },
    ];
    let result = PipelineExecutor::success(steps);
    assert_eq!(result.status, PipelineStatus::Completed);
    assert_eq!(result.total_steps, 2);
    assert_eq!(result.completed_steps, 2);
    assert!(result.failed_step.is_none());
    assert!(result.error.is_none());
    assert!(!result.error_handler_triggered);
    assert_eq!(result.step_results.len(), 2);
}

/// success() 空步骤
#[test]
fn pipeline_executor_success_empty_steps() {
    let result = PipelineExecutor::success(vec![]);
    assert_eq!(result.status, PipelineStatus::Completed);
    assert_eq!(result.total_steps, 0);
    assert_eq!(result.completed_steps, 0);
    assert!(result.step_results.is_empty());
}

/// failure() 无成功步骤 → Failed
#[test]
fn pipeline_executor_failure_no_completed_is_failed() {
    let steps = vec![PipelineStepResult {
        name: "s1".to_string(),
        success: false,
        skipped: false,
        rows_affected: 0,
        attempts: 3,
        error: Some("crash".to_string()),
        output: vec![],
    }];
    let result = PipelineExecutor::failure(steps, "s1".to_string(), "crash".to_string(), false);
    assert_eq!(result.status, PipelineStatus::Failed);
    assert_eq!(result.completed_steps, 0);
    assert_eq!(result.failed_step.as_deref(), Some("s1"));
    assert!(!result.error_handler_triggered);
}

/// failure() 部分成功 → PartiallyCompleted
#[test]
fn pipeline_executor_failure_partial_is_partially_completed() {
    let steps = vec![
        PipelineStepResult {
            name: "s1".to_string(),
            success: true,
            skipped: false,
            rows_affected: 1,
            attempts: 1,
            error: None,
            output: vec![],
        },
        PipelineStepResult {
            name: "s2".to_string(),
            success: false,
            skipped: false,
            rows_affected: 0,
            attempts: 2,
            error: Some("timeout".to_string()),
            output: vec![],
        },
    ];
    let result = PipelineExecutor::failure(steps, "s2".to_string(), "timeout".to_string(), true);
    assert_eq!(result.status, PipelineStatus::PartiallyCompleted);
    assert_eq!(result.total_steps, 2);
    assert_eq!(result.completed_steps, 1);
    assert!(result.error_handler_triggered);
}
