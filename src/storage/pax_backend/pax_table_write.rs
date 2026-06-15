//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转为列式 PaxBlock 的逻辑

use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::ColumnValue;

impl super::PaxTable {
    /// Flush compact buffer → column block (zero JSON)
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }

        let block_idx = self.blocks.len();
        let num_rows = self.buffer_compact.len();
        let num_cols = self.field_names.len().max(
            self.buffer_compact
                .first()
                .map(|(_, v)| v.len())
                .unwrap_or(0),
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
            self.aeris
                .add_block(min_key.min(max_key), min_key.max(max_key));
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
