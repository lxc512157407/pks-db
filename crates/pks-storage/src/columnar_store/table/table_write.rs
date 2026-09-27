//! ColumnarTable 写入面（自 mod.rs 1:1 下沉）：单行/批量插入与缓冲 flush。

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use super::super::block::{BLOCK_SIZE, ColumnBlock};
use super::super::types::Encoding;
use super::super::types::{Aggregation, ColumnType, ColumnValue, compare_values};
use super::super::zone_map::ZoneMap;

use super::{BlockStats, ColumnFilter, ColumnarTable, ColumnDef, ColumnarSchema, DEFAULT_FLUSH_INTERVAL};

impl ColumnarTable {
    pub fn new(schema: ColumnarSchema) -> Self {
        let n_cols = schema.columns.len();
        let mut columns = HashMap::new();
        for col in &schema.columns {
            columns.entry(col.name.clone()).or_insert_with(Vec::new);
        }
        ColumnarTable {
            schema,
            columns,
            row_count: 0,
            write_buffer_cols: (0..n_cols).map(|_| Vec::new()).collect(),
            buffer_row_count: 0,
            last_flush: Instant::now(),
            flush_interval: DEFAULT_FLUSH_INTERVAL,
        }
    }

    /// 配置 flush 间隔（高并发可调大攒更大批量，低延迟场景可调小）
    pub fn set_flush_interval(&mut self, interval: Duration) {
        self.flush_interval = interval;
    }

    /// 插入一行（列格式 buffer：直接按列索引追加，零转置）
    ///
    /// 每条立即 flush（保证读路径可见性）。适用于低频单条插入。
    ///
    /// **批量场景请用 [`insert_batch`](Self::insert_batch)**：
    /// insert_row 每条触发 flush_buffer → rayon 构建一次 ColumnBlock，
    /// N 行 = N 次 rayon fork-join。insert_batch 一次性并行构建，吞吐高 ~500x。
    pub fn insert_row(&mut self, row: HashMap<String, ColumnValue>) {
        for (i, col) in self.schema.columns.iter().enumerate() {
            let val = row.get(&col.name).cloned().unwrap_or(ColumnValue::Null);
            if let Some(buf) = self.write_buffer_cols.get_mut(i) {
                buf.push(val);
            }
        }
        self.buffer_row_count += 1;
        self.flush_buffer(); // 每条立即 flush（保证读路径可见性）
    }

    /// 纯时间触发：超过 flush_interval 就 flush（单一变量，自动适配批量大小）
    pub fn maybe_flush(&mut self) {
        if self.last_flush.elapsed() >= self.flush_interval {
            self.flush_buffer();
        }
    }

    /// 强制 flush：列格式 buffer → 直接并行构建 ColumnBlock（零转置）
    pub fn flush_buffer(&mut self) {
        if self.buffer_row_count == 0 {
            self.last_flush = Instant::now();
            return;
        }

        let col_defs: &[ColumnDef] = &self.schema.columns;
        let n = self.buffer_row_count;

        // 取走列格式 buffer（move，零 clone），重置 buffer
        let cols = std::mem::replace(
            &mut self.write_buffer_cols,
            (0..col_defs.len())
                .map(|_| Vec::with_capacity(BLOCK_SIZE))
                .collect(),
        );
        self.buffer_row_count = 0;

        // 并行列构建：每列一个 rayon task，from_slice 直接走二进制边界
        let built: Vec<Vec<ColumnBlock>> = cols
            .into_par_iter()
            .map(|col_values| {
                col_values
                    .chunks(BLOCK_SIZE)
                    .map(|chunk| {
                        let mut block = ColumnBlock::from_slice(chunk);
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        // 串行注册
        self.row_count += n;
        for (i, blocks) in built.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
        self.last_flush = Instant::now();
    }

    /// 批量插入（并行优化路径）
    ///
    /// 按列并行：每列独立抽取值 + 构建所有 block，完全无中间转置。
    /// 列数即并行度，列越多加速越明显。
    ///
    /// 相比逐行 insert_row 的优势：
    /// - 无逐行块满检查（insert_row 每行检查 is_full）
    /// - 无逐行 finalize（块满自动触发，批量一次性）
    /// - 列间完全并行（rayon fork-join）
    pub fn insert_batch(&mut self, rows: Vec<HashMap<String, ColumnValue>>) {
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        self.row_count += n;

        let col_defs: &[ColumnDef] = &self.schema.columns;

        // 按列并行：每列独立抽取 + 分块构建（无中间 col_data 转置）
        let built: Vec<Vec<ColumnBlock>> = col_defs
            .into_par_iter()
            .map(|col_def| {
                // 1. 抽取本列所有值
                let values: Vec<ColumnValue> = rows
                    .iter()
                    .map(|row| row.get(&col_def.name).cloned().unwrap_or(ColumnValue::Null))
                    .collect();

                // 2. 按 BLOCK_SIZE 分块并行构建
                values
                    .par_chunks(BLOCK_SIZE)
                    .map(|chunk| {
                        let mut block = ColumnBlock::from_values(chunk.to_vec());
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect();

        // 串行注册：按列追加构建好的 blocks
        for (i, blocks) in built.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
    }

    /// 批量插入（compact 格式，无 HashMap，最高吞吐路径）
    ///
    /// 每行是按 schema 列序排列的值数组（与 PaxTable::insert_compact_batch 对齐），
    /// 无需 HashMap 查找，直接按列索引转置 + 并行构建。
    ///
    /// 性能：纯构建可达 25M+ rows/s（无 HashMap 开销时）。
    pub fn insert_batch_compact(&mut self, rows: Vec<Vec<ColumnValue>>) {
        if rows.is_empty() {
            return;
        }
        let n = rows.len();
        self.row_count += n;

        let n_cols = self.schema.columns.len();
        let col_defs: &[ColumnDef] = &self.schema.columns;

        // 零 clone 并行转置+构建：按 BLOCK_SIZE 切 chunk，每个 chunk 独立 move 转置+构建
        // 关键：转置和构建在同一 chunk 内完成（局部 cache 友好），多 chunk 并行
        // 相比串行转置（500万 push 单线程），这里每个 chunk 只有 1024×n_cols push 且多 chunk 并行
        let mut rows = rows;
        let mut chunks: Vec<Vec<Vec<ColumnValue>>> = Vec::new();
        while !rows.is_empty() {
            let take = BLOCK_SIZE.min(rows.len());
            let chunk: Vec<_> = rows.drain(..take).collect();
            chunks.push(chunk);
        }

        // 并行：每个 chunk 独立 move 转置（零 clone）+ 构建 ColumnBlock
        // 返回 [chunk][col_block]：每个 chunk 产 n_cols 个 block（按列序）
        let built: Vec<Vec<ColumnBlock>> = chunks
            .into_par_iter()
            .map(|chunk_rows| {
                // 局部 move 转置（1024×n_cols push，cache 友好）
                let mut cols: Vec<Vec<ColumnValue>> = (0..n_cols)
                    .map(|_| Vec::with_capacity(chunk_rows.len()))
                    .collect();
                for row in chunk_rows {
                    for (i, val) in row.into_iter().enumerate() {
                        if i < n_cols {
                            cols[i].push(val); // move，零 clone
                        }
                    }
                }
                // 构建 blocks（每列一个，保序）
                cols.into_iter()
                    .map(|col_values| {
                        let mut block = ColumnBlock::from_slice(&col_values);
                        block.compute_zone_map_and_encode();
                        block
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();

        // 合并：[chunk][col_block] → [col][blocks]（按列重新归类）
        let mut merged: Vec<Vec<ColumnBlock>> = (0..n_cols).map(|_| Vec::new()).collect();
        for chunk_blocks in built {
            for (col_idx, block) in chunk_blocks.into_iter().enumerate() {
                if col_idx < n_cols {
                    merged[col_idx].push(block);
                }
            }
        }

        // 串行注册
        for (i, blocks) in merged.into_iter().enumerate() {
            let col_name = &col_defs[i].name;
            if let Some(existing) = self.columns.get_mut(col_name) {
                existing.extend(blocks);
            }
        }
    }
}
