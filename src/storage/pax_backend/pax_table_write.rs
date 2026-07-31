//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转成列式 PaxBlock 的逻辑。
//! 批量路径采用 fork-join：chunk 数超阈值时 rayon 并行构建 block 数据（CPU 密集），
//! 再串行注册到表（&mut self，避免数据竞争）。

use crate::entity::FieldType;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::types::{TypedColumn, VarLenBuffer};
use crate::storage::columnar_store::BLOCK_SIZE;
use crate::storage::pks_backend::CompactValue;
use crate::storage::pax_parallel::adaptive_threshold;
use rayon::prelude::*;

// ========================================================================
// Schema 驱动：列类型分类（零推断一遍扫描）
// ========================================================================

/// 列类型分类——将 FieldType / CompactValue 统一归为 4 种物理存储类型。
///
/// 有 schema 时从 FieldType 直接确定（零扫描）；
/// 无 schema 时从第一个非 Null 值确定（first-row-wins，极快）。
#[derive(Clone, Copy, PartialEq)]
enum ColKind {
    I64,
    F64,
    Bool,
    Str,
}

impl ColKind {
    /// 从 schema 的 FieldType 推断（零扫描，直接 match）
    #[inline]
    fn from_field_type(ft: &FieldType) -> Self {
        match ft {
            FieldType::F64 => ColKind::F64,
            FieldType::Bool => ColKind::Bool,
            FieldType::String | FieldType::Bytes | FieldType::Json | FieldType::Enum { .. }
            | FieldType::Array { .. } | FieldType::Struct { .. } => ColKind::Str,
            // I64/Serial/Date/Timestamp/Decimal/Uuid → 整数存储
            _ => ColKind::I64,
        }
    }

    /// 从 CompactValue 推断（无 schema 时的 first-row-wins）
    #[inline]
    fn from_compact_value(v: &CompactValue) -> Self {
        match v {
            CompactValue::F64(_) => ColKind::F64,
            CompactValue::Bool(_) => ColKind::Bool,
            CompactValue::SmallStr(_) | CompactValue::String(_) | CompactValue::Json(_) => {
                ColKind::Str
            }
            // I64/U64/Null → 整数存储
            _ => ColKind::I64,
        }
    }
}

impl super::PaxTable {
    /// 直接从 CompactValue 构建 PaxBlock（跳过 ColumnValue 中间层）
    ///
    /// Schema 驱动一遍扫描：
    /// - 有 field_types → 从 FieldType 直接确定列类型（零推断），match 直写
    /// - 无 field_types → first-row-wins，第一个非 Null 值确定列类型
    ///
    /// 零 ColumnValue：CompactValue 值直接 move 进 typed buffer，
    /// String 零 clone（move 语义）。
    /// 仅构建 PaxBlock（不注册，bench 诊断用）
    pub fn build_block_only(
        rows: Vec<(i64, Vec<CompactValue>)>,
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_from_compact_values(rows, field_names, field_types)
    }

    /// Schema 驱动一遍扫描构建列存 block。
    ///
    /// 有 schema：从 FieldType 直接确定列类型（零扫描推断），一遍填 typed buffer。
    /// 无 schema（field_types 空）：first-row-wins——每列第一个非 Null 值确定类型，
    /// 后续值按该类型强转/填充，一遍完成。
    fn build_block_from_compact_values(
        rows: Vec<(i64, Vec<CompactValue>)>,
        field_names: &[String],
        field_types: &[FieldType],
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
        let has_schema = !field_types.is_empty();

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

        // 每列一遍扫描填充 typed buffer
        for (col_idx, col_values) in cols.into_iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            let n = col_values.len();
            let mut null_bitmap = vec![false; n];
            let field_name = field_names
                .get(col_idx)
                .map(|s| s.as_str())
                .unwrap_or("");

            // 确定列类型：有 schema 直接用 FieldType（零扫描），无 schema first-row-wins
            let kind = if has_schema && col_idx < field_types.len() {
                ColKind::from_field_type(&field_types[col_idx])
            } else {
                col_values
                    .iter()
                    .find(|v| !matches!(v, CompactValue::Null))
                    .map(ColKind::from_compact_value)
                    .unwrap_or(ColKind::I64)
            };

            // 一遍扫描：null 标记 + 填充 typed buffer 同步完成
            let data = match kind {
                ColKind::Str => {
                    let mut buf = VarLenBuffer::with_capacity(n);
                    let bf = bloom.get_or_create(field_name, num_rows as u32);
                    for (i, v) in col_values.into_iter().enumerate() {
                        match v {
                            CompactValue::String(s) => {
                                bf.insert_str(&s);
                                buf.push_string(s);
                            }
                            CompactValue::SmallStr(s) => {
                                let st = s.as_str();
                                bf.insert_str(st);
                                buf.push(st.as_bytes());
                            }
                            CompactValue::Json(val) => {
                                let s = val.to_string();
                                bf.insert_str(&s);
                                buf.push_string(s);
                            }
                            CompactValue::Null => {
                                null_bitmap[i] = true;
                                buf.push(&[]);
                            }
                            CompactValue::I64(x) => buf.push_string(x.to_string()),
                            CompactValue::U64(x) => buf.push_string(x.to_string()),
                            CompactValue::F64(x) => buf.push_string(x.to_string()),
                            CompactValue::Bool(b) => buf.push_string(b.to_string()),
                        }
                    }
                    TypedColumn::Str(buf)
                }
                ColKind::F64 => {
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
                }
                ColKind::Bool => {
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
                }
                ColKind::I64 => {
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
                }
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

    /// Flush compact buffer → column block（CompactValue 直通 typed buffer）
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.buffer_compact);
        let block = Self::build_block_from_compact_values(rows, &self.field_names, &self.field_types);
        self.register_block(block);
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
                let field_types = &self.field_types;
                let built: Vec<_> = chunks
                    .into_par_iter()
                    .map(|chunk| Self::build_block_from_compact_values(chunk, field_names, field_types))
                    .collect();
                for block in built {
                    self.register_block(block);
                }
            } else {
                for chunk in chunks {
                    let block = Self::build_block_from_compact_values(chunk, &self.field_names, &self.field_types);
                    self.register_block(block);
                }
            }
        }

        // 剩余 < BLOCK_SIZE 行：直接存入 buffer_compact（零转换）
        for (key, values) in rows {
            self.buffer_compact.push((key, values));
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
