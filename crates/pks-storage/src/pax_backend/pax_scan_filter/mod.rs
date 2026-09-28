//! scan_filtered 子函数拆分模块
//!
//! 将 PaxTable::scan_filtered 中的各逻辑块提取为独立方法，
//! 每个子函数不超过 30 行，保持原有业务逻辑不变。

use pks_common::protocol_types::FilterOp;
use pks_common::value::{CompactValue, Row};
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::sync::Arc;

/// 过滤+投影组合时的投影规格。
///
/// - `col_indices`: 投影列在 PaxBlock.columns 中的索引（按 fields 顺序）
/// - `field_names_arc`: 投影后的字段名列表（替代全列 field_names_arc）
///
/// 用于 `scan_filtered_projected`：WHERE 过滤后只组装投影列，跳过不关心的列。
/// 过滤条件的列索引（filter_specs）独立于投影列——过滤直接读 block.columns[col_idx]，
/// 与行组装解耦，因此投影不会影响过滤正确性。
pub struct ProjectionSpec {
    pub col_indices: Vec<usize>,
    pub field_names_arc: Arc<Vec<String>>,
}

pub(super) use super::PaxTable;

// ===== 模块拆分（2026-09-26，自原 740 行单文件按层拆出）=====
// impl PaxTable 扫描过滤方法族
mod scan_filter_impl;

mod free_fns;
pub(crate) use free_fns::*;
pub(crate) use scan_filter_impl::*;

#[cfg(test)]
mod r23_scan_filter_direct_tests;
#[cfg(test)]
mod tests;
