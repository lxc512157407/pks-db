//! PaxTable 扫描方法
//!
//! 全扫描、投影扫描、过滤扫描（scan_filtered 的子函数见 pax_scan_filter.rs）

use crate::pax_parallel::{
    adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks,
};
use pks_common::value::{CompactValue, Row};
use pks_common::entity::FieldType;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;
pub(super) use super::PaxTable;

// ===== 模块拆分（2026-09-26，自原 1413 行单文件按层拆出）=====
// PaxTable 扫描方法族（impl super::PaxTable：scan_all/scan_projected/scan_filtered...）
mod scan_impl;
// shared_chunk_column 共享列快路径
mod shared_column;
// gather_typed_column typed 列收集
mod gather;
// lazy 块切片/投影/gather 泛型族
mod lazy;

pub use lazy::*;
pub(crate) use gather::*;
pub(crate) use scan_impl::*;
pub(crate) use shared_column::*;

#[cfg(test)]
mod pax_scan_route_tests;
#[cfg(test)]
mod scan_columns_deep_tests;
#[cfg(test)]
mod r23_lazy_block_gather_tests;
