/// DSQP v1.5 结构化错误与智能修正建议
///
/// 包含 DsqpError 结构体（携带错误码、详情、修正建议）
/// 以及 DsqpSuggestion（AI 可直接重发的修正请求）。
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::response_error_code::DsqpErrorCode;

// ========================================================================
// Suggestion (智能修正建议)
// ========================================================================

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpSuggestion {
    /// 修正建议文本
    pub message: String,
    /// 修正后的完整请求（AI 可直接重发）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corrected_query: Option<Value>,
}

// ========================================================================
// Structured Error
// ========================================================================

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DsqpError {
    pub code: DsqpErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
    /// 修正建议（可选）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<DsqpSuggestion>,
}

impl DsqpError {
    /// 创建基础错误（仅错误码与消息）
    pub fn new(code: DsqpErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            suggestion: None,
        }
    }

    /// 创建携带详情的错误
    pub fn with_detail(code: DsqpErrorCode, message: impl Into<String>, detail: Value) -> Self {
        Self {
            code,
            message: message.into(),
            detail: Some(detail),
            suggestion: None,
        }
    }

    /// 创建携带修正建议的错误
    pub fn with_suggestion(
        code: DsqpErrorCode,
        message: impl Into<String>,
        suggestion: DsqpSuggestion,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            detail: None,
            suggestion: Some(suggestion),
        }
    }

    /// 是否可重试
    pub fn retryable(&self) -> bool {
        self.code.retryable()
    }
}

impl std::fmt::Display for DsqpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod response_error_tests {
    use super::*;
    use crate::protocol_types::DsqpErrorCode;

    #[test]
    fn new_basic() {
        let e = DsqpError::new(DsqpErrorCode::TableNotFound, "table t missing");
        assert_eq!(e.code, DsqpErrorCode::TableNotFound);
        assert_eq!(e.message, "table t missing");
        assert!(e.detail.is_none());
        assert!(e.suggestion.is_none());
    }

    #[test]
    fn with_detail_keeps_suggestion_none() {
        let e = DsqpError::with_detail(
            DsqpErrorCode::InvalidFilter,
            "bad",
            serde_json::json!({"field": "age"}),
        );
        assert!(e.detail.is_some());
        assert!(e.suggestion.is_none());
    }

    #[test]
    fn with_suggestion_full() {
        let sug = DsqpSuggestion {
            message: "check age range".into(),
            corrected_query: Some(serde_json::json!({"age": 1})),
        };
        let e = DsqpError::with_suggestion(DsqpErrorCode::InvalidFilter, "bad", sug);
        let s = e.suggestion.expect("suggestion set");
        assert_eq!(s.message, "check age range");
        assert!(s.corrected_query.is_some());
    }

    #[test]
    fn display_code_colon_message() {
        let e = DsqpError::new(DsqpErrorCode::TableNotFound, "t missing");
        let text = e.to_string();
        assert!(text.contains(": "), "Display = code: message —— {text}");
        assert!(text.contains("t missing"));
    }

    #[test]
    fn retryable_delegates_to_code() {
        let e = DsqpError::new(DsqpErrorCode::RateLimited, "c");
        assert_eq!(e.retryable(), DsqpErrorCode::RateLimited.retryable(), "retryable 委托错误码");
    }
}
