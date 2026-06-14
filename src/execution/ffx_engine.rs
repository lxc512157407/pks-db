//! FFX — 向量化执行引擎 (Fast Filter eXecute)
//!
//! 核心设计：写时行追加（OLTP），读时列式批量处理（OLAP）
//!
//! 传统执行模型（Volcano/Iterator）：
//!   for each row:
//!     evaluate predicate(row)  ← 逐行，函数调用开销大，cache 不友好
//!
//! FFX 向量化执行模型：
//!   for each column:
//!     batch_evaluate(column, &mut bitmap)  ← 批量，SIMD 友好，cache 友好
//!   materialize(bitmap)  ← 只组装匹配行
//!
//! 论文支撑：
//!   - SIGMOD 2026 FFX — 列式向量化执行
//!   - DuckDB vectorized execution
//!   - MonetDB vectorized processing

use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap};
use crate::storage::pks_backend::CompactValue;
use serde_json::Value;
use std::collections::HashMap;

/// 过滤谓词
#[derive(Debug, Clone)]
pub enum Predicate {
    /// 等值匹配 field == value
    Eq(String, ColumnValue),
    /// 不等 field != value
    Neq(String, ColumnValue),
    /// 大于 field > value
    Gt(String, ColumnValue),
    /// 大于等于 field >= value
    Gte(String, ColumnValue),
    /// 小于 field < value
    Lt(String, ColumnValue),
    /// 小于等于 field <= value
    Lte(String, ColumnValue),
    /// AND 组合
    And(Vec<Predicate>),
    /// OR 组合
    Or(Vec<Predicate>),
    /// IS NULL
    IsNull(String),
    /// IS NOT NULL
    IsNotNull(String),
}

/// 位图：标记哪些行匹配
#[derive(Debug, Clone)]
pub struct Bitmap {
    bits: Vec<bool>,
    count: usize,
}

impl Bitmap {
    pub fn new(len: usize) -> Self {
        Bitmap {
            bits: vec![true; len],
            count: len,
        }
    }

    pub fn new_false(len: usize) -> Self {
        Bitmap {
            bits: vec![false; len],
            count: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.bits.len()
    }

    pub fn count(&self) -> usize {
        self.count
    }

    pub fn is_set(&self, idx: usize) -> bool {
        self.bits[idx]
    }

    pub fn set
