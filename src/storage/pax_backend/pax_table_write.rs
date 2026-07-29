//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转为列式 PaxBlock 的逻辑

use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnValue};

impl super::PaxTable {
    /// 从 compact 数据构建一个 PaxBlock 并注册索引/过滤器
    ///
    /// 提取自 flush_buffer_compact，供单条 flush 和批量旋转共用（铁律 22 去重）。
    /// 核心步骤：行→列转置 + Bloom Filter 构建 + ZoneMap 计算 + key 索引注册。
    fn build_block_from_compact(&mut self, rows: Vec<(i64, Vec<ColumnValue>)>) {
        if rows.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let num_rows = rows.len();
        let num_cols = self.field_names.len().max(
            rows.first()
                .map(|(_, v)| v.len())
                .unwrap_or(0),
        );
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            for (_, cvs) in rows.iter() {
                let cv = cvs.get(col_idx).cloned().unwrap_or(ColumnValue::Null);
                let is_null = cv.is_null();
                col.data.push(cv);
                col.null_bitmap.push(is_null);

                if let ColumnValue::String(s) = col.data.last().unwrap() {
                    let field_name = self
                        .field_names
                        .get(col_idx)
                        .map(|s| s.as_str())
                        .unwrap_or("");
                    bloom.insert(field_name, s, num_rows as u32);
                }
            }

            col.zone_map = Some(super::utils::compute_zone_map(&col.data));
        }

        block.bloom = Some(bloom);

        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            self.aeris.add_block(min_key, max_key);
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered
            .register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
    }

    /// Flush compact buffer → column block (zero JSON)
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.buffer_compact);
        self.build_block_from_compact(rows);
    }

    /// 批量插入并一次性旋转（百万级快速路径）
    ///
    /// 与 insert_compact_row 的逐条 push-检查-旋转不同，此方法：
    /// 1. 一次性追加所有行到 buffer（O(n) 无分支）
    /// 2. 直接按 BLOCK_SIZE 切分成 N 个 block（一次 drain，不逐条检查）
    ///
    /// 对标 Arrow RecordBatch / Parquet RowGroup 的批量构建方式。
    /// 10 万行：逐条路径 10 万次 if 检查 → 本方法 97 次 drain + build_block。
    pub fn insert_compact_batch(&mut self, rows: Vec<(i64, Vec<ColumnValue>)>) {
        if rows.is_empty() {
            return;
        }
        // 一次性追加，避免逐条 push 的 N 次容量检查
        self.buffer_compact.extend(rows);
        self.dirty.mark_all_dirty();

        // 批量旋转：一次性切出所有满载 block
        while self.buffer_compact.len() >= BLOCK_SIZE {
            let chunk: Vec<_> = self.buffer_compact.drain(..BLOCK_SIZE).collect();
            self.build_block_from_compact(chunk);
        }
        // 剩余 < BLOCK_SIZE 的行留在 buffer_compact，等下次插入或 flush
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
        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            self.aeris.add_block(min_key, max_key);
        }

        self.total_rows += block.row_count;
        self.blocks.push(block);
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered
            .register_hot(block_idx, self.estimate_block_size(block_idx));
        self.maybe_rebalance();
        self.buffer.clear();
    }
}
