//! scan_filtered 子函数拆分模块
//!
//! 将 PaxTable::scan_filtered 中的各逻辑块提取为独立方法，
//! 每个子函数不超过 30 行，保持原有业务逻辑不变。

use crate::storage::columnar_store::ColumnValue;
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

impl super::PaxTable {
    // ---- Aeris Filter 候选块筛选 ----

    /// 从过滤条件中提取 key 范围，查询 Aeris Filter 获取候选块索引列表
    pub(super) fn aeris_candidate_blocks(&self, filters: &HashMap<String, Value>) -> Vec<usize> {
        let (key_low, key_high) = super::utils::extract_key_range(filters);
        if let (Some(low), Some(high)) = (key_low, key_high) {
            self.aeris.query_range(low, high)
        } else if let Some(low) = key_low {
            self.aeris.query_range(low, i64::MAX)
        } else if let Some(high) = key_high {
            self.aeris.query_range(i64::MIN, high)
        } else {
            (0..self.blocks.len()).collect()
        }
    }

    // ---- 预计算过滤列索引 ----

    /// 将过滤条件中的字段名映射为列索引，值转换为 ColumnValue
    ///
    /// 仅保留相等类过滤（Number/String/Bool）。Object 形式的范围算子
    /// （`{"$gte": n}` / `{"$lt": n}`）被排除——块级快路径只支持等值比较，
    /// 键范围由 Aeris Filter 精确剪枝、非键数值范围由 ZoneMap 块级剪枝负责。
    /// 若将范围 Object 转成 ColumnValue 再做等值比较，会与列内 Int64 永远不相等，
    /// 导致键范围查询错误返回 0 行（Bug 修复：铁律 9 真正修复）。
    pub(super) fn precompute_filter_cols(
        &self,
        filters: &HashMap<String, Value>,
    ) -> Vec<(usize, ColumnValue)> {
        filters
            .iter()
            .filter(|(_, val)| !val.is_object())
            .filter_map(|(name, val)| {
                self.field_index
                    .get(name)
                    .map(|&idx| (idx, super::utils::json_to_column_value(val)))
            })
            .collect()
    }

    // ---- Bloom Filter 快速排除 ----

    /// 检查块的布隆过滤器是否能排除该块（存在肯定不在的字符串值时返回 true）
    fn bloom_rejects_block(
        block: &super::pax_blocks::PaxBlock,
        filters: &HashMap<String, Value>,
    ) -> bool {
        let bloom = match block.bloom {
            Some(ref b) => b,
            None => return false,
        };
        filters.iter().any(|(name, val)| {
            if let Value::String(s) = val {
                bloom.has_field(name) && !bloom.might_contain(name, s)
            } else {
                false
            }
        })
    }

    // ---- 行值组装 ----

    /// 从块的指定行偏移量组装 SmallVec<CompactValue> 值向量
    fn assemble_row_values(
        block: &super::pax_blocks::PaxBlock,
        offset: usize,
        num_fields: usize,
    ) -> smallvec::SmallVec<[CompactValue; 8]> {
        let mut values = smallvec::SmallVec::with_capacity(num_fields);
        for ci in 0..num_fields {
            let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                super::utils::column_value_to_compact(&block.columns[ci].data[offset])
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        values
    }

    // ---- SIMD 向量化过滤路径 ----

    /// 当只有单个 Int64 过滤条件时，使用 SIMD 指令加速过滤
    /// 返回 None 表示不适用 SIMD 路径（列索引越界）
    fn simd_scan_block(
        block: &super::pax_blocks::PaxBlock,
        col_idx: usize,
        target: i64,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
    ) -> Option<Vec<Row>> {
        if col_idx >= block.columns.len() {
            return None;
        }
        let matched = super::utils::simd_filter_i64_eq(&block.columns[col_idx].data, target);
        let mut rows = Vec::new();
        for offset in matched {
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }
            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::clone(field_names_arc),
                values: Self::assemble_row_values(block, offset, num_fields),
            });
        }
        Some(rows)
    }

    // ---- 标量回退过滤路径 ----

    /// 逐行检查所有过滤条件，适用于多条件或非 Int64 类型
    fn scalar_scan_block(
        block: &super::pax_blocks::PaxBlock,
        filter_cols: &[(usize, ColumnValue)],
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
    ) -> Vec<Row> {
        let mut block_rows = Vec::new();
        for offset in 0..block.row_count {
            if block.deleted[offset] {
                continue;
            }
            let matched = filter_cols.iter().all(|(col_idx, filter_cv)| {
                if *col_idx < block.columns.len() && offset < block.columns[*col_idx].data.len() {
                    block.columns[*col_idx].data[offset] == *filter_cv
                } else {
                    false
                }
            });
            if matched {
                block_rows.push(Row {
                    key: block.keys[offset],
                    field_names: Arc::clone(field_names_arc),
                    values: Self::assemble_row_values(block, offset, num_fields),
                });
            }
        }
        block_rows
    }

    // ---- 单块扫描编排 ----

    /// 扫描单个块：依次执行 zone map 过滤、Bloom Filter 排除、SIMD 向量化、标量回退
    pub(super) fn scan_single_block(
        &self,
        block_idx: usize,
        filter_cols: &[(usize, ColumnValue)],
        filters: &HashMap<String, Value>,
        field_names_arc: &Arc<Vec<String>>,
        num_fields: usize,
    ) -> Vec<Row> {
        let block = &self.blocks[block_idx];
        if !super::utils::block_may_match(block, filters, &self.field_index) {
            return Vec::new();
        }
        if Self::bloom_rejects_block(block, filters) {
            return Vec::new();
        }
        // 尝试 SIMD 路径
        if filter_cols.len() == 1 {
            let (col_idx, ref filter_cv) = filter_cols[0];
            if let ColumnValue::Int64(target) = filter_cv
                && let Some(rows) =
                    Self::simd_scan_block(block, col_idx, *target, field_names_arc, num_fields)
            {
                return rows;
            }
        }
        Self::scalar_scan_block(block, filter_cols, field_names_arc, num_fields)
    }

    // ---- 缓冲区过滤扫描 ----

    /// 扫描写缓冲区（未旋转的行），返回满足过滤条件的行
    pub(super) fn scan_buffer_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        let mut rows = Vec::new();
        for (key, vals) in &self.buffer {
            let row = super::utils::values_to_row(*key, vals, &self.field_names);
            if super::utils::row_matches_filters(&row, filters) {
                rows.push(row);
            }
        }
        rows
    }
}
