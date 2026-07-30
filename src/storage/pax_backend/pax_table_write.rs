//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转成列式 PaxBlock 的逻辑。
//! 批量路径采用 fork-join：chunk 数超阈值时 rayon 并行构建 block 数据（CPU 密集），
//! 再串行注册到表（&mut self，避免数据竞争）。

use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnValue};
use crate::storage::pax_parallel::adaptive_threshold;
use rayon::prelude::*;

impl super::PaxTable {
    /// 纯数据构建：行→列转置 + Bloom Filter + ZoneMap（无 &mut self，可并行）
    ///
    /// fork 阶段：只产出一个独立的 PaxBlock，不触碰 self 的任何可变状态，
    /// 因此多个 chunk 可由 rayon 并行调用此函数。
    fn build_block_data(
        rows: Vec<(i64, Vec<ColumnValue>)>,
        field_names: &[String],
    ) -> super::pax_blocks::PaxBlock {
        let num_rows = rows.len();
        let num_cols = field_names
            .len()
            .max(rows.first().map(|(_, v)| v.len()).unwrap_or(0));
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

                if let ColumnValue::Str(s) = &cv {
                    let field_name = field_names
                        .get(col_idx)
                        .map(|s| s.as_str())
                        .unwrap_or("");
                    bloom.insert(field_name, s, num_rows as u32);
                }

                col.push(cv);
            }

            col.finalize();
            col.compute_zone_map();
        }

        block.bloom = Some(bloom);
        block
    }

    /// 注册已构建的 block 到表（join 阶段：串行，&mut self）
    ///
    /// 负责 push blocks + key_index 注册 + aeris 范围更新 + tiered 热层注册
    /// + 脏块标记 + 自动再平衡。
    fn register_block(&mut self, block: super::pax_blocks::PaxBlock) {
        let block_idx = self.blocks.len();

        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) =
            (block.keys.iter().min(), block.keys.iter().max())
        {
            self.aeris.add_block(min_key, max_key);
        }

        self.total_rows += block.row_count;
        self.block_dirty.mark_block_dirty(block_idx);
        self.tiered
            .register_hot(block_idx, self.estimate_block_size(block_idx));
        self.blocks.push(block);
        self.maybe_rebalance();
    }

    /// 从 compact 数据构建一个 PaxBlock 并注册（单条 flush 路径共用）
    fn build_block_from_compact(&mut self, rows: Vec<(i64, Vec<ColumnValue>)>) {
        if rows.is_empty() {
            return;
        }
        let block = Self::build_block_data(rows, &self.field_names);
        self.register_block(block);
    }

    /// Flush compact buffer → column block (zero JSON)
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.buffer_compact);
        self.build_block_from_compact(rows);
    }

    /// 批量插入并一次性旋转（百万级快速路径，fork-join 并行构建）
    ///
    /// 与 insert_compact_row 的逐条 push-检查-旋转不同，此方法：
    /// 1. 一次性追加所有行到 buffer（O(n) 无分支）
    /// 2. 直接按 BLOCK_SIZE 切分成 N 个 chunk
    /// 3. chunk 数 ≥ 并行阈值时，rayon 并行构建 block 数据（CPU 密集：转置+Bloom+ZoneMap）
    /// 4. 串行注册到表（&mut self，避免数据竞争）
    ///
    /// fork-join 的正确性：build_block_data 是纯函数（不触碰 self），
    /// register_block 是串行的（唯一修改 self 的地方）。
    pub fn insert_compact_batch(&mut self, rows: Vec<(i64, Vec<ColumnValue>)>) {
        if rows.is_empty() {
            return;
        }
        // 一次性追加，避免逐条 push 的 N 次容量检查
        self.buffer_compact.extend(rows);
        self.dirty.mark_all_dirty();

        // 批量旋转：一次性切出所有满载 chunk
        let mut chunks: Vec<Vec<(i64, Vec<ColumnValue>)>> = Vec::new();
        while self.buffer_compact.len() >= BLOCK_SIZE {
            let chunk: Vec<_> = self.buffer_compact.drain(..BLOCK_SIZE).collect();
            chunks.push(chunk);
        }
        if chunks.is_empty() {
            return;
        }

        // fork-join：chunk 数超阈值时并行构建，再串行注册
        let threshold = adaptive_threshold();
        if chunks.len() >= threshold {
            let field_names = &self.field_names;
            let built: Vec<_> = chunks
                .into_par_iter()
                .map(|chunk| Self::build_block_data(chunk, field_names))
                .collect();
            for block in built {
                self.register_block(block);
            }
        } else {
            for chunk in chunks {
                let block = Self::build_block_data(chunk, &self.field_names);
                self.register_block(block);
            }
        }
        // 剩余 < BLOCK_SIZE 的行留在 buffer_compact，等下次插入或 flush
    }

    /// Flush JSON buffer → column block（复用 register_block，消除重复逻辑）
    pub fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        let block = super::pax_blocks::PaxBlock::rotate_from_rows(&self.buffer, &self.field_names);
        self.register_block(block);
        self.buffer.clear();
    }
}
