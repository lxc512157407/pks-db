//! read 域方法体（自 backend_impl.rs 抽壳下沉，1:1）。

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

    pub(crate) fn get_raw__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        BitcaskBackend::get_raw_impl(self, table, key)
    }

    pub(crate) fn get__shell(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        BitcaskBackend::get_impl(self, table, key)
    }

    pub(crate) fn scan_raw__shell(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        BitcaskBackend::scan_raw_impl(self, table)
    }

    pub(crate) fn scan__shell(&self, table: &str) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_impl(self, table)
    }

    pub(crate) fn scan_projected__shell(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_projected_impl(self, table, fields)
    }

    pub(crate) fn scan_filtered__shell(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_filtered_hashmap_impl(self, table, filters)
    }

    pub(crate) fn scan_range__shell(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_range_impl(self, table, start, end)
    }

    pub(crate) fn scan_filtered_in_regions__shell(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        candidate_region_ids: &[u32],
    ) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_filtered_in_regions_impl(self, table, filters, candidate_region_ids)
    }

    pub(crate) fn count__shell(&self, table: &str) -> PksResult<u64> {
        BitcaskBackend::count_impl(self, table)
    }

    pub(crate) fn get_encryption_enabled__shell(&self) -> bool {
        self.secure_provider.read().is_some()
    }

    pub(crate) fn get_crypto_provider__shell(&self) -> String {
        std::env::var("PKSDB_CRYPTO_PROVIDER").unwrap_or_else(|_| "gmcrypto".to_string())
    }

    pub(crate) fn get_compression_enabled__shell(&self) -> bool {
        self.compression_enabled
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub(crate) fn get_region_size_mb__shell(&self) -> u64 {
        self.engine.max_region_bytes() / (1024 * 1024)
    }

    pub(crate) fn get_flush_interval_ms__shell(&self) -> u64 {
        self.engine.flush_interval_ms()
    }

    pub(crate) fn get_gc_threshold__shell(&self) -> usize {
        self.gc_sealed_threshold
            .load(std::sync::atomic::Ordering::Acquire)
    }
}
