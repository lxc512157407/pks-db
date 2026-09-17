/// DSQP v1.5 非阻塞警告类型
///
/// DsqpWarning 用于在响应中附带非致命的提示信息，
/// 例如字段歧义、结果截断等，AI 可据此优化后续请求。
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DsqpWarning {
    /// 警告码: AMBIGUOUS_FIELD / RESULT_TRUNCATED / TYPE_APPROXIMATE / PERFORMANCE_HINT
    pub code: String,
    /// 人类可读的警告描述
    pub message: String,
    /// 涉及的字段列表（如歧义字段名）
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<String>>,
}

impl DsqpWarning {
    /// 字段在多个表中存在歧义时生成警告
    pub fn ambiguous_field(field: &str, tables: &[&str]) -> Self {
        let fields: Vec<String> = tables.iter().map(|t| format!("{}.{}", t, field)).collect();
        Self {
            code: "AMBIGUOUS_FIELD".into(),
            message: format!("field '{}' exists in multiple tables; all returned", field),
            fields: Some(fields),
        }
    }

    /// 结果超过上限被截断时生成警告
    pub fn result_truncated(limit: usize) -> Self {
        Self {
            code: "RESULT_TRUNCATED".into(),
            message: format!("result truncated to {} rows due to limit", limit),
            fields: None,
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod response_warning_tests {
    use super::*;

    #[test]
    fn ambiguous_field_message() {
        let w = DsqpWarning::ambiguous_field("id", &["users", "orders"]);
        assert!(w.message.contains("id"), "含字段名：{}", w.message);
        let fields = w.fields.expect("歧义字段列表");
        assert!(
            fields.contains(&"users.id".to_string()) && fields.contains(&"orders.id".to_string()),
            "fields 含限定名：{fields:?}"
        );
    }

    #[test]
    fn result_truncated_message() {
        let w = DsqpWarning::result_truncated(500);
        assert!(w.message.contains("500"), "含 limit：{}", w.message);
    }

    #[test]
    fn distinct_codes() {
        let a = DsqpWarning::ambiguous_field("f", &["t1"]);
        let b = DsqpWarning::result_truncated(1);
        assert_ne!(a.code, b.code, "两类警告不同 code");
    }
}
