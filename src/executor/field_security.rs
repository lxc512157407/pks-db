/// 字段安全策略：隐藏（hidden）与脱敏（sensitive）
///
/// 两套独立机制：
/// - **hidden**: schema 标记 `hidden: true` 的字段完全不回显（如 password、token）
/// - **sensitive**: schema 标记 `sensitive: true` 的字段返回掩码值（如 phone `138****5678`）
///
/// 请求层 `req.sensitive: Vec<String>` 作为额外的动态隐藏列表（按字段名过滤移除），
/// 与 schema 层的 hidden 合并生效。
use std::collections::HashSet;

use dashmap::DashMap;
use serde_json::Value;

use crate::entity::EntityDef;

/// 对字符串值执行智能掩码
///
/// 规则：
/// - 手机号（11 位数字）：`138****5678`
/// - 身份证（18 位）：`110101****1234`
/// - 邮箱（含 @）：`z****@example.com`
/// - 其他字符串：保留首尾各 1 字符，中间用 `****` 替代
/// - 长度 ≤ 2 的字符串：全部替换为 `****`
pub fn mask_value(val: &Value) -> Value {
    match val {
        Value::String(s) => Value::String(mask_str(s)),
        // 非字符串类型不做掩码（数字/布尔等通常不涉及隐私）
        other => other.clone(),
    }
}

fn mask_str(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    // 手机号：11 位纯数字
    if chars.len() == 11 && chars.iter().all(|c| c.is_ascii_digit()) {
        let prefix: String = chars[..3].iter().collect();
        let suffix: String = chars[7..].iter().collect();
        return format!("{}****{}", prefix, suffix);
    }
    // 身份证：18 位（最后一位可能是 X）
    if chars.len() == 18 && chars[..17].iter().all(|c| c.is_ascii_digit()) {
        let prefix: String = chars[..6].iter().collect();
        let suffix: String = chars[14..].iter().collect();
        return format!("{}****{}", prefix, suffix);
    }
    // 邮箱
    if let Some(at) = s.find('@') {
        let (local, domain) = s.split_at(at);
        // domain 至少要有一个字符才视为有效邮箱
        if domain.len() <= 1 {
            // 无有效 domain，走通用掩码
            if local.chars().count() <= 2 {
                return "****".to_string();
            }
            let chars: Vec<char> = local.chars().collect();
            return format!("{}****{}", chars[0], chars[chars.len() - 1]);
        }
        if local.chars().count() <= 1 {
            return format!("*{}", domain);
        }
        // 使用 char 边界安全切片，避免 UTF-8 panic
        let first_char = local.chars().next().unwrap();
        return format!("{}****{}", first_char, domain);
    }
    // 通用：保留首尾各 1 字符（使用 char 操作避免 UTF-8 panic）
    if chars.len() <= 2 {
        return "****".to_string();
    }
    let first = chars.first().unwrap();
    let last = chars.last().unwrap();
    format!("{}****{}", first, last)
}

/// 构建字段安全策略（从 entity schema + 请求层参数合并）
pub struct FieldSecurity {
    /// 完全隐藏的字段名（schema hidden + 请求层 sensitive）
    hidden: HashSet<String>,
    /// 需要脱敏掩码的字段名（schema sensitive）
    sensitive: HashSet<String>,
}

impl FieldSecurity {
    /// 从表名和请求层 sensitive 列表构建策略
    ///
    /// 接收实例级 `entity_graph` 以查找 schema（Plan 4 P4.R1：替代全局 ENTITY_GRAPH）。
    pub fn from_table(
        table: &str,
        req_sensitive: &[String],
        entity_graph: &DashMap<String, EntityDef>,
    ) -> Self {
        let mut hidden = HashSet::new();
        let mut sensitive = HashSet::new();

        if let Some(entity) = entity_graph.get(table) {
            for f in &entity.fields {
                if f.hidden {
                    hidden.insert(f.name.clone());
                }
                if f.sensitive {
                    sensitive.insert(f.name.clone());
                }
            }
        }

        // 请求层 sensitive 列表 → 额外隐藏
        for s in req_sensitive {
            hidden.insert(s.clone());
        }

        Self { hidden, sensitive }
    }

    /// 字段是否应被完全隐藏
    pub fn is_hidden(&self, field: &str) -> bool {
        self.hidden.contains(field)
    }

    /// 字段是否应被脱敏掩码
    pub fn is_sensitive(&self, field: &str) -> bool {
        self.sensitive.contains(field)
    }

    /// 无任何安全策略（无需处理）
    pub fn is_empty(&self) -> bool {
        self.hidden.is_empty() && self.sensitive.is_empty()
    }

    /// 对单个字段值应用安全策略
    /// 返回 None 表示字段应被隐藏（过滤移除）
    /// 返回 Some(value) 表示字段保留（可能已掩码）
    pub fn apply(&self, field: &str, value: &Value) -> Option<Value> {
        if self.is_hidden(field) {
            return None;
        }
        if self.is_sensitive(field) {
            return Some(mask_value(value));
        }
        Some(value.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_mask_phone() {
        assert_eq!(mask_str("13812345678"), "138****5678");
    }

    #[test]
    fn test_mask_id_card() {
        assert_eq!(mask_str("110101199001011234"), "110101****1234");
    }

    #[test]
    fn test_mask_email() {
        let result = mask_str("zhangsan@example.com");
        assert_eq!(result, "z****@example.com");
    }

    #[test]
    fn test_mask_short_string() {
        assert_eq!(mask_str("ab"), "****");
        assert_eq!(mask_str("a"), "****");
    }

    #[test]
    fn test_mask_generic() {
        assert_eq!(mask_str("hello"), "h****o");
    }

    #[test]
    fn test_mask_non_string() {
        assert_eq!(mask_value(&Value::from(42)), Value::from(42));
    }
}
