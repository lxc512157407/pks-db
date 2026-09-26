//! TypedColumn::from_values 构造族（自 typed_column.rs 平移，第二十一拆）。
//!
//! 从 `Vec<ColumnValue>` 归一化为单一 typed buffer 的 fill_* 全家族。

use super::VarLenBuffer;
use super::super::column_type::ColumnType;
use super::super::conversion::detect_target_type;
use super::super::i4_buffer::I4Buffer;
use crate::column_value::ColumnValue;
use std::sync::Arc;
use tracing::warn;

use super::TypedColumn;
use super::TargetType;
use super::pack_i4;

// ===== 模块拆分（2026-09-26，自原 1103 行单文件按类型族拆出）=====
// from_values 主入口（类型分派）
mod fill_entry;
// 数值族 fill_*
mod fill_numeric;
// 时间族 fill_*
mod fill_temporal;
// 二进制/网络/几何/复合族 fill_*
mod fill_binary;

pub(crate) use fill_binary::*;
pub(crate) use fill_entry::*;
pub(crate) use fill_numeric::*;
pub(crate) use fill_temporal::*;

#[cfg(test)]
mod from_values_dispatch_tests;
#[cfg(test)]
mod from_values_fill_family_tests;
