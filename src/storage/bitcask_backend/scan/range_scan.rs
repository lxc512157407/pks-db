/// 范围扫描和辅助操作实现
use crate::error::{PksError, PksResult};
use crate::storage::bitcask_backend::open::BitcaskBackend;
use crate::storage::bitcask_backend::serialize::deserialize_row_shared;
use crate::storage::bitcask_backend::utils::get_field_names;
use crate::storage::pks_backend::Row;

#[allow(dead_code)]
impl BitcaskBackend {
    pub(crate) fn scan_range_impl(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = match key.try_into() {
                    Ok(key) => i64::from_le_bytes(key),
                    Err(_) => return false,
                };
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        let shared_fn = get_field_names(table, &self.entity_graph_arc());
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            let plain = self.open_value_bytes(value_bytes)?;
            if let Some(row) = deserialize_row_shared(&plain, &shared_fn) {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    pub(crate) fn find_range_sorted_impl(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    pub(crate) fn count_impl(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    pub(crate) fn clear_table_impl(&self, table: &str) -> PksResult<()> {
        // 获取所有 key 并逐个删除
        let pairs = self
            .engine
            .iter(table)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        for (key, _) in &pairs {
            self.engine
                .remove(table, key)
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn list_tables_impl(&self) -> PksResult<Vec<String>> {
        Ok(self.engine.namespace_names())
    }
}
