//! 过滤工具：SIMD 向量化、key 范围提取、过滤条件解析、行级过滤、原子操作
//!
//! 论文支撑: Abadi, D. et al. (2013). "The Design and Implementation of Modern
//! Column-Oriented Database Systems". 以及 Zukowski, M. et al. (2005).
//! "Super-Scalar RAM-CPU Cache Compression". 列存向量化过滤思想。

use crate::columnar_store::{ColumnBlock, ColumnValue};
use pks_gpu::gpu::{FilterOp, FilterValue};
use pks_common::error::{ PksResult};
use pks_common::value::Row;
use serde_json::Value;
use std::collections::HashMap;

use super::type_convert::json_to_column_value;

pub(super) use super::type_convert;

// ── SIMD 向量化过滤 ────────────────────────────────────────────────────

// ===== 模块拆分（2026-09-26，自原 764 行单文件按层拆出）=====
// SIMD 过滤族（SimdCmp/simd_filter_i64）
mod simd;
// key range 提取与列值转换
mod key_range;
// 过滤解析（parse_filter_op/FilterOp 构造）
mod parse;
// 原子算子应用
mod atomic_op;

pub use atomic_op::*;
pub use key_range::*;
pub use parse::*;
pub use simd::*;

#[cfg(test)]
mod r24_simd_fallback_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod r26_filter_parse_tests;
#[cfg(test)]
#[cfg(test)]
mod tests_663;
#[cfg(test)]
mod filter_simd_tests;
