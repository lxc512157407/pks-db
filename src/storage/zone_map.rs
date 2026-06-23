//! Zone Map — 列级统计信息
//!
//! 基于列块的 min/max 统计信息（L3 + Parquet 共有优化），
//! 用于加速过滤查询时的数据块剪枝。
//!
//! 本模块作为 storage 层统一 ZoneMap 实现，
//! 供 columnar_store、pax_backend、filter_optimizer 等模块共享。

use crate::storage::columnar_store::ColumnValue;
use serde::{Deserialize, Serialize};
use std::fmt;

/// Zone Map：列块的 min/max 统计信息
#[derive(Clone, Serialize, Deserialize)]
pub struct ZoneMap {
    pub min: ColumnValue,
    pub max: ColumnValue,
    pub null_count: usize,
    pub distinct_count: usize,
}

impl fmt::Debug for ZoneMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ZoneMap")
            .field("min", &debug_column_value(&self.min))
            .field("max", &debug_column_value(&self.max))
            .field("null_count", &self.null_count)
            .field("distinct_count", &self.distinct_count)
            .finish()
    }
}

fn debug_column_value(value: &ColumnValue) -> String {
    match value {
        ColumnValue::String(s) if s.chars().count() > 64 => {
            let prefix: String = s.chars().take(64).collect();
            format!("{}...(chars={})", prefix, s.chars().count())
        }
        _ => format!("{value:?}"),
    }
}

impl ZoneMap {
    /// 检查是否可能包含指定值
    pub fn may_contain(&self, value: &ColumnValue) -> bool {
        if self.null_count > 0 && value.is_null() {
            return true;
        }
        // 简化比较：仅支持数值类型
        if let (Some(v), Some(min)) = (value.as_f64(), self.min.as_f64()) {
            if let Some(max) = self.max.as_f64() {
                return v >= min && v <= max;
            }
        }
        true // 保守估计
    }

    /// 检查是否与范围有交集
    pub fn overlaps_range(&self, low: &ColumnValue, high: &ColumnValue) -> bool {
        if let (Some(lo), Some(hi)) = (low.as_f64(), high.as_f64()) {
            if let (Some(min), Some(max)) = (self.min.as_f64(), self.max.as_f64()) {
                return min <= hi && max >= lo;
            }
        }
        true
    }
}
