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
                    // splitn(2, '.') 含 '.' 时必产生 2 段；get 防御性访问，不足 2 段时跳过该键
                    match (parts.first(), parts.get(1)) {
                        (Some(&p0), Some(p1)) if p0 == table => p1.to_string(),
                        (Some(&p0), Some(_)) if p0 != table => continue,
                        _ => continue,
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
    ///
    /// 安全修复：遇到嵌套的逻辑运算符（$and/$or/$not/$nor 作为 FilterOp）时，
    /// 委托给 eval_logical_op 正确求值，而非走 value_matches_filter_op 的
    /// `_ => true` 默认分支（后者会跳过条件导致错误匹配）。
    #[doc(hidden)]
    pub fn row_matches_conditions(
        row: &crate::storage::pks_backend::Row,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            // 逻辑运算符：委托给 eval_logical_op（操作 row 内字段，不需 field 查找）
            match op {
                FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
                    return crate::storage::pks_backend::utils::filter::eval_filter_op_logical(
                        row, op,
                    );
                }
                _ => {}
            }
            let val = match row.get(field) {
                Some(v) => v.to_json_value(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 检查 HashMap<String, Value> 行是否匹配条件列表（AND 语义）
    ///
    /// 🔴-18.1 修复：遇到嵌套的逻辑运算符（$and/$or/$not/$nor 作为 FilterOp）时，
    /// 委托给 eval_data_filter_op_logical 正确求值，而非走 value_matches_filter_op 的
    /// `_ => true` 默认分支（后者跳过条件导致每行都匹配）。
    #[doc(hidden)]
    pub fn data_row_matches_conditions(
        row: &HashMap<String, Value>,
        conditions: &[(String, FilterOp)],
    ) -> bool {
        conditions.iter().all(|(field, op)| {
            // 逻辑运算符：自身包含子条件，对整行求值
            match op {
                FilterOp::And(_) | FilterOp::Or(_) | FilterOp::Nor(_) | FilterOp::Not(_) => {
                    return Self::eval_data_filter_op_logical(row, op);
                }
                _ => {}
            }
            let val = match row.get(field) {
                Some(v) => v.clone(),
                None => return false,
            };
            Self::value_matches_filter_op(&val, op)
        })
    }

    /// 🔴-18.1：对 HashMap 行求值逻辑运算符（And/Or/Nor/Not）。
    /// 与 pks_backend::utils::filter::eval_filter_op_logical（接收 Row）对应，
    /// 此版本接收 HashMap<String, Value>。
    fn eval_data_filter_op_logical(row: &HashMap<String, Value>, op: &FilterOp) -> bool {
        match op {
            FilterOp::And(branches) => branches
                .iter()
                .all(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Or(branches) => branches
                .iter()
                .any(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Nor(branches) => !branches
                .iter()
                .any(|conds| Self::data_row_matches_conditions(row, conds)),
            FilterOp::Not(conds) => !Self::data_row_matches_conditions(row, conds),
            _ => true,
        }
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
            // ReDoS 修复：使用统一的线程级 regex 缓存，避免每行重新编译
            // （compound/JOIN 路径此前未覆盖，每次 eval 都重新 Regex::new）。
            // 超长/无效模式返回 None → 视为不匹配。
            FilterOp::Regex(pattern) => {
                crate::storage::pks_backend::utils::filter::get_or_compile_regex(pattern)
                    .is_some_and(|re| val.as_str().is_some_and(|s| re.is_match(s)))
            }
            FilterOp::Between(lo, hi) => val.as_f64().is_some_and(|v| v >= *lo && v <= *hi),
            // 同值多算子 AND（如 {"$gte":36,"$lt":48}）：对同一值逐个求值。
            // SLT commute 实锤修复（2026-09-04）：此前多算子被静默丢弃只应用第一个。
            FilterOp::AllOf(ops) => ops.iter().all(|op| Self::value_matches_filter_op(val, op)),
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
