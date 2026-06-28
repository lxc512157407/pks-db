//! PAX 表管理模块
//!
//! PaxTable 是一张表的 PAX 存储，包含多个 PaxBlock 和写缓冲区

use crate::entity::EntityDef;
use crate::storage::aeris_filter::AerisFilter;
use crate::storage::columnar_store::{BLOCK_SIZE, ColumnValue};
use crate::storage::pax_double_buffer::DirtyBitmap;
use crate::storage::pax_incremental::BlockDirtyMap;
use crate::storage::pks_backend::{CompactValue, Row};
use crate::storage::tiered_store::TieredStore;
use serde_json::Value;
use std::collections::HashMap;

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
        let cvs: Vec<ColumnValue> = values
            .iter()
            .map(super::utils::compact_to_column_value)
            .collect();
        self.buffer_compact.push((key, cvs));
        self.dirty.mark_all_dirty();

        if self.buffer_compact.len() >= BLOCK_SIZE {
            self.flush_buffer_compact();
        }
    }

    /// 点查
    pub fn get(&self, key: i64) -> Option<Row> {
        // 查询顺序反映数据新鲜度：buffer_compact（二进制路径）> buffer（JSON 路径）> blocks（已旋转列存）。
        // 二进制路径是 DSQP 协议主路径，写入晚于 JSON 路径，必须先查以保证返回最新值。
        // 逆序遍历（.rev()）取同 key 的最新写入，符合"后写覆盖先写"语义。
        for (k, cvs) in self.buffer_compact.iter().rev() {
            if *k == key {
                return Some(super::utils::compact_values_to_row(
                    key,
                    cvs,
                    &self.field_names,
                ));
            }
        }

        // JSON 缓冲区：兼容旧路径/测试代码的 insert_row 写入。
        for (k, values) in self.buffer.iter().rev() {
            if *k == key {
                let row = super::utils::values_to_row(key, values, &self.field_names);
                return Some(row);
            }
        }

        // 已旋转的列式块：key_index 定位 (block_idx, offset)，O(1) 索引 + 单行旋转。
        if let Some(&(block_idx, offset)) = self.key_index.get(&key)
            && let Some(block) = self.blocks.get(block_idx)
        {
            return block.get_row(offset, &self.field_names);
        }

        None
    }

    /// 更新一行
    pub fn update_row(&mut self, key: i64, updates: &HashMap<String, Value>) -> bool {
        // 修复：必须先刷 buffer_compact（binary/DSQP 路径），再刷 buffer（JSON 路径）。
        // insert_compact_row 写入 buffer_compact，若不先 flush，key_index 缺失该 key，
        // update_row 查 key_index 找不到行 → 静默返回 false → 更新丢失。
        self.flush_buffer_compact();
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key)
            && let Some(block) = self.blocks.get_mut(block_idx)
            && offset < block.row_count
            && !block.deleted[offset]
        {
            for (field_name, new_value) in updates {
                if let Some(&col_idx) = self.field_index.get(field_name)
                    && col_idx < block.columns.len()
                {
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
            self.block_dirty.mark_block_dirty(block_idx);
            return true;
        }
        false
    }

    /// 删除一行
    pub fn delete_row(&mut self, key: i64) -> bool {
        // 同 update_row：先刷 buffer_compact 再刷 buffer，确保 key_index 完整。
        self.flush_buffer_compact();
        self.flush_buffer();

        if let Some(&(block_idx, offset)) = self.key_index.get(&key)
            && let Some(block) = self.blocks.get_mut(block_idx)
            && offset < block.row_count
            && !block.deleted[offset]
        {
            block.deleted[offset] = true;
            self.key_index.remove(&key);
            self.block_dirty.mark_block_dirty(block_idx);
            return true;
        }
        false
    }
}
