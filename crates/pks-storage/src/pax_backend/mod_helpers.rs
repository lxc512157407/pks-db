//! PAX 存储引擎 — GPU 扫描辅助函数
//!
//! 从 mod.rs 提取的 GPU 列数据提取、行组装等关联函数，控制文件长度（铁律 2）。

use crate::columnar_store::ColumnValue;
use pks_common::value::{CompactValue, Row};
use pks_gpu::gpu::ColumnFilterInput;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

use super::utils;
use super::{PaxBackend, PaxBlock, PaxTable};

impl PaxBackend {
    /// nopk 高水位保险：直写表的 key 自动推高水位（仅已建档的表生效——
    /// 未走 next_nopk_keys 分配的表无 nopk 语义，不值得每写一次原子操作）。
    /// 见 `StorageBackend::next_nopk_keys` 与 backend_impl 的 insert_binary 挂点。
    pub(crate) fn touch_nopk_hwm(&self, table: &str, key: u64) {
        use std::sync::atomic::Ordering;
        if let Some(hwm) = self.nopk_hwm.get(table) {
            hwm.fetch_max(key + 1, Ordering::SeqCst);
        }
    }

    /// 从过滤条件提取 GPU 所需的列数据
    pub(crate) fn extract_gpu_column_inputs(
        table: &PaxTable,
        filters: &HashMap<String, Value>,
        total_rows: usize,
    ) -> Vec<ColumnFilterInput> {
        let mut inputs = Vec::new();
        for (name, val) in filters {
            if let Some(&col_idx) = table.field_index.get(name) {
                if col_idx >= table.blocks[0].columns.len() {
                    continue;
                }
                let values = Self::collect_column_f64(table, col_idx, total_rows);
                // GPU8 接线（2026-08-21 Q17 五倍放大实锤）：字符串列必须携带原始值走
                // 精确比较——f64 数值路径对 Str 用 `hash as f64`，u64 哈希转 f64 丢低 11 位
                // 精度，"Container_00"~"Container_04" 哈希碰撞成同一 f64 → 整列 Eq 恒真
                // （条件静默失效，SELECT 多返回 5 倍行）。有 str_values → CPU 走
                // apply_column_filter_str 精确比较；GPU 路径见 str_values 自动回退 CPU。
                let str_values = Self::collect_column_str(table, col_idx, total_rows);
                if let Some(op) = utils::parse_filter_op(val) {
                    inputs.push(ColumnFilterInput {
                        column: name.clone(),
                        values,
                        op,
                        str_values,
                    });
                }
            }
        }
        inputs
    }

    /// 收集指定列的所有字符串值（跨 block，与 collect_column_f64 同序同长）。
    ///
    /// 列含任何非字符串值（数值/Null/时间…）时返回 None——调用方退化为 f64 数值路径
    /// （与修复前行为一致，不改变非字符串列的语义）。
    pub(crate) fn collect_column_str(
        table: &PaxTable,
        col_idx: usize,
        capacity: usize,
    ) -> Option<Vec<String>> {
        let mut values = Vec::with_capacity(capacity);
        for block in &table.blocks {
            if col_idx < block.columns.len() {
                for i in 0..block.columns[col_idx].row_count {
                    match block.columns[col_idx].get(i) {
                        Some(ColumnValue::Str(s)) => values.push(s),
                        _ => return None,
                    }
                }
            }
        }
        Some(values)
    }

    /// 收集指定列的所有 f64 值（跨 block）
    pub(crate) fn collect_column_f64(
        table: &PaxTable,
        col_idx: usize,
        capacity: usize,
    ) -> Vec<f64> {
        let mut values = Vec::with_capacity(capacity);
        for block in &table.blocks {
            if col_idx < block.columns.len() {
                for i in 0..block.columns[col_idx].row_count {
                    if let Some(cv) = block.columns[col_idx].get(i) {
                        values.push(utils::column_value_to_f64(&cv));
                    }
                }
            }
        }
        values
    }

    /// 根据 GPU 返回的行索引构建 Row 列表
    pub(crate) fn build_rows_from_gpu_indices(table: &PaxTable, row_indices: &[u32]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(row_indices.len());
        let field_names = &table.field_names;
        let num_fields = field_names.len();

        for &row_idx in row_indices {
            let row_idx = row_idx as usize;
            let Some((block_idx, offset)) = Self::locate_row(table, row_idx) else {
                continue;
            };
            let block = &table.blocks[block_idx];
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }
            rows.push(Self::assemble_row(block, offset, field_names, num_fields));
        }
        rows
    }

    /// 定位全局行索引对应的 (block_idx, offset)
    pub(crate) fn locate_row(table: &PaxTable, mut remaining: usize) -> Option<(usize, usize)> {
        for (i, block) in table.blocks.iter().enumerate() {
            if remaining < block.row_count {
                return Some((i, remaining));
            }
            remaining -= block.row_count;
        }
        None
    }

    /// 从 block 的指定 offset 组装一行 Row
    pub(crate) fn assemble_row(
        block: &PaxBlock,
        offset: usize,
        field_names: &[String],
        num_fields: usize,
    ) -> Row {
        let mut values = smallvec::SmallVec::with_capacity(num_fields);
        for ci in 0..num_fields {
            let cv = if ci < block.columns.len() && offset < block.columns[ci].row_count {
                block.columns[ci]
                    .get(offset)
                    .map(|v| utils::column_value_to_compact(&v))
                    .unwrap_or(CompactValue::Null)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Row {
            key: block.keys[offset],
            field_names: Arc::new(field_names.to_vec()),
            values,

         system_values: std::collections::HashMap::new(),

         }
    }
}

#[cfg(test)]
#[path = "mod_helpers_tests.rs"]
mod tests;
