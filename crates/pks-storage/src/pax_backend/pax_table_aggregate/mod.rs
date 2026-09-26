//! PaxTable 列级聚合下推
//!
//! 在 PaxTable 层实现列级聚合，利用 zone_map 做块级裁剪（Min/Max 零扫描），
//! 利用 typed buffer 连续内存做 SIMD 友好的快速求和（Sum/Avg）。
//!
//! 所有聚合排除 deleted 行，包含 buffer 和 buffer_compact 中的未旋转行。

use crate::columnar_store::block::ColumnBlock;
use crate::columnar_store::types::ColumnValue;
use pks_common::value::CompactValue;

/// 聚合结果——统一返回类型
#[derive(Debug, Clone)]
pub enum AggResult {
    /// 计数（COUNT / COUNT_NON_NULL）
    Count(usize),
    /// 求和（SUM），返回 f64 统一表示
    Sum(f64),
    /// 平均值（AVG），None 表示无有效值
    Avg(Option<f64>),
    /// 最小值，None 表示无有效值
    Min(Option<ColumnValue>),
    /// 最大值，None 表示无有效值
    Max(Option<ColumnValue>),
}

impl AggResult {
    /// 以 f64 提取数值结果（Sum 直接返回，Count 转为 f64，Avg/Min/Max 返回 None）
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            AggResult::Sum(v) => Some(*v),
            AggResult::Count(n) => Some(*n as f64),
            AggResult::Avg(v) => *v,
            AggResult::Min(v) => v.as_ref().and_then(|cv| cv.as_f64()),
            AggResult::Max(v) => v.as_ref().and_then(|cv| cv.as_f64()),
        }
    }
}

pub(super) use super::PaxTable;

// ===== 模块拆分（2026-09-26，自原 761 行单文件按层拆出）=====
// impl PaxTable 聚合方法族
mod agg_impl;
// 块级聚合自由函数族
mod block_fns;

pub(crate) use agg_impl::*;
pub(crate) use block_fns::*;

#[cfg(test)]
mod r25_aggregate_internals_tests;
#[cfg(test)]
mod pax_aggregate_tests;
#[cfg(test)]
mod pax_aggregate_deep_tests;
