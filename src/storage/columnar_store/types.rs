//! 列存存储引擎 — 类型定义
//!
//! 包含列值类型、列类型枚举、压缩编码类型、聚合类型等基础定义。

use serde::{Deserialize, Serialize};

// ========================================================================
// 列数据类型
// ========================================================================

/// 列值类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnValue {
    Int64(i64),
    Float64(f64),
    String(String),
    Bool(bool),
    Null,
}

impl ColumnValue {
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ColumnValue::Int64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ColumnValue::Float64(v) => Some(*v),
            ColumnValue::Int64(v) => Some(*v as f64),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ColumnValue::String(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ColumnValue::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, ColumnValue::Null)
    }
}

/// 列类型枚举
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnType {
    Int64,
    Float64,
    String,
    Bool,
}

// ========================================================================
// 压缩编码
// ========================================================================

/// 轻量压缩编码类型（L3 核心思想：自适应压缩）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Encoding {
    /// 无压缩（原始数据）
    Plain,
    /// Bit-Packing：用更少位存储整数（L3 SLAP Vertical 简化）
    BitPacked { bit_width: u8 },
    /// Run-Length Encoding：连续相同值压缩
    RLE { runs: usize },
    /// Dictionary Encoding：字符串去重
    Dictionary { dict_size: usize },
}

// ========================================================================
// 聚合类型
// ========================================================================

/// 聚合类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Aggregation {
    Count,
    CountNonNull,
    Sum,
    Avg,
    Min,
    Max,
    CountDistinct,
}

// ========================================================================
// 辅助函数
// ========================================================================

/// 比较两个 ColumnValue
///
/// 同类型值按自然序比较；跨类型值按类型 rank 排序（Null < Bool < Int64 < Float64 < String）。
/// BugHunt-R2 FIX (BUG-7): 原实现跨类型返回 Equal，导致 Min/Max 聚合在混合类型列中
/// 无法正确识别最值（所有跨类型对都被视为相等）。
pub fn compare_values(a: &ColumnValue, b: &ColumnValue) -> std::cmp::Ordering {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x.cmp(y),
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => {
            x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal)
        }
        (ColumnValue::String(x), ColumnValue::String(y)) => x.cmp(y),
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x.cmp(y),
        _ => type_rank(a).cmp(&type_rank(b)),
    }
}

/// 类型排序权重：Null < Bool < Int64 < Float64 < String
fn type_rank(v: &ColumnValue) -> u8 {
    match v {
        ColumnValue::Null => 0,
        ColumnValue::Bool(_) => 1,
        ColumnValue::Int64(_) => 2,
        ColumnValue::Float64(_) => 3,
        ColumnValue::String(_) => 4,
    }
}

/// 判断两个 ColumnValue 是否相等
pub fn values_equal(a: &ColumnValue, b: &ColumnValue) -> bool {
    match (a, b) {
        (ColumnValue::Int64(x), ColumnValue::Int64(y)) => x == y,
        (ColumnValue::Float64(x), ColumnValue::Float64(y)) => x == y,
        (ColumnValue::String(x), ColumnValue::String(y)) => x == y,
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x == y,
        (ColumnValue::Null, ColumnValue::Null) => true,
        _ => false,
    }
}
