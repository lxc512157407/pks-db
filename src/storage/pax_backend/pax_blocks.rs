use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnBlock, ColumnValue};
use crate::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// PaxBlock — 一个 PAX 块（1024 行，列式存储）
// ========================================================================

/// PAX 块：行旋转后的列式存储单元
#[derive(Clone)]
pub struct PaxBlock {
    /// 主键数组 [block 内的 key]
    pub keys: Vec<i64>,
    /// 每列一个 ColumnBlock，按 field_index 索引
    pub columns: Vec<ColumnBlock>,
    /// 删除标记（true = 已删除）
    pub deleted: Vec<bool>,
    /// 行数
    pub row_count: usize,
    /// 块级 Bloom Filter — 快速排除不包含目标值的块
    pub bloom: Option<FieldBloomFilters>,
    /// 是否已被 TieredStore 淘汰（数据在 Warm 层）
    pub evicted: bool,
}

impl PaxBlock {
    /// 创建新的空 PAX 块
    pub fn new(num_columns: usize) -> Self {
        PaxBlock {
            keys: Vec::with_capacity(BLOCK_SIZE),
            columns: (0..num_columns).map(|_| ColumnBlock::new()).collect(),
            deleted: vec![false; BLOCK_SIZE],
            row_count: 0,
            bloom: None,
            evicted: false,
        }
    }

    /// 从行缓冲区旋转生成 PaxBlock
    pub fn rotate_from_rows(
        rows: &[(i64, HashMap<String, Value>)],
        field_names: &[String],
    ) -> Self {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = PaxBlock::new(num_cols);
        block.row_count = num_rows;

        // 初始化列
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        // 按列拆分
        let mut bloom = FieldBloomFilters::new();
        for (col_idx, field_name) in field_names.iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, values) in rows.iter() {
                let cv = match values.get(field_name) {
                    Some(v) => super::utils::json_to_column_value(v),
                    None => ColumnValue::Null,
                };

                if let ColumnValue::Str(s) = &cv {
                    bloom.insert(field_name, s, num_rows as u32);
                }

                col.push(cv);
            }

            // 计算 zone_map
            col.finalize();
            col.compute_zone_map();
        }

        block.bloom = Some(bloom);
        block
    }

    /// 批量扫描：列数据直接旋转成行，零中间分配
    pub fn scan_rows(&self, field_names: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_cols = field_names.len();
        let field_names_arc = Arc::new(field_names.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_cols);
            for col_idx in 0..num_cols {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].row_count {
                        self.columns[col_idx]
                            .get(offset)
                            .map(|v| super::utils::column_value_to_compact(&v))
                            .unwrap_or(CompactValue::Null)
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 批量投影扫描：只读目标列，列数据直接旋转成行
    pub fn scan_rows_projected(&self, col_indices: &[usize], proj_fields: &[String]) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.row_count);
        let num_proj = col_indices.len();
        let field_names_arc = Arc::new(proj_fields.to_vec());

        for offset in 0..self.row_count {
            if self.deleted[offset] {
                continue;
            }
            let mut values = smallvec::SmallVec::with_capacity(num_proj);
            for &col_idx in col_indices {
                let cv =
                    if col_idx < self.columns.len() && offset < self.columns[col_idx].row_count {
                        self.columns[col_idx]
                            .get(offset)
                            .map(|v| super::utils::column_value_to_compact(&v))
                            .unwrap_or(CompactValue::Null)
                    } else {
                        CompactValue::Null
                    };
                values.push(cv);
            }
            rows.push(Row {
                key: self.keys[offset],
                field_names: Arc::clone(&field_names_arc),
                values,
            });
        }

        rows
    }

    /// 点查：从指定行读取所有列，组装成 Row
    pub fn get_row(&self, offset: usize, field_names: &[String]) -> Option<Row> {
        if offset >= self.row_count || self.deleted[offset] {
            return None;
        }
        let key = self.keys[offset];
        let mut values = smallvec::smallvec![];
        for (col_idx, _fname) in field_names.iter().enumerate() {
            let cv = if col_idx < self.columns.len() && offset < self.columns[col_idx].row_count {
                self.columns[col_idx]
                    .get(offset)
                    .map(|v| super::utils::column_value_to_compact(&v))
                    .unwrap_or(CompactValue::Null)
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Some(Row {
            key,
            field_names: Arc::new(field_names.to_vec()),
            values,
        })
    }
}
