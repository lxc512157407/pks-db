#![allow(clippy::cognitive_complexity)]
//! protocol/response_builders.rs 覆盖率驱动测试
//!
//! 对标源文件：src/protocol/response_builders.rs（DsqpResponse 扩展构造器）。
//! 覆盖目标：100%（4 个 public 方法全分支覆盖）。
//!
//! 方法清单：
//! - ok_with_pagination：在 ok() 基础上设置 page / page_size
//! - ok_with_warnings：在 ok() 基础上设置 warnings
//! - dry_run_result：valid 分支 + invalid(空 errors) + invalid(有 errors) 的
//!   错误消息格式化（单复数、截断后缀、issue 字段缺失回退 "?"）
//! - explain_result：设置 explain 执行计划

use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::response_warning::DsqpWarning;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;

// ====================================================================
// 辅助：构造一行数据
// ====================================================================

fn make_row(id: i64, name: &str) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), json!(id));
    m.insert("name".to_string(), json!(name));
    m
}

// ====================================================================
// ok_with_pagination
// ====================================================================

/// 分页响应正确设置 page / page_size，同时保留 ok() 基础字段。
#[test]
fn ok_with_pagination_sets_page_and_page_size() {
    // Arrange
    let data = vec![make_row(1, "a"), make_row(2, "b")];

    // Act
    let resp = DsqpResponse::ok_with_pagination("select", "users", data, Some(100), 2, 10);

    // Assert — 分页字段
    assert_eq!(resp.page, Some(2), "page 应为 2");
    assert_eq!(resp.page_size, Some(10), "page_size 应为 10");
    // Assert — 基础字段继承自 ok()
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "select");
    assert_eq!(resp.table, "users");
    assert_eq!(resp.total, Some(100));
    assert_eq!(resp.data.len(), 2);
    // Assert — 非分页字段保持默认
    assert_eq!(resp.error, None);
    assert_eq!(resp.error_code, None);
    assert_eq!(resp.warnings.len(), 0);
}

/// 空数据 + total=None 的分页响应边界。
#[test]
fn ok_with_pagination_empty_data_no_total() {
    // Arrange — 空数据无 total

    // Act
    let resp = DsqpResponse::ok_with_pagination("select", "t", vec![], None, 0, 0);

    // Assert
    assert_eq!(resp.data.len(), 0);
    assert_eq!(resp.total, None);
    assert_eq!(resp.page, Some(0), "page=0 边界保留");
    assert_eq!(resp.page_size, Some(0), "page_size=0 边界保留");
}

/// page/page_size 为 u64::MAX 边界值时原样保留。
#[test]
fn ok_with_pagination_max_values_preserved() {
    // Act
    let resp = DsqpResponse::ok_with_pagination("select", "t", vec![], None, u64::MAX, u64::MAX);

    // Assert
    assert_eq!(resp.page, Some(u64::MAX));
    assert_eq!(resp.page_size, Some(u64::MAX));
}

// ====================================================================
// ok_with_warnings
// ====================================================================

/// 空警告列表：warnings 字段为空 vec（非 None，因 DsqpResponse.warnings 是 Vec）。
#[test]
fn ok_with_warnings_empty_list() {
    // Act
    let resp = DsqpResponse::ok_with_warnings("select", "t", vec![], None, vec![]);

    // Assert
    assert_eq!(resp.warnings.len(), 0);
    assert_eq!(resp.status, "success");
}

/// 单条警告：warnings 正确携带 code/message/fields。
#[test]
fn ok_with_warnings_single_warning() {
    // Arrange
    let warning = DsqpWarning::ambiguous_field("name", &["users", "profiles"]);

    // Act
    let resp = DsqpResponse::ok_with_warnings("select", "t", vec![], None, vec![warning]);

    // Assert
    assert_eq!(resp.warnings.len(), 1);
    assert_eq!(resp.warnings[0].code, "AMBIGUOUS_FIELD");
    assert_eq!(
        resp.warnings[0].fields.as_ref().map(|v| v.len()),
        Some(2),
        "ambiguous_field 应携带 2 个字段路径"
    );
}

/// 多条警告：按输入顺序保留，data/total 不受影响。
#[test]
fn ok_with_warnings_multiple_preserves_order_and_data() {
    // Arrange
    let data = vec![make_row(1, "x")];
    let warnings = vec![
        DsqpWarning::ambiguous_field("id", &["a", "b"]),
        DsqpWarning::result_truncated(1000),
    ];

    // Act
    let resp = DsqpResponse::ok_with_warnings("select", "t", data, Some(500), warnings);

    // Assert
    assert_eq!(resp.warnings.len(), 2);
    assert_eq!(resp.warnings[0].code, "AMBIGUOUS_FIELD");
    assert_eq!(resp.warnings[1].code, "RESULT_TRUNCATED");
    assert_eq!(resp.data.len(), 1, "data 不受 warnings 影响");
    assert_eq!(resp.total, Some(500), "total 不受 warnings 影响");
}

// ====================================================================
// dry_run_result — valid=true
// ====================================================================

/// dry_run 校验通过：status=success，无 error，valid=Some(true)。
#[test]
fn dry_run_result_valid_true_produces_success() {
    // Act
    let resp = DsqpResponse::dry_run_result(true, vec![], vec![], "test_table");

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.valid, Some(true));
    assert_eq!(resp.error, None, "valid=true 时不应有 error");
    assert_eq!(resp.error_code, None, "valid=true 时不应有 error_code");
    assert_eq!(resp.retryable, Some(false));
    assert_eq!(resp.operation, "dry_run");
    assert_eq!(resp.data.len(), 0);
}

/// dry_run 校验通过但携带 warnings：warnings 原样保留。
#[test]
fn dry_run_result_valid_true_preserves_warnings() {
    // Arrange
    let warnings = vec![DsqpWarning::result_truncated(50)];

    // Act
    let resp = DsqpResponse::dry_run_result(true, vec![], warnings, "test_table");

    // Assert
    assert_eq!(resp.valid, Some(true));
    assert_eq!(resp.warnings.len(), 1);
    assert_eq!(resp.warnings[0].code, "RESULT_TRUNCATED");
}

// ====================================================================
// dry_run_result — valid=false, errors 为空
// ====================================================================

/// dry_run 校验失败但 errors 为空：error 为通用消息 "Validation failed"。
#[test]
fn dry_run_result_invalid_empty_errors_uses_generic_message() {
    // Act
    let resp = DsqpResponse::dry_run_result(false, vec![], vec![], "test_table");

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.valid, Some(false));
    assert_eq!(
        resp.error.as_deref(),
        Some("Validation failed"),
        "errors 为空时应使用通用错误消息"
    );
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
    assert_eq!(resp.retryable, Some(false));
}

// ====================================================================
// dry_run_result — valid=false, errors 非空（格式化分支）
// ====================================================================

/// 单条错误：使用单数 "error"（无 s），无截断后缀。
#[test]
fn dry_run_result_invalid_single_error_uses_singular() {
    // Arrange
    let errors = vec![json!({"issue": "missing field 'name'"})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert — "1 error" 单数
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(
        msg.contains("1 error)"),
        "单数应为 'error' 而非 'errors'，实际: {}",
        msg
    );
    assert!(
        msg.contains("missing field 'name'"),
        "应包含 issue 详情: {}",
        msg
    );
    assert!(!msg.contains("more"), "单条错误不应有截断后缀: {}", msg);
}

/// 两条错误：使用复数 "errors"。
#[test]
fn dry_run_result_invalid_two_errors_uses_plural() {
    // Arrange
    let errors = vec![json!({"issue": "err1"}), json!({"issue": "err2"})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert — "2 errors" 复数
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(
        msg.contains("2 errors)"),
        "复数应为 'errors'，实际: {}",
        msg
    );
    assert!(msg.contains("err1"), "应包含 err1: {}", msg);
    assert!(msg.contains("err2"), "应包含 err2: {}", msg);
    assert!(
        msg.contains("err1; err2"),
        "多条错误应用 '; ' 分隔: {}",
        msg
    );
}

/// 恰好 5 条错误：全部展示，无截断后缀（边界：max_detail=5）。
#[test]
fn dry_run_result_five_errors_shows_all_no_truncation() {
    // Arrange
    let errors: Vec<Value> = (1..=5)
        .map(|i| json!({"issue": format!("e{}", i)}))
        .collect();

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("5 errors)"), "应为 5 errors: {}", msg);
    assert!(!msg.contains("more"), "恰好 5 条不应有截断后缀: {}", msg);
    // 全部 5 条详情都应出现
    for i in 1..=5 {
        assert!(msg.contains(&format!("e{}", i)), "应包含 e{}: {}", i, msg);
    }
}

/// 6 条错误：仅展示前 5 条，后缀 "(…+1 more)"。
#[test]
fn dry_run_result_six_errors_truncates_with_suffix() {
    // Arrange
    let errors: Vec<Value> = (1..=6)
        .map(|i| json!({"issue": format!("e{}", i)}))
        .collect();

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("6 errors)"), "应为 6 errors: {}", msg);
    assert!(
        msg.contains("+1 more"),
        "6 条应截断为 5 条 + 后缀 '+1 more': {}",
        msg
    );
    // 前 5 条展示，第 6 条不展示（join("; ") 仅在元素间插入分号，末尾无分号）
    for i in 1..=5 {
        assert!(msg.contains(&format!("e{}", i)), "应展示 e{}: {}", i, msg);
    }
    assert!(!msg.contains("e6"), "第 6 条不应展示: {}", msg);
}

/// 10 条错误：后缀 "+5 more"。
#[test]
fn dry_run_result_ten_errors_truncates_correctly() {
    // Arrange
    let errors: Vec<Value> = (1..=10)
        .map(|i| json!({"issue": format!("e{}", i)}))
        .collect();

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(
        msg.contains("+5 more"),
        "10 条应截断为 5 条 + 后缀 '+5 more': {}",
        msg
    );
}

/// 错误对象缺少 "issue" 字段：回退为 "?"。
#[test]
fn dry_run_result_missing_issue_field_falls_back_to_question_mark() {
    // Arrange — 错误对象没有 "issue" 键
    let errors = vec![json!({"detail": "something"})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("[?]"), "缺少 issue 字段应回退为 '?': {}", msg);
}

/// 错误对象 "issue" 值非字符串（如数字）：回退为 "?"。
#[test]
fn dry_run_result_non_string_issue_falls_back_to_question_mark() {
    // Arrange — issue 值为数字
    let errors = vec![json!({"issue": 42})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("[?]"), "非字符串 issue 应回退为 '?': {}", msg);
}

/// dry_run 校验失败时携带 warnings：warnings 原样保留。
#[test]
fn dry_run_result_invalid_preserves_warnings() {
    // Arrange
    let warnings = vec![DsqpWarning::ambiguous_field("x", &["a", "b"])];
    let errors = vec![json!({"issue": "bad"})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, warnings, "test_table");

    // Assert
    assert_eq!(resp.warnings.len(), 1);
    assert_eq!(resp.warnings[0].code, "AMBIGUOUS_FIELD");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
}

// ====================================================================
// explain_result
// ====================================================================

/// explain 执行计划：explain 字段携带 plan，status=success，data 为空。
#[test]
fn explain_result_sets_plan_and_success_status() {
    // Arrange
    let plan = json!({
        "steps": ["scan", "filter", "project"],
        "cost": 42
    });

    // Act
    let resp = DsqpResponse::explain_result("select", "users", plan);

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "select");
    assert_eq!(resp.table, "users");
    assert_eq!(resp.data.len(), 0, "explain 不应携带 data");
    assert!(resp.explain.is_some(), "explain 应为 Some");
    let explain = resp.explain.as_ref().expect("explain 应存在");
    assert_eq!(explain["cost"], json!(42));
    assert_eq!(
        explain["steps"].as_array().map(|a| a.len()),
        Some(3),
        "plan steps 应保留"
    );
    // Assert — 非相关字段保持默认
    assert_eq!(resp.error, None);
    assert_eq!(resp.valid, None);
    assert_eq!(resp.total, None);
    assert_eq!(resp.warnings.len(), 0);
}

/// explain 携带空 plan Value::Null。
#[test]
fn explain_result_null_plan_preserved() {
    // Act
    let resp = DsqpResponse::explain_result("select", "t", Value::Null);

    // Assert
    assert_eq!(resp.explain, Some(Value::Null));
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// ok_with_pagination 恒定设置 page 和 page_size 为传入值。
    #[test]
    fn pagination_always_sets_page_and_size(
        page in 0u64..100_000,
        page_size in 1u64..1000
    ) {
        let resp = DsqpResponse::ok_with_pagination("select", "t", vec![], None, page, page_size);
        prop_assert_eq!(resp.page, Some(page));
        prop_assert_eq!(resp.page_size, Some(page_size));
        prop_assert_eq!(resp.status, "success");
    }

    /// dry_run_result(valid=true) 恒定产生 status=success 且无 error。
    #[test]
    fn dry_run_valid_always_success(
        n_warnings in 0usize..5
    ) {
        let warnings: Vec<DsqpWarning> = (0..n_warnings)
            .map(|i| DsqpWarning::result_truncated(i * 10))
            .collect();
        let resp = DsqpResponse::dry_run_result(true, vec![], warnings, "test_table");
        prop_assert_eq!(resp.status, "success");
        prop_assert_eq!(resp.valid, Some(true));
        prop_assert_eq!(resp.error, None);
        prop_assert_eq!(resp.warnings.len(), n_warnings);
    }

    /// dry_run_result(valid=false) 的 error 消息恒定包含错误计数。
    #[test]
    fn dry_run_invalid_error_contains_count(
        n in 1usize..20
    ) {
        let errors: Vec<Value> = (0..n).map(|i| json!({"issue": format!("e{}", i)})).collect();
        let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");
        let msg = resp.error.as_deref().expect("应有 error");
        let expected_count_str = format!("{} error", n);
        prop_assert!(
            msg.contains(&expected_count_str),
            "消息应包含 '{}': {}",
            expected_count_str,
            msg
        );
        prop_assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
    }

    /// explain_result 恒定设置 explain=Some(plan) 且 status=success。
    #[test]
    fn explain_always_sets_plan(cost in 0u64..1_000_000) {
        let plan = json!({"cost": cost});
        let resp = DsqpResponse::explain_result("select", "t", plan);
        prop_assert_eq!(resp.status, "success");
        prop_assert!(resp.explain.is_some());
        prop_assert_eq!(resp.explain.as_ref().unwrap()["cost"].as_u64(), Some(cost));
    }
}
