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
