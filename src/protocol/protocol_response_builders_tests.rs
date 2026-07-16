/// 覆盖率驱动测试：src/protocol/response_builders.rs
///
/// 测试 DsqpResponse 的扩展构造方法：
/// - ok_with_pagination: 分页响应构造
/// - ok_with_warnings: 警告响应构造
/// - dry_run_result: 校验结果响应（含错误详情截断逻辑）
/// - explain_result: 执行计划响应
use crate::protocol::{DsqpResponse, DsqpWarning, DsqpErrorCode};
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// ok_with_pagination: 真实的分页场景测试
// =========================================================================

#[test]
fn ok_with_pagination_basic_scenario() {
    // AAA: 测试真实分页场景
    // Arrange: 准备分页数据
    let data = vec![
        {
            let mut row = HashMap::new();
            row.insert("id".into(), json!(1));
            row.insert("name".into(), json!("Alice"));
            row
        },
        {
            let mut row = HashMap::new();
            row.insert("id".into(), json!(2));
            row.insert("name".into(), json!("Bob"));
            row
        },
    ];

    // Act: 构造分页响应
    let response = DsqpResponse::ok_with_pagination(
        "select",
        "users",
        data.clone(),
        Some(100), // total records
        1,          // current page
        10,         // page size
    );

    // Assert: 验证分页信息正确设置
    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "select");
    assert_eq!(response.table, "users");
    assert_eq!(response.data.len(), 2);
    assert_eq!(response.total, Some(100));
    assert_eq!(response.page, Some(1));
    assert_eq!(response.page_size, Some(10));
    assert!(response.error.is_none());
}

#[test]
fn ok_with_pagination_empty_results() {
    // AAA: 测试空结果集分页（真实场景）
    let empty_data: Vec<HashMap<String, serde_json::Value>> = vec![];

    let response = DsqpResponse::ok_with_pagination(
        "select",
        "users",
        empty_data,
        Some(0),
        1,
        10,
    );

    assert_eq!(response.data.len(), 0);
    assert_eq!(response.total, Some(0));
    assert_eq!(response.page, Some(1));
    assert_eq!(response.page_size, Some(10));
    assert!(response.error.is_none());
}

// =========================================================================
// ok_with_warnings: 真实警告场景测试
// =========================================================================

#[test]
fn ok_with_warnings_deprecated_field_warning() {
    // AAA: 测试使用已弃用字段的警告场景
    let mut data = vec![];
    let mut row = HashMap::new();
    row.insert("result".into(), json!(42));
    data.push(row);

    let warnings = vec![
        DsqpWarning {
            code: "DEPRECATED_FIELD".to_string(),
            message: "Field 'old_field' is deprecated, use 'new_field' instead".to_string(),
            fields: Some(vec!["old_field".to_string()]),
        }
    ];

    let response = DsqpResponse::ok_with_warnings(
        "select",
        "users",
        data,
        Some(1),
        warnings,
    );

    assert_eq!(response.status, "success");
    assert_eq!(response.warnings.len(), 1);
    assert!(response.error.is_none());
}

#[test]
fn ok_with_warnings_multiple_warnings() {
    // AAA: 测试多个警告同时存在的场景
    let data = vec![];
    let warnings = vec![
        DsqpWarning {
            code: "PERFORMANCE_HINT".to_string(),
            message: "Consider adding index".to_string(),
            fields: None,
        },
        DsqpWarning {
            code: "DEPRECATED_FIELD".to_string(),
            message: "Old API is deprecated, use new API instead".to_string(),
            fields: Some(vec!["old_api".to_string()]),
        },
    ];

    let response = DsqpResponse::ok_with_warnings(
        "select",
        "users",
        data,
        Some(0),
        warnings.clone(),
    );

    assert_eq!(response.status, "success");
    assert_eq!(response.warnings.len(), 2);
}

// =========================================================================
// dry_run_result: 真实校验场景测试（含错误截断逻辑）
// =========================================================================

#[test]
fn dry_run_result_valid_request_no_errors() {
    // AAA: 测试合法请求的 dry run（真实场景）
    let response = DsqpResponse::dry_run_result(
        true,  // valid
        vec![], // no errors
        vec![], // no warnings
    );

    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "dry_run");
    assert_eq!(response.valid, Some(true));
    assert!(response.error.is_none());
    assert!(response.error_code.is_none());
}

#[test]
fn dry_run_result_invalid_with_single_error() {
    // AAA: 测试单个错误的校验失败（真实场景）
    let errors = vec![json!({
        "issue": "Invalid field type",
        "field": "age",
        "expected": "integer"
    })];

    let response = DsqpResponse::dry_run_result(
        false,     // invalid
        errors,
        vec![],    // no warnings
    );

    assert_eq!(response.status, "error");
    assert_eq!(response.valid, Some(false));
    assert_eq!(response.error_code, Some(DsqpErrorCode::InvalidRequest));

    let error_msg = response.error.unwrap();
    assert!(error_msg.contains("Validation failed"));
    assert!(error_msg.contains("1 error")); // singular
    assert!(error_msg.contains("Invalid field type"));
    assert!(error_msg.contains("age")); // field name
}

#[test]
fn dry_run_result_invalid_with_multiple_errors_no_truncation() {
    // AAA: 测试多个错误但不超过截断阈值（≤5个）
    let errors = vec![
        json!({"issue": "Error 1"}),
        json!({"issue": "Error 2"}),
        json!({"issue": "Error 3"}),
    ];

    let response = DsqpResponse::dry_run_result(
        false,
        errors,
        vec![],
    );

    assert_eq!(response.status, "error");
    let error_msg = response.error.unwrap();
    assert!(error_msg.contains("3 errors")); // plural
    assert!(error_msg.contains("Error 1"));
    assert!(error_msg.contains("Error 2"));
    assert!(error_msg.contains("Error 3"));
    assert!(!error_msg.contains("…+"), "Should not show truncation for ≤5 errors");
}

#[test]
fn dry_run_result_invalid_with_many_errors_truncation() {
    // AAA: 测试大量错误时的截断逻辑（>5个，真实场景）
    let errors = (0..10).map(|i| {
        json!({"issue": format!("Validation issue {}", i)})
    }).collect::<Vec<_>>();

    let response = DsqpResponse::dry_run_result(
        false,
        errors,
        vec![],
    );

    assert_eq!(response.status, "error");
    let error_msg = response.error.unwrap();
    assert!(error_msg.contains("10 errors"));
    assert!(error_msg.contains("Validation issue 0")); // first 5 shown
    assert!(error_msg.contains("Validation issue 4"));
    assert!(!error_msg.contains("Validation issue 6")); // after truncation
    assert!(error_msg.contains("…+5 more"), "Should show truncation indicator");
}

#[test]
fn dry_run_result_invalid_empty_errors_generic_message() {
    // AAA: 测试校验失败但错误列表为空的边界情况
    let response = DsqpResponse::dry_run_result(
        false,      // invalid
        vec![],     // empty errors (edge case)
        vec![],
    );

    assert_eq!(response.status, "error");
    let error_msg = response.error.unwrap();
    assert_eq!(error_msg, "Validation failed");
    assert!(response.error_code.is_some());
}

#[test]
fn dry_run_result_with_warnings_included() {
    // AAA: 测试警告在校验结果中正确传递
    let warnings = vec![
        DsqpWarning {
            code: "PERFORMANCE_HINT".to_string(),
            message: "Query may be slow".to_string(),
            fields: None,
        },
    ];

    let response = DsqpResponse::dry_run_result(
        true,
        vec![],
        warnings.clone(),
    );

    assert_eq!(response.status, "success");
    assert_eq!(response.warnings.len(), 1);
    assert!(response.error.is_none());
}

#[test]
fn dry_run_result_error_without_issue_field() {
    // AAA: 测试错误对象缺少 issue 字段的边界情况
    let errors = vec![
        json!({"field": "unknown"}), // no "issue" field
        json!({"issue": "Normal error"}),
    ];

    let response = DsqpResponse::dry_run_result(
        false,
        errors,
        vec![],
    );

    let error_msg = response.error.unwrap();
    assert!(error_msg.contains("?"), "Should show placeholder for missing issue");
    assert!(error_msg.contains("Normal error"));
}

// =========================================================================
// explain_result: 真实执行计划场景测试
// =========================================================================

#[test]
fn explain_result_basic_plan() {
    // AAA: 测试基本执行计划响应
    let plan = json!({
        "scan_type": "index_scan",
        "index_used": "idx_user_id",
        "estimated_rows": 1000
    });

    let response = DsqpResponse::explain_result(
        "select",
        "users",
        plan.clone(),
    );

    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "select");
    assert_eq!(response.table, "users");
    assert_eq!(response.explain, Some(plan));
    assert!(response.error.is_none());
    assert_eq!(response.data.len(), 0); // explain should have no data
}

#[test]
fn explain_result_complex_plan() {
    // AAA: 测试复杂执行计划（包含多步骤）
    let plan = json!({
        "steps": [
            {"type": "filter", "condition": "age > 18"},
            {"type": "index_scan", "index": "idx_age"},
            {"type": "sort", "order_by": "name"}
        ],
        "estimated_cost": 123.45
    });

    let response = DsqpResponse::explain_result("select", "users", plan.clone());

    assert_eq!(response.status, "success");
    assert_eq!(response.explain, Some(plan));
    assert!(response.error.is_none());
}

// =========================================================================
// proptest 不变量（铁律 29）
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：分页响应应该保持数据完整性
    #[test]
    fn prop_pagination_preserves_data_integrity(
        page_size in 1u64..100u64,
        total in 0u64..1000u64,
    ) {
        let data: Vec<HashMap<String, serde_json::Value>> = vec![];
        let response = DsqpResponse::ok_with_pagination(
            "select", "test", data, Some(total), 1, page_size
        );

        prop_assert_eq!(response.total, Some(total));
        prop_assert_eq!(response.page_size, Some(page_size));
        prop_assert!(response.error.is_none());
    }

    /// 不变量：错误详情截断不应超过5条显示
    #[test]
    fn prop_error_truncation_limit(error_count in 6usize..100usize) {
        let errors = (0..error_count).map(|_| json!({"issue": "error"})).collect();
        let response = DsqpResponse::dry_run_result(false, errors, vec![]);

        let error_msg = response.error.unwrap();
        prop_assert!(error_msg.contains("…+"), "Should show truncation for >5 errors");
    }

    /// 不变量：explain 响应不应包含数据行
    #[test]
    fn prop_explain_no_data(plan in "[a-z]{10}") {
        let plan = json!({"query": plan});
        let response = DsqpResponse::explain_result("select", "test", plan);

        prop_assert_eq!(response.data.len(), 0);
        prop_assert!(response.explain.is_some());
        prop_assert!(response.error.is_none());
    }
}

// =========================================================================
// 边界条件测试
// =========================================================================

#[test]
fn pagination_boundary_max_page_size() {
    // 测试分页边界：最大页面大小
    let response = DsqpResponse::ok_with_pagination(
        "select", "test", vec![], Some(0), 1, u64::MAX
    );

    assert_eq!(response.page_size, Some(u64::MAX));
}

#[test]
fn pagination_boundary_zero_page() {
    // 测试分页边界：第0页（可能被视为无效输入）
    let response = DsqpResponse::ok_with_pagination(
        "select", "test", vec![], Some(0), 0, 10
    );

    assert_eq!(response.page, Some(0));
}

#[test]
fn dry_run_boundary_single_issue_plural_handling() {
    // 测试单数/复数错误消息边界
    let single_error = vec![json!({"issue": "only one issue"})];
    let response = DsqpResponse::dry_run_result(false, single_error, vec![]);

    let error_msg = response.error.unwrap();
    assert!(error_msg.contains("1 error"), "Should use singular form");
    assert!(!error_msg.contains("1 errors"));
}

#[test]
fn dry_run_boundary_exact_five_errors_no_truncation() {
    // 测试边界：正好5个错误时不截断
    let errors = (0..5).map(|i| json!({"issue": format!("error {}", i)})).collect();
    let response = DsqpResponse::dry_run_result(false, errors, vec![]);

    let error_msg = response.error.unwrap();
    assert!(!error_msg.contains("…+"), "Exactly 5 errors should not trigger truncation");
}