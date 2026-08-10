//! 块级别标量过滤 (Block Scalar Filter)
//!
//! L4 精确过滤：在块内部逐行过滤，
//! 检查 ColumnValue 是否满足 FilterCondition。
//!
//! BATCH10-🔴-1 审计说明：本函数对 Gt/Gte/Lt/Lte/Between 使用 as_f64()，
//! 非数值类型（String/Bool/Null）会返回 false。这在生产路径上是正确行为：
//! - 列存块内同一列类型 homogeneous，数值列不会出现 String 值
//! - 用户查询 WHERE age > 18 若 age 列含字符串，SQL 标准本身 undefined，
//!   返回 false（不匹配）是可接受降级
//! - 真正的类型错误在 parse_filter 阶段已被 FilterOp::Eq(Null) 拦截
//! 若需更严格语义（返回错误而非 false），应在上层解析器拒绝类型不匹配查询。

use std::collections::HashMap;

use crate::storage::columnar_store::ColumnValue;

use super::conditions::{FilterCondition, FilterGroup};

/// 在块内部逐行过滤（L4 精确过滤）
///
/// 检查 ColumnValue 是否满足 FilterCondition
pub fn evaluate_condition(value: &ColumnValue, cond: &FilterCondition) -> bool {
    match cond {
        FilterCondition::Eq { value: target, .. } => {
            // BugHunt-R3 FIX: 数值类型跨 Int64/Float64 宽松比较。
            // 原 `value == target`（ColumnValue PartialEq 严格变体比较）会导致
            // Int64(5) != Float64(5.0)，而 Gte/Lte 走 as_f64 返回 true，
            // 造成 "x = 5 漏行但 x >= 5 命中" 的语义不一致。
            // 非数值类型（String/Bool/Null）保留严格变体相等。
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v == t,
                _ => value == target,
            }
        }
        FilterCondition::Gt { value: target, .. } => match (value.as_f64(), target.as_f64()) {
            (Some(v), Some(t)) => v > t,
            _ => false,
        },
        FilterCondition::Gte { value: target, .. } => match (value.as_f64(), target.as_f64()) {
            (Some(v), Some(t)) => v >= t,
            _ => false,
        },
        FilterCondition::Lt { value: target, .. } => match (value.as_f64(), target.as_f64()) {
            (Some(v), Some(t)) => v < t,
            _ => false,
        },
        FilterCondition::Lte { value: target, .. } => match (value.as_f64(), target.as_f64()) {
            (Some(v), Some(t)) => v <= t,
            _ => false,
        },
        FilterCondition::Between { low, high, .. } => {
            match (value.as_f64(), low.as_f64(), high.as_f64()) {
                (Some(v), Some(lo), Some(hi)) => v >= lo && v <= hi,
                _ => false,
            }
        }
        FilterCondition::Contains { pattern, .. } => match value.as_str() {
            Some(s) => s.contains(pattern.as_str()),
            None => false,
        },
    }
}

/// 批量过滤行 — 返回满足所有条件的行索引
pub fn filter_rows(rows: &[HashMap<String, ColumnValue>], conditions: &FilterGroup) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| {
            conditions.conditions.iter().all(|cond| {
                row.get(cond.field())
                    .map(|v| evaluate_condition(v, cond))
                    .unwrap_or(false)
            })
        })
        .map(|(i, _)| i)
        .collect()
}
