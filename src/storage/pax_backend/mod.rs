/// PAX 存储引擎
///
/// 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
/// 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
///
/// 核心思想：
///   - 写入: Row → PaxBuffer (行缓冲，Vec::push)
///   - 旋转: PaxBuffer → ColumnBlock × N 列 (一次性转换)
///   - 点查: key → (block_id, offset) → 每列读一个值 → 组装 Row
///   - 全扫: 只读目标列 + zone_map 跳过不匹配块 → 延迟物化

mod pax_blocks;
mod pax_table;
pub mod utils;

pub use pax_blocks::PaxBlock;
pub use pax_table::PaxTable;
pub use utils::compute_zone_map;

use crate::entity::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::gpu::{ColumnFilterInput, GpuExecutorRouter};
use crate::storage::pax_incremental::{IncrementalCheckpoint, IncrementalStats};
use crate::storage::pax_wal::{PaxWalManager, PaxWalOp};
use crate::storage::pks_backend::{CompactValue, Row, StorageBackend, Transaction};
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
                self.incremental.write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                    if let Some(block) = table.blocks.get(block_idx) {
                        utils::write_pax_block(w, block)
                    } else {
                        Ok(())
                    }
                }).map_err(|e| PksError::StorageError(format!("增量写失败: {}", e)))?;

                table.block_dirty.reset();
                self.incremental_stats.lock().record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 失败: {}", e))
        })?;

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
                if t.blocks.get(block_idx).map_or(false, |b| b.evicted) {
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

        self.wal.checkpoint().map_err(|e| {
            PksError::StorageError(format!("WAL checkpoint 失败: {}", e))
        })?;

        Ok(())
    }

    /// GPU 加速扫描过滤
    fn gpu_scan_filtered(&self, table: &PaxTable, filters: &HashMap<String, Value>) -> Option<Vec<Row>> {
        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None;
        }

        let mut column_inputs = Vec::new();
        for (name, val) in filters {
            if let Some(&col_idx) = table.field_index.get(name) {
                if col_idx < table.blocks[0].columns.len() {
                    let mut values = Vec::with_capacity(total_rows);
                    for block in &table.blocks {
                        if col_idx < block.columns.len() {
                            for cv in &block.columns[col_idx].data {
                                values.push(utils::column_value_to_f64(cv));
                            }
                        }
                    }

                    if let Some(op) = utils::parse_filter_op(val) {
                        column_inputs.push(ColumnFilterInput {
                            column: name.clone(),
                            values,
                            op,
                        });
                    }
                }
            }
        }

        if column_inputs.is_empty() {
            return None;
        }

        let result = self.gpu_router.scan_filter_with_threshold(&column_inputs, total_rows);

        let mut rows = Vec::with_capacity(result.count);
        let field_names = &table.field_names;
        let num_fields = field_names.len();

        for &row_idx in &result.row_indices {
            let row_idx = row_idx as usize;
            let mut remaining = row_idx;
            let mut block_idx = 0;
            let mut offset = 0;

            for (i, block) in table.blocks.iter().enumerate() {
                if remaining < block.row_count {
                    block_idx = i;
                    offset = remaining;
                    break;
                }
                remaining -= block.row_count;
                block_idx = i + 1;
            }

            if block_idx >= table.blocks.len() {
                continue;
            }

            let block = &table.blocks[block_idx];
            if offset >= block.row_count || block.deleted[offset] {
                continue;
            }

            let mut values = smallvec::SmallVec::with_capacity(num_fields);
            for ci in 0..num_fields {
                let cv = if ci < block.columns.len() && offset < block.columns[ci].data.len() {
                    utils::column_value_to_compact(&block.columns[ci].data[offset])
                } else {
                    CompactValue::Null
                };
                values.push(cv);
            }

            rows.push(Row {
                key: block.keys[offset],
                field_names: Arc::new(field_names.clone()),
                values,
            });
        }

        Some(rows)
    }
}

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// StorageBackend trait 实现
// ========================================================================

impl StorageBackend for PaxBackend {
    fn open(&self, path: &Path) -> PksResult<()> {
        if path.exists() {
            let mut tables = self.tables.write().unwrap();
            if let Ok(entries) = std::fs::read_dir(path) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) == Some("pax") {
                        if let Some(table_name) = p.file_stem().and_then(|s| s.to_str()) {
                            if let Some(entity) = crate::entity::get_entity(table_name) {
                                if let Ok(table) = utils::load_table_from_file(&p, &entity) {
                                    tables.insert(table_name.to_string(), table);
                                }
                            }
                        }
                    }
                }
            }
        }

        let _tables_clone = self.tables.read().unwrap().keys().cloned().collect::<Vec<_>>();
        let _ = self.wal.wal_replay(|table, key, op| {
            let mut tables = self.tables.write().unwrap();
            if let Some(t) = tables.get_mut(table) {
                match op {
                    PaxWalOp::Insert(values) => { t.insert_row(key, values.clone()); }
                    PaxWalOp::Update(updates) => { let _ = t.update_row(key, updates); }
                    PaxWalOp::Delete => { t.delete_row(key); }
                }
            }
        });

        Ok(())
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        tables.insert(entity.table_name.clone(), PaxTable::new(entity));
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Insert(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_row(key, values);
        Ok(())
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        for (key, values) in rows {
            t.insert_row(*key, values.clone());
        }
        Ok(())
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.insert_compact_row(key, values);
        Ok(())
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        if let Some(row) = t.get(key) {
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            Ok(Some(Arc::new(buf)))
        } else {
            Ok(None)
        }
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.get(key).map(Arc::new))
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(HashMap::new()));
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        let field_names = crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
            .unwrap_or_default();

        let mut values = HashMap::new();
        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                values.insert(field_names[i].clone(), val.to_json_value());
            }
        }

        t.update_row(key, &values);
        Ok(())
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Update(values.clone()));
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.update_row(key, &values);
        Ok(())
    }

    fn update_atomic(&self, table: &str, key: i64, atomic_data: &HashMap<String, Value>) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        t.flush_buffer();

        if let Some(&(block_idx, offset)) = t.key_index.get(&key) {
            if let Some(block) = t.blocks.get_mut(block_idx) {
                if offset < block.row_count && !block.deleted[offset] {
                    for (field_name, op_value) in atomic_data {
                        if let Some(&col_idx) = t.field_index.get(field_name) {
                            if col_idx < block.columns.len() && offset < block.columns[col_idx].data.len() {
                                let current = &block.columns[col_idx].data[offset];
                                let new_cv = utils::apply_atomic_op(current, op_value);
                                block.columns[col_idx].data[offset] = new_cv;
                                block.columns[col_idx].null_bitmap[offset] = false;
                                block.columns[col_idx].zone_map = Some(utils::compute_zone_map(&block.columns[col_idx].data));
                            }
                        }
                    }
                }
            }
        }

        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let _ = self.wal.wal_append(table, key, PaxWalOp::Delete);
        let mut tables = self.tables.write().unwrap();
        let t = tables.get_mut(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        t.delete_row(key);
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_all())
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        Ok(t.scan_projected(fields))
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.promote_warm_blocks(table);
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;

        if let Some(gpu_rows) = self.gpu_scan_filtered(t, filters) {
            return Ok(gpu_rows);
        }

        Ok(t.scan_filtered(filters))
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rows = t.scan_all();
        Ok(rows.into_iter().map(|row| {
            let key = row.key;
            let mut buf = Vec::with_capacity(row.values.len() * 16);
            for val in row.values.iter() {
                crate::storage::binary_codec::encode_value_to_bytes(val, &mut buf);
            }
            (key, buf)
        }).collect())
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let all = t.scan_all();
        Ok(all.into_iter().filter(|r| r.key >= start && r.key <= end).collect())
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        let tables = self.tables.read().unwrap();
        let t = tables.get(table).ok_or_else(|| PksError::StorageError(format!("表 {} 不存在", table)))?;
        let rotated: usize = t.blocks.iter().map(|b| b.row_count - b.deleted.iter().filter(|&&d| d).count()).sum();
        Ok((rotated + t.buffer.len()) as u64)
    }

    fn flush(&self) -> PksResult<()> {
        let mut tables = self.tables.write().unwrap();
        for (_, t) in tables.iter_mut() {
            t.flush_buffer();
        }
        Ok(())
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        Ok(Transaction {
            txn_id: txn_id.to_string(),
            status: crate::storage::pks_backend::TransactionStatus::Active,
            snapshot: HashMap::new(),
        })
    }

    fn commit(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }

    fn rollback(&self, _txn_id: &str) -> PksResult<()> {
        Ok(())
    }
}

// ========================================================================
// 测试
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{FieldDef, FieldType};

    fn make_test_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
                FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
                FieldDef { name: "salary".into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: "status".into(), field_type: FieldType::String, ..Default::default() },
            ],
            relations: HashMap::new(),
            mode: Default::default(),
        }
    }

    fn make_user_values(id: i64) -> HashMap<String, Value> {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(id));
        m.insert("name".into(), serde_json::json!(format!("user_{id}")));
        m.insert("age".into(), serde_json::json!(25 + id % 50));
        m.insert("salary".into(), serde_json::json!(50000.0 + id as f64 * 100.0));
        m.insert("status".into(), serde_json::json!("active"));
        m
    }

    #[test]
    fn test_pax_insert_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        backend.insert("users", 1, make_user_values(1)).unwrap();
        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_1"));
    }

    #[test]
    fn test_pax_rotate_and_get() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        let row = backend.get("users", 500).unwrap().unwrap();
        assert_eq!(row.key, 500);
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_500"));
        let row = backend.get("users", 1999).unwrap().unwrap();
        assert_eq!(row.key, 1999);
    }

    #[test]
    fn test_pax_scan() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 100);
    }

    #[test]
    fn test_pax_scan_projected() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..100i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        let rows = backend.scan_projected("users", &["name".into(), "age".into()]).unwrap();
        assert_eq!(rows.len(), 100);
        assert_eq!(rows[0].values.len(), 2);
    }

    #[test]
    fn test_pax_update() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        backend.insert("users", 1, make_user_values(1)).unwrap();
        for i in 2..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        let mut updates = HashMap::new();
        updates.insert("name".into(), serde_json::json!("updated_user"));
        backend.update("users", 1, updates).unwrap();
        let row = backend.get("users", 1).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("updated_user"));
    }

    #[test]
    fn test_pax_delete() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..2000i64 {
            backend.insert("users", i, make_user_values(i)).unwrap();
        }
        backend.delete("users", 500).unwrap();
        assert!(backend.get("users", 500).unwrap().is_none());
        let rows = backend.scan("users").unwrap();
        assert_eq!(rows.len(), 1999);
    }

    #[test]
    fn test_pax_scan_filtered() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        for i in 0..100i64 {
            let mut vals = make_user_values(i);
            if i % 2 == 0 {
                vals.insert("status".into(), serde_json::json!("inactive"));
            }
            backend.insert("users", i, vals).unwrap();
        }
        let mut filters = HashMap::new();
        filters.insert("status".into(), serde_json::json!("inactive"));
        let rows = backend.scan_filtered("users", &filters).unwrap();
        assert_eq!(rows.len(), 50);
    }

    #[test]
    fn test_pax_batch_insert() {
        let backend = PaxBackend::new();
        backend.create_table(&make_test_entity()).unwrap();
        let rows: Vec<(i64, HashMap<String, Value>)> = (0..5000i64).map(|i| (i, make_user_values(i))).collect();
        backend.insert_many("users", &rows).unwrap();
        let all = backend.scan("users").unwrap();
        assert_eq!(all.len(), 5000);
        let row = backend.get("users", 2500).unwrap().unwrap();
        assert_eq!(row.get("name").unwrap().as_str(), Some("user_2500"));
    }
}
