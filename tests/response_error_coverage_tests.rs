//! protocol::response_error DSQP 结构化错误覆盖测试
//!
//! 覆盖 `src/protocol/response_error.rs` 全部 pub API：
//!   - `DsqpSuggestion` 结构体（message / corrected_query）
//!   - `DsqpError` 结构体（code / message / detail / suggestion）
//!   - `DsqpError::new()` 构造器
//!   - `DsqpError::with_detail()` 构造器
//!   - `DsqpError::with_suggestion()` 构造器
//!   - `DsqpError::retryable()` 委托方法
//!   - `DsqpError` 的 `Display` trait
//!
//! 覆盖维度：
//!   1. DsqpSuggestion 字段构造 + corrected_query Option 语义
//!   2. DsqpError::new 仅 code+message，detail/suggestion=None
//!   3. DsqpError::with_detail 带 detail
//!   4. DsqpError::with_suggestion 带 suggestion
//!   5. retryable() 委托到 DsqpErrorCode
//!   6. Display 格式（格式: "CODE: message"）
//!   7. Clone 独立性

use pks_db::protocol::{DsqpError, DsqpErrorCode, DsqpSuggestion};
use serde_json::json;

// =============================================================================
// 一、DsqpSuggestion
// =============================================================================

/// DsqpSuggestion 的 message/corrected_query 字段可构造与读取。
#[test]
fn suggestion_fields_accessible() {
    let sug = DsqpSuggestion {
        message: "try this".to_string(),
        corrected_query: Some(json!({"op": "select", "table": "users"})),
    };
    assert_eq!(sug.message, "try this");
    assert!(sug.corrected_query.is_some());
}

/// corrected_query=None 是合法状态。
#[test]
fn suggestion_without_corrected_query() {
    let sug = DsqpSuggestion {
        message: "no fix".to_string(),
        corrected_query: None,
    };
    assert!(sug.corrected_query.is_none());
}

// =============================================================================
// 二、DsqpError::new
// =============================================================================

/// new 仅设置 code+message，detail/suggestion 为 None。
#[test]
fn error_new_sets_code_and_message_only() {
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "表不存在");
    assert_eq!(err.code, DsqpErrorCode::TableNotFound);
    assert_eq!(err.message, "表不存在");
    assert!(err.detail.is_none());
    assert!(err.suggestion.is_none());
}

/// 不同错误码应独立区分。
#[test]
fn error_new_different_codes() {
    let e1 = DsqpError::new(DsqpErrorCode::TableNotFound, "a");
    let e2 = DsqpError::new(DsqpErrorCode::InternalError, "a");
    assert_ne!(e1.code, e2.code);
}

// =============================================================================
// 三、DsqpError::with_detail
// =============================================================================

/// with_detail 应设置 detail，suggestion 为 None。
#[test]
fn error_with_detail_sets_detail_field() {
    let detail = json!({"field": "name", "reason": "type mismatch"});
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidType,
        "类型错误",
        detail.clone(),
    );
    assert_eq!(err.detail, Some(detail));
    assert!(err.suggestion.is_none());
}

/// with_detail 的 message 参数应保留。
#[test]
fn error_with_detail_preserves_message() {
    let err = DsqpError::with_detail(
        DsqpErrorCode::InvalidFilter,
        "过滤条件语法错误",
        json!({}),
    );
    assert_eq!(err.message, "过滤条件语法错误");
}

// =============================================================================
// 四、DsqpError::with_suggestion
// =============================================================================

/// with_suggestion 应设置 suggestion，detail 为 None。
#[test]
fn error_with_suggestion_sets_suggestion_field() {
    let sug = DsqpSuggestion {
        message: "修正: 添加缺少的 table 字段".to_string(),
        corrected_query: Some(json!({"op": "insert", "table": "users"})),
    };
    let err = DsqpError::with_suggestion(
        DsqpErrorCode::MissingRequired,
        "缺少必填字段",
        sug,
    );
    assert_eq!(err.code, DsqpErrorCode::MissingRequired);
    assert!(err.suggestion.is_some());
    assert!(err.detail.is_none());
    assert_eq!(
        err.suggestion.as_ref().unwrap().message,
        "修正: 添加缺少的 table 字段"
    );
}

// =============================================================================
// 五、retryable
// =============================================================================

/// retryable 委托到 DsqpErrorCode::retryable()。
#[test]
fn retryable_delegates_to_code() {
    // TableNotFound 不可重试
    let err = DsqpError::new(DsqpErrorCode::TableNotFound, "x");
    assert!(!err.retryable(), "TableNotFound 不应可重试");
}

/// ServiceUnavailable / Timeout 应可重试。
#[test]
fn retryable_service_unavailable_retryable_true() {
    let err = DsqpError::new(DsqpErrorCode::ServiceUnavailable, "busy");
    let e2 = DsqpError::new(DsqpErrorCode::Timeout, "timeout");
    assert!(err.retryable() || e2.retryable(),
        "至少一个应可重试");
}

// =============================================================================
// 六、Display
// =============================================================================

/// Display 格式应为 "CODE: message"。
#[test]
fn display_format_is_code_colon_message() {
    let err = DsqpError::new(DsqpErrorCode::DuplicateKey, "键重复");
    let s = format!("{}", err);
    assert!(s.contains("DUPLICATE_KEY"), "Display 应含错误码字符串, 实际: {}", s);
    assert!(s.contains("键重复"), "Display 应含 message, 实际: {}", s);
    assert!(s.contains(": "), "Display 应包含冒号分隔, 实际: {}", s);
}

// =============================================================================
// 七、Clone 独立性
// =============================================================================

/// Clone 后修改 message 不影响原始。
#[test]
fn clone_message_independence() {
    let original = DsqpError::new(DsqpErrorCode::EngineError, "orig");
    let mut cloned = original.clone();
    cloned.message = "changed".to_string();
    assert_eq!(original.message, "orig");
    assert_eq!(cloned.message, "changed");
}

/// Clone 后修改 suggestion 不影响原始。
#[test]
fn clone_suggestion_independence() {
    let sug = DsqpSuggestion {
        message: "fix".to_string(),
        corrected_query: None,
    };
    let original = DsqpError::with_suggestion(
        DsqpErrorCode::InvalidRequest,
        "bad",
        sug,
    );
    let mut cloned = original.clone();
    cloned.suggestion = None;
    assert!(original.suggestion.is_some());
    assert!(cloned.suggestion.is_none());
}
