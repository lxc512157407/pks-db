//! PAX 存储引擎
//!
//! 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
//! 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
//!
//! 核心思想：
//!   - 写入: Row → PaxBuffer (行缓冲，Vec::push)
//!   - 旋转: PaxBuffer → ColumnBlock × N 列 (一次性转换)
//!   - 点查: key → (block_id, offset) → 每列读一个值 → 组装 Row
//!   - 全扫: 只读目标列 + zone_map 跳过不匹配块 → 延迟物化

mod backend_impl;
mod pax_blocks;
mod pax_scan_filter;
mod pax_table;
mod pax_table_scan;
mod pax_table_tiered;
mod pax_table_write;
#[cfg(test)]
mod tests;
pub mod utils;

pub use pax_blocks::PaxBlock;
pub use pax_table::PaxTable;
pub use utils::compute_zone_map;

use crate::error::{PksError, PksResult};
use crate::storage::gpu::{ColumnFilterInput, GpuExecutorRouter};
use crate::storage::pax_incremental::{IncrementalCheckpoint, IncrementalStats};
use crate::storage::pax_wal::PaxWalManager;
use crate::storage::pks_backend::{CompactValue, Row, Transaction};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// ========================================================================
// PaxBackend — PAX 存储引擎
// ========================================================================

/// PAX 存储引擎
pub struct PaxBackend {
    tables: RwLock<HashMap<String, PaxTable>>,
    gpu_router: GpuExecutorRouter,
    wal: PaxWalManager,
    transactions: RwLock<HashMap<String, Transaction>>,
    incremental: IncrementalCheckpoint,
    incremental_stats: parking_lot::Mutex<IncrementalStats>,
}

impl PaxBackend {
    /// 创建纯内存引擎
    pub fn new() -> Self {
        PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal: PaxWalManager::new_in_memory(),
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        }
    }

    /// 创建带 WAL 持久化的引擎
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let wal = PaxWalManager::new_with_wal(&data_dir)?;
        Ok(PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal,
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
        })
    }

    /// 增量持久化
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        let _ = std::fs::create_dir_all(path);
        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;

        for (name, table) in tables.iter_mut() {
            if !table.buffer.is_empty() {
                table.flush_buffer();
            }
            if !table.buffer_compact.is_empty() {
                table.flush_buffer_compact();
            }

            let pax_path = path.join(format!("{}.pax", name));
            let total_blocks = table.blocks.len();
            let dirty_blocks = table.block_dirty.dirty_blocks();

            if dirty_blocks.is_empty() {
                continue;
            }

            if self.incremental.should_merge() || !pax_path.exists() {
                let fnames = table.field_names.clone();
                utils::flush_table_to_file(table, &pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                let _fnames = table.field_names.clone();
                self.incremental
                    .write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                        if let Some(block) = table.blocks.get(block_idx) {
                            utils::write_pax_block(w, block)
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|e| PksError::StorageError(format!("增量写失败: {}", e)))?;

                table.block_dirty.reset();
                self.incremental_stats
                    .lock()
                    .record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        self.wal
            .checkpoint()
            .map_err(|e| PksError::StorageError(format!("WAL checkpoint 失败: {}", e)))?;

        Ok(())
    }

    /// 获取增量检查点统计
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// 提升 Warm 块回 Hot
    fn promote_warm_blocks(&self, table: &str) {
        let mut tables = self.tables.write().unwrap();
        if let Some(t) = tables.get_mut(table) {
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).is_some_and(|b| b.evicted) {
                    t.ensure_block_hot(block_idx);
                }
            }
        }
    }

    /// 获取表的分层存储统计
    pub fn tiered_stats(&self, table: &str) -> Option<crate::storage::tiered_store::TieredStats> {
        let tables = self.tables.read().unwrap();
        tables.get(table).map(|t| t.tiered_stats())
    }

    /// 将所有表 flush 到磁盘
    pub fn save(&self, path: &Path) -> PksResult<()> {
        let _ = std::fs::create_dir_all(path);

        let mut tables = self
            .tables
            .write()
            .map_err(|e| PksError::InvalidOperation(format!("write lock: {}", e)))?;
        for (name, table) in tables.iter_mut() {
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            utils::flush_table_to_file(table, &pax_path, &fnames)?;
            table.dirty.reset();
            table.block_dirty.reset();
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        self.wal
            .checkpoint()
            .map_err(|e| PksError::StorageError(format!("WAL checkpoint 失败: {}", e)))?;

        Ok(())
    }

    /// GPU 加速扫描过滤（阈值 5000 行）
    fn gpu_scan_filtered(
        &self,
        table: &PaxTable,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None;
        }

        let column_inputs = Self::extract_gpu_column_inputs(table, filters, total_rows);
        if column_inputs.is_empty() {
            return None;
        }

        let result = self
            .gpu_router
            .scan_filter_with_threshold(&column_inputs, total_rows);
        Some(Self::build_rows_from_gpu_indices(
            table,
            &result.row_indices,
        ))
    }

    /// 从过滤条件提取 GPU 所需的列数据
    fn extract_gpu_column_inputs(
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
                if let Some(op) = utils::parse_filter_op(val) {
                    inputs.push(ColumnFilterInput {
                        column: name.clone(),
                        values,
                        op,
                    });
                }
            }
        }
        inputs
    }

    /// 收集指定列的所有 f64 值（跨 block）
    fn collect_column_f64(table: &PaxTable, col_idx: usize, capacity: usize) -> Vec<f64> {
        let mut values = Vec::with_capacity(capacity);
        for block in &table.blocks {
            if col_idx < block.columns.len() {
                for cv in &block.columns[col_idx].data {
                    values.push(utils::column_value_to_f64(cv));
                }
            }
        }
        values
    }

    /// 根据 GPU 返回的行索引构建 Row 列表
    fn build_rows_from_gpu_indices(table: &PaxTable, row_indices: &[u32]) -> Vec<Row> {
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
    fn locate_row(table: &PaxTable, mut remaining: usize) -> Option<(usize, usize)> {
        for (i, block) in table.blocks.iter().enumerate() {
            if remaining < block.row_count {
                return Some((i, remaining));
            }
            remaining -= block.row_count;
        }
        None
    }

    /// 从 block 的指定 offset 组装一行 Row
    fn assemble_row(
        block: &PaxBlock,
        offset: usize,
        field_names: &[String],
        num_fields: usize,
    ) -> Row {
        let mut values = smallvec::SmallVec::with_capacity(num_fields);
        for ci in 0..num_fields {
            let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                utils::column_value_to_compact(&block.columns[ci].data[offset])
            } else {
                CompactValue::Null
            };
            values.push(cv);
        }
        Row {
            key: block.keys[offset],
            field_names: Arc::new(field_names.to_vec()),
            values,
        }
    }
}

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

// StorageBackend trait 实现已移至 backend_impl.rs
