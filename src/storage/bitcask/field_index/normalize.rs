//! 字段值规范化工具
//!
//! 将 JSON 值规范化为索引用的字符串：
//! - 数值统一为字符串表示以支持等值查询
//! - 字符串直接使用
//! - 布尔值转为 "true" / "false"
//! - null 转为 "null"
//! - 其他类型转为 JSON 字符串

/// 将 JSON 值规范化为索引用的字符串
pub(crate) fn normalize_field_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => {
            // 统一数值表示：浮点数去掉尾随零
            if n.is_f64() {
                let f = n.as_f64().unwrap();
                format!("{:.PRECISION$}", f, PRECISION = 15)
                    .trim_end_matches('0')
                    .trim_end_matches('.')
                    .to_string()
            } else {
                n.to_string()
            }
        }
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Null => "null".to_string(),
        other => other.to_string(),
    }
}
