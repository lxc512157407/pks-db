//! 复合查询辅助工具模块
//!
//! 提供条件解析、行匹配和 FilterOp 匹配等通用工具方法，
//! 供单表复合查询和 JOIN 复合查询共用。

use crate::executor::DsqpExecutor;
use crate::protocol::FilterOp;
use serde_json::Value;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 从复合条件值中解析条件列表（用于 Row 级匹配）
    #[doc(hidden)]
    pub fn parse_compound_conditions(value: &Value, table: &str) -> Vec<(String, FilterOp)> {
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
    #[doc(hidden)]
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
    #[doc(hidden)]
    pub fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 检查 HashMap<String, Value> 行是否匹配条件列表（AND 语义）
    #[doc(hidden)]
    pub fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 通用 FilterOp 匹配
    #[doc(hidden)]
    pub fn value_matches_filter_op(val: &Value, op: &FilterOp) -> bool {
        match op {
            FilterOp::Eq(expected) => val == expected,
            FilterOp::Ne(expected) => val != expected,
            FilterOp::Gt(n) => val.as_f64().is_some_and(|v| v > *n),
            FilterOp::Gte(n) => val.as_f64().is_some_and(|v| v >= *n),
            FilterOp::Lt(n) => val.as_f64().is_some_and(|v| v < *n),
            FilterOp::Lte(n) => val.as_f64().is_some_and(|v| v <= *n),
            FilterOp::In(values) => values.contains(val),
            FilterOp::Nin(values) => !values.contains(val),
            FilterOp::Like(pattern) => {
                let s = val.as_str().unwrap_or("");
                // H76 修复：先转义正则元字符，再转换 LIKE 通配符，防止 ReDoS
                let escaped = regex::escape(pattern);
                let regex_pattern = escaped.replace('%', ".*").replace('_', ".");
                regex::Regex::new(&format!("^{}$", regex_pattern)).is_ok_and(|re| re.is_match(s))
            }
            FilterOp::NotLike(pattern) => {
                let s = val.as_str().unwrap_or("");
                let escaped = regex::escape(pattern);
                let regex_pattern = escaped.replace('%', ".*").replace('_', ".");
                regex::Regex::new(&format!("^{}$", regex_pattern))
                    .map_or(true, |re| !re.is_match(s))
            }
            FilterOp::IsNull(is_null) => {
                if *is_null {
                    val.is_null()
                } else {
                    !val.is_null()
                }
            }
            FilterOp::Exists(exists) => {
                if *exists {
                    !val.is_null()
                } else {
                    val.is_null()
                }
            }
            FilterOp::Regex(pattern) => regex::Regex::new(pattern)
                .is_ok_and(|re| val.as_str().is_some_and(|s| re.is_match(s))),
            FilterOp::Between(lo, hi) => val.as_f64().is_some_and(|v| v >= *lo && v <= *hi),
            FilterOp::Contains(substr) => {
                // B15: 字符串子串匹配 + 数组元素包含
                if let Some(s) = val.as_str() {
                    s.contains(substr.as_str())
                } else if let Some(arr) = val.as_array() {
                    arr.iter().any(|item| {
                        item.as_str().is_some_and(|s| s == substr.as_str())
                            || item == &serde_json::Value::String(substr.clone())
                    })
                } else {
                    false
                }
            }
            _ => true,
        }
    }
}
