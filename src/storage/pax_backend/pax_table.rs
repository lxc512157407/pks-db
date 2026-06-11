/// PAX 表管理模块
///
/// PaxTable 是一张表的 PAX 存储，包含多个 PaxBlock 和写缓冲区

use crate::entity::EntityDef;
use crate::storage::aeris_filter::AerisFilter;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{ColumnValue, BLOCK_SIZE};
use crate::storage::pax_double_buffer::DirtyBitmap;
use crate::storage::pax_incremental::BlockDirtyMap;
use crate::storage::pax_parallel::{adaptive_threshold, parallel_scan_blocks, parallel_scan_filtered_blocks};
use crate::storage::pks_backend::{CompactValue, Row};
use crate::storage::tiered_store::TieredStore;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::Arc;

// ========================================================================
// PaxTable — 一张表的 PAX 存储
// ========================================================================

/// PAX 表：包含多个列式块和写缓冲区
pub struct PaxTable {
    /// 表 schema
    pub field_names: Vec<String>,
    /// field_name → field_index 映射
    pub field_index: HashMap<String, usize>,
    /// 已旋转的列式块
    pub blocks: Vec<super::pax_blocks::PaxBlock>,
    /// 写缓冲区（行格式，攒满后旋转）
    pub buffer: Vec<(i64, HashMap<String, Value>)>,
    /// Binary write buffer (CompactValue → ColumnValue, zero JSON)
    pub buffer_compact: Vec<(i64, Vec<ColumnValue>)>,
    /// key → (block_idx, row_offset) 索引
    pub key_index: HashMap<i64, (usize, usize)>,
    /// 总行数（含已删除）
    pub total_rows: usize,
    /// Aeris Filter — 自适应范围过滤器
    pub aeris: AerisFilter,
    /// 列级脏标记（增量 checkpoint 依据）
    pub dirty: DirtyBitmap,
    /// 块级脏标记（增量 checkpoint 只刷脏块）
    pub block_dirty: BlockDirtyMap,
    /// 三层内存管理器
    pub tiered: TieredStore,
}

impl PaxTable {
    /// 创建新的 PAX 表
    pub fn new(entity: &EntityDef) -> Self {
        let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let field_index: HashMap<String, usize> = field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), i))
            .collect();
        PaxTable {
            field_names,
            field_index,
            blocks: Vec::new(),
            buffer: Vec::with_capacity(BLOCK_SIZE),
            buffer_compact: Vec::with_capacity(BLOCK_SIZE),
            key_index: HashMap::new(),
            total_rows: 0,
            aeris: AerisFilter::new(),
            dirty: DirtyBitmap::new(entity.fields.len()),
            block_dirty: BlockDirtyMap::new(),
            tiered: TieredStore::with_default(),
        }
    }

    /// 写入一行到缓冲区，满则旋转
    pub fn insert_row(&mut self, key: i64, values: HashMap<String, Value>) {
        self.buffer.push((key, values));
        self.dirty.mark_all_dirty();

        if self.buffer.len() >= BLOCK_SIZE {
            self.flush_buffer();
        }
    }

    /// Binary path: CompactValue → ColumnValue, zero JSON conversion
    pub fn insert_compact_row(&mut self, key: i64, values: &[CompactValue]) {
        let cvs: Vec<ColumnValue> = values.iter().map(super::utils::compact_to_column_value).collect();
        self.buffer_compact.push((key, cvs));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// Flush compact buffer → column block (zero JSON)
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let num_rows = self.buffer_compact.len();
        let num_cols = self.field_names.len().max(
            self.buffer_compact.first().map(|(_, v)| v.len()).unwrap_or(0)
        );
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = self.buffer_compact.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, cvs) in self.buffer_compact.iter() {
                let cv = cvs.get(col_idx).cloned().unwrap_or(ColumnValue::Null);
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);

                if let ColumnValue::String(ref s) = col.data.last().unwrap() {
                    let field_name = self.field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            col.zone_map = Some(super::utils::compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);

        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer_compact.clear();
    }

    /// Rotate buffer → column block (legacy JSON path)
    pub fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let block = super::pax_blocks::PaxBlock::rotate_from_rows(&self.buffer, &self.field_names);

        // 建立 key 索引
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        // 更新 Aeris Filter
        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            self.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered.register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer.clear();
    }

    /// 点查
    pub fn get(&self, key: i64) -> Option<Row> {
        // 先查缓冲区（未旋转的行）
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let row = super::utils::values_to_row(key, values, &self.field_names);
                return Some(row);
            }
        }

        // 再查列式块
        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get(block_idx) {
                return block.get_row(offset, &self.field_names);
            }
        }

        None
    }

    /// 更新一行
    pub fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    for (field_name, new_value) in updates {
                        if let Some(&col_idx) = self.field_index.get(field_name) {
                            if col_idx < block.columns.len() {
                                let col = &mut block.columns[col_idx];
                                let cv = super::utils::json_to_column_value(new_value);
                                if offset < col.data.len() {
                                    col.data[offset] = cv;
                                    col.null_bitmap[offset] = col.data[offset].is_null();
                                    col.zone_map = Some(super::utils::compute_zone_map(&col.data));
                                    self.dirty.mark_dirty(col_idx);
                                }
                            }
                        }
                    }
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 删除一行
    pub fn delete_row(&mut self, key: i64) -> bool {
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    block.deleted[offset] = true;
                    self.key_index.remove(&key);
                    self.block_dirty.mark_block_dirty(block_idx);
                    return true;
                }
            }
        }
        false
    }

    /// 全扫描 — 自适应并行
    pub fn scan_all(&self) -> Vec<Row> {
        let threshold = adaptive_threshold();

        let mut rows = if self.blocks.len() >= threshold {
            parallel_scan_blocks(self.blocks.len(), |i| {
                self.blocks[i].scan_rows(&self.field_names)
            })
        } else {
            let mut r = Vec::with_capacity(self.total_rows);
            for block in &self.blocks {
                r.extend(block.scan_rows(&self.field_names));
            }
            r
        };

        // 扫描缓冲区
        for (key, values) in &self.buffer {
            rows.push(super::utils::values_to_row(*key, values, &self.field_names));
        }

        rows
    }

    /// 投影扫描
    pub fn scan_projected(&self, fields: &[String]) -> Vec<Row> {
        if fields.is_empty() {
            return self.scan_all();
        }

        let col_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| self.field_index.get(f).copied())
            .collect();

        let mut rows = Vec::with_capacity(self.total_rows);

        for block in &self.blocks {
            rows.extend(block.scan_rows_projected(&col_indices, fields));
        }

        // 缓冲区投影
        for (key, vals) in &self.buffer {
            let mut values = smallvec::smallvec![];
            for f in fields {
                let cv = match vals.get(f) {
                    Some(v) => CompactValue::from_json_value(v.clone()),
                    None => CompactValue::Null,
                };
                values.push(cv);
            }
            rows.push(Row {
                key: *key,
                field_names: Arc::new(fields.to_vec()),
                values,
            });
        }

        rows
    }

    /// 过滤扫描
    pub fn scan_filtered(&self, filters: &HashMap<String, Value>) -> Vec<Row> {
        let mut rows = Vec::new();

        // Aeris Filter：提取 key 范围条件
        let (key_low, key_high) = super::utils::extract_key_range(filters);
        let candidate_blocks: Vec<usize> = if let (Some(low), Some(high)) = (key_low, key_high) {
            self.aeris.query_range(low, high)
        } else if let Some(low) = key_low {
            self.aeris.query_range(low, i64::MAX)
        } else if let Some(high) = key_high {
            self.aeris.query_range(i64::MIN, high)
        } else {
            (0..self.blocks.len()).collect()
        };

        // 预计算过滤列索引
        let filter_cols: Vec<(usize, ColumnValue)> = filters
            .iter()
            .filter_map(|(name, val)| {
                self.field_index.get(name).map(|&idx| (idx, super::utils::json_to_column_value(val)))
            })
            .collect();

        let field_names_arc = Arc::new(self.field_names.clone());
        let num_fields = self.field_names.len();

        let scan_one_block = |block_idx: usize| -> Vec<Row> {
            let block = &self.blocks[block_idx];
            let mut block_rows = Vec::new();

            if !super::utils::block_may_match(block, filters, &self.field_index) {
                return block_rows;
            }

            if let Some(ref bloom) = block.bloom {
                let bloom_reject = filters.iter().any(|(name, val)| {
                    if let Value::String(s) = val {
                        bloom.has_field(name) && !bloom.might_contain(name, s)
                    } else {
                        false
                    }
                });
                if bloom_reject {
                    return block_rows;
                }
            }

            // SIMD 向量化过滤路径
            if filter_cols.len() == 1 {
                let (col_idx, ref filter_cv) = filter_cols[0];
                if let ColumnValue::Int64(target) = filter_cv {
                    if col_idx < block.columns.len() {
                        let matched_offsets = super::utils::simd_filter_i64_eq(&block.columns[col_idx].data, *target);

                        for offset in matched_offsets {
                            if offset >= block.row_count || block.deleted[offset] {
                                continue;
                            }
                            let mut values = smallvec::SmallVec::with_capacity(num_fields);
                            for ci in 0..num_fields {
                                let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                                    super::utils::column_value_to_compact(&block.columns[ci].data[offset])
                                } else {
                                    CompactValue::Null
                                };
                                values.push(cv);
                            }
                            block_rows.push(Row {
                                key: block.keys[offset],
                                field_names: Arc::clone(&field_names_arc),
                                values,
                            });
                        }
                        return block_rows;
                    }
                }
            }

            // 标量回退路径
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
                    let mut values = smallvec::SmallVec::with_capacity(num_fields);
                    for col_idx in 0..num_fields {
                        let cv = if col_idx < block.columns.len() && offset < block.columns[col_idx].data.len() {
                            super::utils::column_value_to_compact(&block.columns[col_idx].data[offset])
                        } else {
                            CompactValue::Null
                        };
                        values.push(cv);
                    }
                    block_rows.push(Row {
                        key: block.keys[offset],
                        field_names: Arc::clone(&field_names_arc),
                        values,
                    });
                }
            }
            block_rows
        };

        let threshold = adaptive_threshold();
        if candidate_blocks.len() >= threshold {
            rows.extend(parallel_scan_filtered_blocks(&candidate_blocks, |i| scan_one_block(i)));
        } else {
            for &block_idx in &candidate_blocks {
                rows.extend(scan_one_block(block_idx));
            }
        }

        // 缓冲区也检查
        for (key, vals) in &self.buffer {
            let row = super::utils::values_to_row(*key, vals, &self.field_names);
            if super::utils::row_matches_filters(&row, filters) {
                rows.push(row);
            }
        }

        rows
    }

    // ================================================================
    // TieredStore 集成方法
    // ================================================================

    /// 估算单个块的内存大小
    pub fn estimate_block_size(&self, block_idx: usize) -> usize {
        if let Some(block) = self.blocks.get(block_idx) {
            let col_size: usize = block.columns.iter().map(|c| {
                c.data.len() * 12 + c.null_bitmap.len() + 64
            }).sum();
            col_size + block.keys.len() * 8 + block.deleted.len()
        } else {
            0
        }
    }

    /// 确保块在 Hot 层
    pub fn ensure_block_hot(&mut self, block_idx: usize) {
        if self.blocks.get(block_idx).map_or(false, |b| !b.evicted) {
            self.tiered.touch_hot(block_idx);
            return;
        }

        if let Some((columns, keys, deleted, row_count)) = self.tiered.promote_block(block_idx) {
            if let Some(block) = self.blocks.get_mut(block_idx) {
                block.columns = columns;
                block.keys = keys;
                block.deleted = deleted;
                block.row_count = row_count;
                block.evicted = false;
            }
        }
    }

    /// 自动整理
    pub fn maybe_rebalance(&mut self) {
        let to_demote = self.tiered.needs_demotion();
        for block_idx in to_demote {
            if let Some(block) = self.blocks.get(block_idx) {
                if block.evicted {
                    continue;
                }
                let keys = block.keys.clone();
                let deleted = block.deleted.clone();
                let row_count = block.row_count;
                let columns = block.columns.clone();

                self.tiered.demote_block(block_idx, keys, deleted, row_count, &columns);

                if let Some(block) = self.blocks.get_mut(block_idx) {
                    block.columns.clear();
                    block.evicted = true;
                }
            }
        }

        let _evicted = self.tiered.evict_over_budget();
    }

    /// 获取分层存储统计
    pub fn tiered_stats(&self) -> crate::storage::tiered_store::TieredStats {
        self.tiered.stats()
    }
}
