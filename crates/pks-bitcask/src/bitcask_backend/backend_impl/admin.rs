//! admin 域方法体（自 backend_impl.rs 抽壳下沉，1:1）。

use pks_common::entity::EntityDef;
use pks_common::error::{PksError, PksResult};
use crate::bitcask_backend::open::BitcaskBackend;
use crate::bitcask_backend::utils::hashmap_to_row;
use pks_common::value::CompactValue;
use pks_common::value::Row;
use pks_common::storage_backend::StorageBackend;
use pks_common::backend_utils::Transaction;
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl BitcaskBackend {

    pub(crate) fn table_generation__shell(&self, table: &str) -> u64 {
        self.table_generations
            .read()
            .get(table)
            .copied()
            .unwrap_or(0)
    }

    pub(crate) fn rename_table__shell(&self, old: &str, new: &str) -> PksResult<()> {
        // bitcask engine 层的 namespace rename（元数据操作，无数据迁移）
        self.engine.rename_namespace(old, new)?;
        // entity_graph 由 engine 层处理
        Ok(())
    }

    pub(crate) fn alter_rename_column__shell(&self, _table: &str, _old: &str, _new: &str) -> PksResult<()> {
        // bitcask 层是 L0 行缓冲，schema 由 PaxBackend 维护
        // rename column 只改 PaxTable 的 field_names，不涉及 bitcask 层
        Ok(())
    }

    pub(crate) fn alter_add_column__shell(&self, _table: &str, _field: &pks_common::entity::FieldDef) -> PksResult<()> {
        // bitcask 层是 L0 行缓冲，schema 由 PaxBackend 维护
        // add column 只改 PaxTable 的 field_names，不涉及 bitcask 层
        Ok(())
    }

    pub(crate) fn inject_entity_graph__shell(
        &self,
        entity_graph: std::sync::Arc<dashmap::DashMap<String, EntityDef>>,
    ) {
        *self.entity_graph.write() = entity_graph;
        // plan51 §5.2：换图后旧缓存全部失效（全量清空）
        self.invalidate_schema_cache();
    }

    pub(crate) fn table_has_field__shell(&self, table: &str, field: &str) -> bool {
        self.entity_graph_arc()
            .get(table)
            .is_some_and(|e| e.fields.iter().any(|f| f.name == field))
    }

    pub(crate) fn set_camal_cache__shell(
        &self,
        cache: std::sync::Arc<crate::camal_tuner::CamalParamsCache>,
    ) {
        // D3：转发给 PksEngine（及其内部 RegionManager），实例级 CAMAL 缓存
        self.engine.set_camal_cache(cache);
    }

    pub(crate) fn insert_binary_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
         system_values: std::collections::HashMap::new()};
        BitcaskBackend::insert_row_with_txn_impl(self, table, &row, txn_id)
    }

    pub(crate) fn insert_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let field_types = self.cached_field_types(table);
        let row = hashmap_to_row(key, &values, &field_names, &field_types);
        BitcaskBackend::insert_row_with_txn_impl(self, table, &row, txn_id)
    }

    pub(crate) fn insert_many_with_txn__shell(
        &self,
        table: &str,
        rows: &[(i64, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = self.cached_field_names(table);
        let field_types = self.cached_field_types(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(k, v)| (*k, hashmap_to_row(*k, v, &field_names, &field_types)))
            .collect();
        BitcaskBackend::insert_many_rows_with_txn_impl(self, table, &binary_rows, txn_id)
    }

    pub(crate) fn update_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_with_txn_impl(self, table, key, values, txn_id)
    }

    pub(crate) fn update_many_with_txn__shell(
        &self,
        table: &str,
        keys: &[i64],
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_many_with_txn_impl(self, table, keys, values, txn_id)
    }

    pub(crate) fn update_atomic_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_with_txn_impl(self, table, key, atomic_data, txn_id)
    }

    pub(crate) fn replace_many_binary__shell(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        BitcaskBackend::replace_many_binary_refs_impl(self, table, rows)
    }

    pub(crate) fn replace__shell(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.replace_with_txn(table, key, values, None)
    }

    pub(crate) fn replace_with_txn__shell(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let field_types = self.cached_field_types(table);
        let row = hashmap_to_row(key, &values, &field_names, &field_types);
        BitcaskBackend::replace_row_with_txn_impl(self, table, &row, txn_id)
    }

    pub(crate) fn replace_many__shell(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.replace_many_with_txn(table, rows, None)
    }

    pub(crate) fn replace_many_with_txn__shell(
        &self,
        table: &str,
        rows: &[(i64, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        let field_names = self.cached_field_names(table);
        let field_types = self.cached_field_types(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(k, v)| (*k, hashmap_to_row(*k, v, &field_names, &field_types)))
            .collect();
        BitcaskBackend::replace_many_rows_with_txn_impl(self, table, &binary_rows, txn_id)
    }

    pub(crate) fn delete_with_txn__shell(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        BitcaskBackend::delete_with_txn_impl(self, table, key, txn_id)
    }

    pub(crate) fn sealed_region_metas__shell(
        &self,
        table: &str,
    ) -> PksResult<Vec<pks_common::storage_backend::SealedRegionMeta>> {
        BitcaskBackend::sealed_region_metas_impl(self, table)
    }

    pub(crate) fn find_range_sorted__shell(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        BitcaskBackend::find_range_sorted_impl(self, field, low, high)
    }

    pub(crate) fn list_tables__shell(&self) -> PksResult<Vec<String>> {
        BitcaskBackend::list_tables_impl(self)
    }

    pub(crate) fn flush__shell(&self) -> PksResult<()> {
        self.engine.flush()?;
        Ok(())
    }

    pub(crate) fn apply_camal_config__shell(
        &self,
        memtable_size: usize,
        batch_count: usize,
        flush_interval_ms: u64,
    ) -> PksResult<()> {
        self.engine
            .apply_camal_config(memtable_size, batch_count, flush_interval_ms)?;
        Ok(())
    }

    pub(crate) fn set_region_size__shell(&self, bytes: u64) -> PksResult<()> {
        self.engine.set_max_region_bytes(bytes);
        Ok(())
    }

    pub(crate) fn set_gc_threshold__shell(&self, threshold: usize) -> PksResult<()> {
        self.gc_sealed_threshold
            .store(threshold, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(crate) fn set_region_size_mb__shell(&self, mb: u64) -> PksResult<()> {
        // STORAGE-016 修复：mb * 1024 * 1024 在 mb 较大时溢出 u64。
        // 用 checked_mul 防止静默回绕。
        let bytes = mb
            .checked_mul(1024)
            .and_then(|v| v.checked_mul(1024))
            .ok_or_else(|| {
                pks_common::error::PksError::ValidationError(format!(
                    "region_size_mb {} * 1024 * 1024 overflows u64",
                    mb
                ))
            })?;
        self.engine.set_max_region_bytes(bytes);
        Ok(())
    }

    pub(crate) fn set_encryption__shell(&self, enable: bool, provider_name: &str) -> PksResult<()> {
        if enable {
            let provider = crate::secure_record::provider_from_config(enable, provider_name)
                .ok_or_else(|| {
                    pks_common::error::PksError::CryptoError(format!(
                        "encryption requested (provider={provider_name}) but no crypto provider \
                         available: enable the crypto-gm feature or set provider env vars"
                    ))
                })?;
            *self.secure_provider.write() = Some(provider);
        } else {
            *self.secure_provider.write() = None;
        }
        Ok(())
    }

    pub(crate) fn set_compression__shell(&self, enable: bool) -> PksResult<()> {
        self.compression_enabled
            .store(enable, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub(crate) fn set_flush_interval_ms__shell(&self, ms: u64) -> PksResult<()> {
        self.engine.set_flush_interval_ms(ms);
        Ok(())
    }

    pub(crate) fn set_batch_buffer_kb__shell(&self, kb: u64) -> PksResult<()> {
        self.engine.set_batch_buffer_kb(kb);
        Ok(())
    }

    pub(crate) fn begin__shell(&self, txn_id: &str) -> PksResult<Transaction> {
        self.begin_impl(txn_id)
    }

    pub(crate) fn commit__shell(&self, txn_id: &str) -> PksResult<()> {
        self.commit_impl(txn_id)
    }

    pub(crate) fn rollback__shell(&self, txn_id: &str) -> PksResult<()> {
        self.rollback_impl(txn_id)
    }
}
