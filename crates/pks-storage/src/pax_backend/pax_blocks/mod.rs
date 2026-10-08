use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use pks_bitcask::bloom::FieldBloomFilters;
use pks_common::value::{CompactValue, Row, SmallStr};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// typed buffer → CompactValue 直达（零 ColumnValue 中间层）
// ========================================================================

/// 物化快路径：typed buffer 按下标取值直接产 CompactValue（10 变体，
/// 含 plan28 Decimal128 与 batch-3 Vector 原生承载），
/// 跳过 ColumnValue（31 变体，含 Null）中转。null_bitmap 命中直接返回 Null。
///
// 层级修正
pub(super) use super::utils;

// ===== 模块拆分（2026-09-26，自原 789 行单文件按层拆出）=====
// 列值取值族（column_get_compact/typed_get_compact）
mod value_get;
// 字符串/十六进制工具
mod str_utils;
// PaxBlock 结构与 impl
mod block;

pub use block::*;
pub(crate) use str_utils::*;
pub(crate) use value_get::*;

#[cfg(test)]
mod pax_blocks_deep_tests;
#[cfg(test)]
mod pax_blocks_tests;
#[cfg(test)]
mod r25_typed_get_compact_matrix_tests;
