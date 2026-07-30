//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转成列式 PaxBlock 的逻辑。
//! 批量路径采用 fork-join：chunk 数超阈值时 rayon 并行构建 block 数据（CPU 密集），
//! 再串行注册到表（&mut self，避免数据竞争）。

use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::types::TypedColumn;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnValue};
use crate::storage::pks_backend::CompactValue;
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

    /// 直接从 CompactValue 构建 PaxBlock（跳过 ColumnValue 中间层）
    ///
    /// CompactValue 只有 8 变体，类型推断极简：
    /// - 有 String/SmallStr/Json → Str
    /// - 否则有 F64 → F64（数值 widen）
    /// - 否则有 Bool → Bool
    /// - 默认 I64
    ///
    /// 零 ColumnValue：CompactValue 值直接 move 进 typed buffer，
    /// String 零 clone（move 语义）。
    /// 仅构建 PaxBlock（不注册，bench 诊断用）
    pub fn build_block_only(
        rows: Vec<(i64, Vec<CompactValue>)>,
        field_names: &[String],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_from_compact_values(rows, field_names)
    }

    fn build_block_from_compact_values(
        rows: Vec<(i64, Vec<CompactValue>)>,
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

        // move 转置：行 → 列（零 clone，rows 按值消费）
        let mut cols: Vec<Vec<CompactValue>> = (0..num_cols)
            .map(|_| Vec::with_capacity(num_rows))
            .collect();
        for (_, cvs) in rows.into_iter() {
            for (i, cv) in cvs.into_iter().enumerate() {
                if i < num_cols {
                    cols[i].push(cv);
                }
            }
        }

        // 每列直接构建二进制 buffer
        for (col_idx, col_values) in cols.into_iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            let n = col_values.len();
            let mut null_bitmap = vec![false; n];
            let field_name = field_names
                .get(col_idx)
                .map(|s| s.as_str())
                .unwrap_or("");

            // 类型推断 + null 标记（一遍扫描）
            let mut is_str = false;
            let mut is_f64 = false;
            let mut is_bool = false;
            for (i, v) in col_values.iter().enumerate() {
                match v {
                    CompactValue::Null => {
                        null_bitmap[i] = true;
                    }
                    CompactValue::Bool(_) => is_bool = true,
                    CompactValue::I64(_) | CompactValue::U64(_) => {}
                    CompactValue::F64(_) => is_f64 = true,
                    CompactValue::SmallStr(_) | CompactValue::String(_) | CompactValue::Json(_) => {
                        is_str = true;
                    }
                }
            }

            // 填充 typed buffer（Str 路径 move 消费，零 String clone）
            let data = if is_str {
                let mut buf = Vec::with_capacity(n);
                // 每列只 get_or_create 一次（避免每个值都 field.to_string() + HashMap lookup）
                let bf = bloom.get_or_create(field_name, num_rows as u32);
                for v in col_values.into_iter() {
                    match v {
                        CompactValue::String(s) => {
                            bf.insert_str(&s); // move 前 insert
                            buf.push(s); // move!
                        }
                        CompactValue::SmallStr(s) => {
                            let st = s.as_str().to_string();
                            bf.insert_str(&st);
                            buf.push(st);
                        }
                        CompactValue::Null => {
                            buf.push(String::new());
                        }
                        CompactValue::I64(x) => buf.push(x.to_string()),
                        CompactValue::U64(x) => buf.push(x.to_string()),
                        CompactValue::F64(x) => buf.push(x.to_string()),
                        CompactValue::Bool(b) => buf.push(b.to_string()),
                        CompactValue::Json(v) => buf.push(v.to_string()),
                    }
                }
                TypedColumn::Str(buf)
            } else if is_f64 {
                let mut buf = Vec::with_capacity(n);
                for (i, v) in col_values.iter().enumerate() {
                    match v {
                        CompactValue::F64(x) => buf.push(*x),
                        CompactValue::I64(x) => buf.push(*x as f64),
                        CompactValue::U64(x) => buf.push(*x as f64),
                        CompactValue::Null => {
                            null_bitmap[i] = true;
                            buf.push(0.0);
                        }
                        _ => buf.push(0.0),
                    }
                }
                TypedColumn::F64(buf)
            } else if is_bool {
                let mut buf = Vec::with_capacity(n);
                for (i, v) in col_values.iter().enumerate() {
                    match v {
                        CompactValue::Bool(b) => buf.push(*b),
                        CompactValue::Null => {
                            null_bitmap[i] = true;
                            buf.push(false);
                        }
                        _ => buf.push(false),
                    }
                }
                TypedColumn::Bool(buf)
            } else {
                let mut buf = Vec::with_capacity(n);
                for (i, v) in col_values.iter().enumerate() {
                    match v {
                        CompactValue::I64(x) => buf.push(*x),
                        CompactValue::U64(x) => buf.push(*x as i64),
                        CompactValue::Null => {
                            null_bitmap[i] = true;
                            buf.push(0);
                        }
                        _ => buf.push(0),
                    }
                }
                TypedColumn::I64(buf)
            };

            col.data = data;
            col.null_bitmap = null_bitmap;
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
    /// 满载 chunk 直接从 CompactValue 构建二进制（零 ColumnValue），
    /// 剩余 < BLOCK_SIZE 行转 ColumnValue 存入 buffer_compact（查询路径需要）。
    pub fn insert_compact_batch(&mut self, rows: Vec<(i64, Vec<CompactValue>)>) {
        if rows.is_empty() {
            return;
        }
        self.dirty.mark_all_dirty();

        // 满载 chunk 直接构建二进制（跳过 ColumnValue，跳过 buffer_compact）
        let mut chunks: Vec<Vec<(i64, Vec<CompactValue>)>> = Vec::new();
        let mut rows = rows;
        while rows.len() >= BLOCK_SIZE {
            chunks.push(rows.drain(..BLOCK_SIZE).collect());
        }
        // rows 里只剩 < BLOCK_SIZE 的 remainder

        // fork-join：chunk 数超阈值时并行构建，再串行注册
        if !chunks.is_empty() {
            let threshold = adaptive_threshold();
            if chunks.len() >= threshold {
                let field_names = &self.field_names;
                let built: Vec<_> = chunks
                    .into_par_iter()
                    .map(|chunk| Self::build_block_from_compact_values(chunk, field_names))
                    .collect();
                for block in built {
                    self.register_block(block);
                }
            } else {
                for chunk in chunks {
                    let block = Self::build_block_from_compact_values(chunk, &self.field_names);
                    self.register_block(block);
                }
            }
        }

        // 剩余 < BLOCK_SIZE 行：转 ColumnValue 存入 buffer_compact
        for (key, values) in rows {
            let cvs: Vec<_> = values
                .iter()
                .map(super::utils::compact_to_column_value)
                .collect();
            self.buffer_compact.push((key, cvs));
        }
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
