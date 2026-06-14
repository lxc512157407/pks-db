//! 块级别标量过滤 (Block Scalar Filter)
//!
//! L4 精确过滤：在块内部逐行过滤，
//! 检查 ColumnValue 是否满足 FilterCondition。

use std::collections::HashMap;

use crate::storage::columnar_store::ColumnValue;

use super::conditions::{FilterCondition, FilterGroup};

/// 在块内部逐行过滤（L4 精确过滤）
///
/// 检查 ColumnValue 是否满足 FilterCondition
pub fn evaluate_condition(value: &ColumnValue, cond: &FilterCondition) -> bool {
    match cond {
        FilterCondition::Eq { value: target, .. } => value == target,
        FilterCondition::Gt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v > t,
                _ => false,
            }
        }
        FilterCondition::Gte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v >= t,
                _ => false,
            }
        }
        FilterCondition::Lt { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v < t,
                _ => false,
            }
        }
        FilterCondition::Lte { value: target, .. } => {
            match (value.as_f64(), target.as_f64()) {
                (Some(v), Some(t)) => v <= t,
                _ => false,
            }
        }
        FilterCondition::Between { low, high, .. } => {
            match (value.as_f64(), low.as_f64(), high.as_f64()) {
                (Some(v), Some(lo), Some(hi)) => v >= lo && v <= hi,
                _ => false,
            }
        }
        FilterCondition::Contains { pattern, .. } => {
            match value.as_str() {
                Some(s) => s.contains(pattern.as_str()),
                None => false,
            }
        }
    }
}

/// 批量过滤行 — 返回满足所有条件的行索引
pub fn filter_rows(
    rows: &[HashMap<String, ColumnValue>],
    conditions: &FilterGroup,
) -> Vec<usize> {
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
