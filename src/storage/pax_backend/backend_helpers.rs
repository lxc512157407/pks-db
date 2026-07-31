//! PaxBackend 辅助函数和部分方法实现
//!
//! 从 backend_impl.rs 拆分以满足单文件不超过 300 行的架构约束。
//! 包含：锁辅助函数、事务快照、扫描方法、回滚逻辑、原子更新。

use super::*;
use crate::storage::columnar_store::ColumnValue;
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend};
use std::collections::HashMap;

// ========================================================================
// 锁辅助函数
// ========================================================================

/// 安全获取写锁（parking_lot 不会中毒，直接返回 guard）
#[inline]
pub(super) fn write_tables(
    tables: &parking_lot::RwLock<HashMap<String, PaxTable>>,
) -> PksResult<parking_lot::RwLockWriteGuard<'_, HashMap<String, PaxTable>>> {
    Ok(tables.write())
}

/// 安全获取读锁（parking_lot 不会中毒，直接返回 guard）
#[inline]
pub(super) fn read_tables(
    tables: &parking_lot::RwLock<HashMap<String, PaxTable>>,
) -> PksResult<parking_lot::RwLockReadGuard<'_, HashMap<String, PaxTable>>> {
    Ok(tables.read())
}

/// 获取指定表的读引用，表不存在时返回错误
pub(super) fn get_table_read<'a>(
    tables: &'a HashMap<String, PaxTable>,
    table: &str,
) -> PksResult<&'a PaxTable> {
    tables
        .get(table)
        .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))
}

/// 获取指定表的写引用，表不存在时返回错误
pub(super) fn get_table_write<'a>(
    tables: &'a mut HashMap<String, PaxTable>,
    table: &str,
) -> PksResult<&'a mut PaxTable> {
    tables
        .get_mut(table)
        .ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))
}

/// 将 Row 转换为回滚快照二进制
pub(super) fn row_snapshot_bytes(row: &Row, table: &str) -> Vec<u8> {
    crate::storage::bitcask_backend::serialize::serialize_row(row, table)
}

// ========================================================================
// 数据转换辅助
// ========================================================================

/// CompactValue 数组转 HashMap（字段名由 entity 定义）
///
/// P4.R1：接收实例级 entity_graph 参数，避免依赖全局 static ENTITY_GRAPH。
/// 保留原 unwrap_or_default 行为：schema 未注册时返回空 map（CompactValue
/// 不携带字段名，无法 fallback 到值自带字段名）。
pub(super) fn compact_values_to_map(
    table: &str,
    values: &[CompactValue],
    entity_graph: &dashmap::DashMap<String, crate::entity::EntityDef>,
) -> HashMap<String, Value> {
    let field_names = crate::entity::registry::get_entity(entity_graph, table)
        .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut map = HashMap::new();
    for (i, val) in values.iter().enumerate() {
        if i < field_names.len() {
            map.insert(field_names[i].clone(), val.to_json_value());
        }
    }
    map
}

/// 对已旋转 ColumnBlock 执行原子列更新
pub(super) fn apply_atomic_column_update(
    table: &mut PaxTable,
    key: i64,
    atomic_data: &HashMap<String, Value>,
) {
    if let Some(&(block_idx, offset)) = table.key_index.get(&key)
        && let Some(block) = table.blocks.get_mut(block_idx)
        && offset < block.row_count
        && !block.deleted[offset]
    {
        for (field_name, op_value) in atomic_data {
            if let Some(&col_idx) = table.field_index.get(field_name)
                && col_idx < block.columns.len()
                && offset < block.columns[col_idx].row_count
            {
                let current = block.columns[col_idx].get(offset).unwrap_or(ColumnValue::Null);
                let new_cv = utils::apply_atomic_op(&current, op_value);
                block.columns[col_idx].set(offset, new_cv);
                block.columns[col_idx].compute_zone_map();
            }
        }
    }
}

// ========================================================================
// PaxBackend 方法（从 backend_impl.rs 拆分）
// ========================================================================

impl PaxBackend {
    /// 保存事务快照（回滚用）
    pub(super) fn save_txn_snapshot(
        &self,
        txn_id: Option<&str>,
        table: &str,
        key: i64,
        old_row: Option<Row>,
    ) -> PksResult<()> {
        let Some(txn_id) = txn_id else {
            return Ok(());
        };
        let mut txns = self.transactions.write();
        let Some(txn) = txns.get_mut(txn_id) else {
            return Ok(());
        };
        let snapshot_key = format!("{}:{}", table, key);
        txn.snapshot.entry(snapshot_key).or_insert_with(|| {
            old_row
                .map(|r| row_snapshot_bytes(&r, table))
                .unwrap_or_default()
        });
        Ok(())
    }

    /// 全表扫描
    pub(super) fn do_scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        Ok(t.scan_all())
    }

    /// 投影扫描
    pub(super) fn do_scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        Ok(t.scan_projected(fields))
    }

    /// 过滤扫描（支持 GPU 加速）
    pub(super) fn do_scan_filtered(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }
        Ok(t.scan_filtered(filters))
    }

    /// 原始二进制扫描
    pub(super) fn do_scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        let rows = t.scan_all();
        Ok(rows
            .into_iter()
            .map(|row| {
                let key = row.key;
                let mut buf = Vec::with_capacity(row.values.len() * 16);
                for val in row.values.iter() {
                    crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
                }
                (key, buf)
            })
            .collect())
    }

    /// 范围扫描（利用 key_index 避免全表扫描）
    pub(super) fn do_scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = read_tables(&self.tables)?;
        let t = get_table_read(&tables, table)?;
        let matched_keys: Vec<i64> = t
            .key_index
            .keys()
            .filter(|&&k| k >= start && k <= end)
            .copied()
            .collect();
        let mut rows = Vec::with_capacity(matched_keys.len());
        for key in matched_keys {
            if let Some(row) = t.get(key) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// 回滚事务：从快照恢复旧行或删除新增行
    pub(super) fn do_rollback(&self, txn_id: &str) -> PksResult<()> {
        let txn = self.transactions.write().remove(txn_id);
        if let Some(txn) = txn {
            // W7: 从活跃事务集合移除
            self.timestamp_oracle.rollback(txn.begin_ts);
            for (snapshot_key, bytes) in txn.snapshot {
                let Some((table, key_str)) = snapshot_key.split_once(':') else {
                    continue;
                };
                let Ok(key) = key_str.parse::<i64>() else {
                    continue;
                };
                if bytes.is_empty() {
                    self.delete_binary(table, key)?;
                } else {
                    if let Some(row) =
                        crate::storage::bitcask_backend::serialize::deserialize_row(&bytes, table)
                    {
                        let values: Vec<CompactValue> = row.values.into_vec();
                        self.insert_binary(table, key, &values)?;
                    }
                }
            }
        }
        Ok(())
    }

    /// 测试辅助：读取指定表/块/列的 zone_map 统计信息（铁律 17 方案 2）
    #[doc(hidden)]
    pub fn zone_map_of(
        &self,
        table: &str,
        block_idx: usize,
        col_idx: usize,
    ) -> Option<crate::storage::zone_map::ZoneMap> {
        let tables = self.tables.read();
        let t = tables.get(table)?;
        t.blocks
            .get(block_idx)?
            .columns
            .get(col_idx)?
            .zone_map
            .clone()
    }

    // ------------------------------------------------------------------
    // Phase 6: 热度追踪（学习率）
    // ------------------------------------------------------------------

    /// 记录表在 bitcask 热区的一次命中。
    /// get/scan 命中 bitcask 时调用，用于旋转决策。
    pub(super) fn touch_heat(&self, table: &str) {
        let t = now_ms();
        let mut tracker = self.heat_tracker.lock();
        tracker.entry(table.to_string()).or_default().touch(t);
    }

    /// 判断表的 bitcask 热区是否处于"热"状态。
    /// 热表跳过旋转（保留行存，点查快）。
    pub fn is_table_hot(&self, table: &str) -> bool {
        let t = now_ms();
        let tracker = self.heat_tracker.lock();
        tracker
            .get(table)
            .map(|h| h.is_hot(t))
            .unwrap_or(false)
    }

    // ------------------------------------------------------------------
    // bitcask 热区桥接辅助（显式 trait 调用，避免类型推断链过深）
    // ------------------------------------------------------------------

    /// 全表扫描 bitcask 热区
    pub(super) fn scan_bitcask(&self, table: &str) -> PksResult<Vec<Row>> {
        StorageBackend::scan(&self.bitcask, table)
    }

    /// 投影扫描 bitcask 热区
    pub(super) fn scan_projected_bitcask(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_projected(&self.bitcask, table, fields)
    }

    /// 过滤扫描 bitcask 热区
    pub(super) fn scan_filtered_bitcask(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_filtered(&self.bitcask, table, filters)
    }

    /// 原始二进制扫描 bitcask 热区
    pub(super) fn scan_raw_bitcask(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        StorageBackend::scan_raw(&self.bitcask, table)
    }

    /// 范围扫描 bitcask 热区
    pub(super) fn scan_range_bitcask(
        &self,
        table: &str,
        start: i64,
        end: i64,
    ) -> PksResult<Vec<Row>> {
        StorageBackend::scan_range(&self.bitcask, table, start, end)
    }

    // ------------------------------------------------------------------
    // 行合并辅助（pax 列存 + bitcask 热区去重）
    // ------------------------------------------------------------------

    /// 合并 pax 和 bitcask 的行，bitcask 数据优先（更新更及时）
    pub(super) fn merge_rows_by_key(base: &mut Vec<Row>, hot: Vec<Row>) {
        // 用 HashMap 按 key 去重，hot 覆盖 base
        let mut map: HashMap<i64, Row> = base.drain(..).map(|r| (r.key, r)).collect();
        for r in hot {
            map.insert(r.key, r);
        }
        base.extend(map.into_values());
    }

    /// 合并 pax 和 bitcask 的原始行，bitcask 优先
    pub(super) fn merge_raw_by_key(base: &mut Vec<(i64, Vec<u8>)>, hot: Vec<(i64, Vec<u8>)>) {
        let mut map: HashMap<i64, Vec<u8>> = base.drain(..).collect();
        for (k, v) in hot {
            map.insert(k, v);
        }
        base.extend(map.into_iter());
    }

    // ------------------------------------------------------------------
    // Phase 5: 行→列旋转（bitcask 热区 → pax 列存）
    // ------------------------------------------------------------------

    /// 将 bitcask 热区数据旋转成 pax 列存。
    ///
    /// 流程：
    /// 1. 持有 bitcask 锁，scan 获取热区快照
    /// 2. 行转列写入 pax（insert_compact_batch）
    /// 3. 逐条删除 bitcask 已旋转的 key（tombstone）
    ///
    /// 旋转期间持有 bitcask 锁，阻塞新写入（低频操作，可接受）。
    /// 返回旋转的行数。
    pub fn rotate_hot_to_cold(&self, table: &str) -> PksResult<usize> {
        // Phase 6: 热表跳过旋转（保留行存，点查快）
        if self.is_table_hot(table) {
            return Ok(0);
        }

        // 1. scan bitcask 热区快照
        let hot_rows = StorageBackend::scan(&self.bitcask, table)?;

        if hot_rows.is_empty() {
            return Ok(0);
        }

        let count = hot_rows.len();

        // 2. 行转列写入 pax 列存
        let batch: Vec<(i64, Vec<CompactValue>)> = hot_rows
            .iter()
            .map(|r| (r.key, r.values.to_vec()))
            .collect();

        {
            let mut tables = write_tables(&self.tables)?;
            if let Some(t) = tables.get_mut(table) {
                t.insert_compact_batch(batch);
            }
        }

        // 3. 清理 bitcask 热区（逐条 tombstone 删除）
        for row in &hot_rows {
            let _ = StorageBackend::delete_binary(&self.bitcask, table, row.key);
        }

        Ok(count)
    }

    /// 旋转所有表的热区数据到列存（save 前或定时触发）
    pub fn rotate_all_hot_to_cold(&self) -> PksResult<usize> {
        let tables = self.tables.read();
        let names: Vec<String> = tables.keys().cloned().collect();
        drop(tables);

        let mut total = 0;
        for name in &names {
            total += self.rotate_hot_to_cold(name)?;
        }
        Ok(total)
    }
}
