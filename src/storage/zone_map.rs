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
    /// BUG-13: NaN 比较全部返回 false，导致假阴性。修复：检测到 NaN 保守返回 true。
    /// BUG-FIX: 浮点边界比较使用 epsilon 容差，避免 0.1+0.2 ≠ 0.3 导致假阴性。
    pub fn may_contain(&self, value: &ColumnValue) -> bool {
        if self.null_count > 0 && value.is_null() {
            return true;
        }
        // BUG-13: 检测 NaN，保守返回 true
        if let (Some(v), Some(min), Some(max)) = (
            value.as_f64(),
            self.min.as_f64(),
            self.max.as_f64(),
        ) {
            // 如果任何值是 NaN，保守返回 true（假阴性是严重错误）
            if v.is_nan() || min.is_nan() || max.is_nan() {
                return true;
            }
            // 使用 epsilon 容差避免浮点精度问题（如 0.1+0.2 ≠ 0.3）
            let eps = f64::EPSILON * 100.0;
            return v >= min - eps && v <= max + eps;
        }
        true // 保守估计
    }

    /// 检查是否与范围有交集
    /// BUG-13: NaN 边界导致假阴性。修复：检测到 NaN 保守返回 true。
    /// BUG-FIX: 浮点边界比较使用 epsilon 容差。
    pub fn overlaps_range(&self, low: &ColumnValue, high: &ColumnValue) -> bool {
        // BUG-13: 检测 NaN，保守返回 true
        if let (Some(lo), Some(hi), Some(min), Some(max)) = (
            low.as_f64(),
            high.as_f64(),
            self.min.as_f64(),
            self.max.as_f64(),
        ) {
            // 如果任何值是 NaN，保守返回 true（假阴性是严重错误）
            if lo.is_nan() || hi.is_nan() || min.is_nan() || max.is_nan() {
                return true;
            }
            // 使用 epsilon 容差避免浮点精度问题
            let eps = f64::EPSILON * 100.0;
            return min - eps <= hi + eps && max + eps >= lo - eps;
        }
        true
    }
}
