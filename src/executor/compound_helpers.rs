//! 复合查询辅助函数
//!
//! 从 compound.rs 中提取的条件解析与匹配辅助方法。

use crate::protocol::FilterOp;
use crate::storage::pks_backend::Row;
use serde_json::Value;
use std::collections::HashMap;

/// 从复合条件值中解析条件列表（用于 Row 级匹配）
pub fn parse_compound_conditions(
    value: &Value,
    table: &str,
) -> Vec<(String, FilterOp)> {
    let mut conditions = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, val) in obj {
            let field_name = if key.contains('.') {
                let parts: Vec<&str> = key.splitn(2, '.').collect();
                if parts[0] == table {
                    parts[1].to_string()
                } else {
                    continue;
                }
            } else {
                key.clone()
            };
            conditions.push((field_name, crate::protocol::parse_filter(key, val)));
        }
    }
    conditions
}

/// 从复合条件值中解析条件列表（用于 HashMap<String, Value> 行匹配）
pub fn parse_compound_conditions_from_value(value: &Value) -> Vec<(String, FilterOp)> {
    let mut conditions = Vec::new();
    if let Some(obj) = value.as_object() {
        for (key, val) in obj {
            let field_name = key.clone();
            conditions.push((field_name, crate::protocol::parse_filter(key, val)));
        }
    }
    conditions
}

/// 检查 Row 是否匹配条件列表（AND 语义：全部满足）
pub fn row_matches_conditions(
    row: &Row,
    conditions: &[(String, FilterOp)],
) -> bool {
    conditions.iter().all(|(field, op)| {
        let val = match row.get(field) {
            Some(v) => v.to_json_value(),
            None => return false,
        };
        value_matches_filter_op(&val, op)
    })
}

/// 检查 HashMap<String, Value> 行是否匹配条件列表（AND 语义）
pub fn data_row_matches_conditions(
    row: &HashMap<String, Value>,
    conditions: &[(String, FilterOp)],
) -> bool {
    conditions.iter().all(|(field, op)| {
        let val = match row.get(field) {
            Some(v) => v.clone(),
            None => return false,
        };
        value_matches_filter_op(&val, op)
    })
}

/// 通用 FilterOp 匹配
pub fn value_matches_filter_op(val: &Value, op: &FilterOp) -> bool {
    match op {
        FilterOp::Eq(expected) => val == expected,
        FilterOp::Ne(expected) => val != expected,
        FilterOp::Gt(n) => val.as_f64().map_or(false, |v| v > *n),
        FilterOp::Gte(n) => val.as_f64().map_or(false, |v| v >= *n),
        FilterOp::Lt(n) => val.as_f64().map_or(false, |v| v < *n),
        FilterOp::Lte(n) => val.as_f64().map_or(false, |v| v <= *n),
        FilterOp::In(values) => values.contains(val),
        FilterOp::Nin(values) => !values.contains(val),
        FilterOp::Like(pattern) => {
            let s = val.as_str().unwrap_or("");
            // A82: 先转义正则元字符，再转换 SQL 通配符（%, _）
            let regex_pattern = like_to_regex(pattern);
            regex::Regex::new(&regex_pattern)
                .map_or(false, |re| re.is_match(s))
        }
        FilterOp::NotLike(pattern) => {
            let s = val.as_str().unwrap_or("");
            let regex_pattern = like_to_regex(pattern);
            regex::Regex::new(&regex_pattern)
                .map_or(true, |re| !re.is_match(s))
        }
        FilterOp::IsNull(is_null) => {
            if *is_null { val.is_null() } else { !val.is_null() }
        }
        FilterOp::Exists(exists) => {
            if *exists { !val.is_null() } else { val.is_null() }
        }
        FilterOp::Regex(pattern) => regex::Regex::new(pattern)
            .map_or(false, |re| val.as_str().map_or(false, |s| re.is_match(s))),
        FilterOp::Between(lo, hi) => val.as_f64().map_or(false, |v| v >= *lo && v <= *hi),
        _ => false,  // A83: 未识别的 FilterOp 默认不匹配（安全默认值）
    }
}

/// A82: 将 SQL LIKE 模式转换为安全的正则表达式
///
/// 先转义所有正则元字符，再将 SQL 通配符（% → .*, _ → .）转换。
/// 这样包含 `.`、`*`、`+` 等字符的用户数据不会被误解析为正则元字符。
fn like_to_regex(pattern: &str) -> String {
    let escaped: String = pattern
        .chars()
        .map(|c| match c {
            '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '^' | '$' | '\\' | '|' => {
                format!("\\{}", c)
            }
            '%' => ".*".to_string(),
            '_' => ".".to_string(),
            _ => c.to_string(),
        })
        .collect();
    format!("^{}$", escaped)
}
