//! write 域方法体（自 backend_impl.rs 抽壳下沉，1:1）。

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

    pub(crate) fn insert_binary__shell(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
         system_values: std::collections::HashMap::new()};
        BitcaskBackend::insert_row_impl(self, table, &row)
    }

    pub(crate) fn insert_many_binary__shell(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        // 直接走零 clone 快路径（含 L3 自适应分批），跳过 Row/SmallVec 构造
        // rows 已经是 &[(i64, &[CompactValue])]，无需任何 clone
        BitcaskBackend::insert_many_binary_refs_impl(self, table, rows)
    }

    pub(crate) fn insert__shell(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    pub(crate) fn insert_many__shell(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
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
        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
    }

    pub(crate) fn update_binary__shell(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        BitcaskBackend::update_binary_impl(self, table, key, updates)
    }

    pub(crate) fn update__shell(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        BitcaskBackend::update_impl(self, table, key, values)
    }

    pub(crate) fn update_atomic__shell(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_impl(self, table, key, atomic_data)
    }

    pub(crate) fn replace_binary__shell(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
         system_values: std::collections::HashMap::new()};
        BitcaskBackend::replace_row_impl(self, table, &row)
    }

    pub(crate) fn delete_binary__shell(&self, table: &str, key: i64) -> PksResult<()> {
        BitcaskBackend::delete_impl(self, table, key)
    }

    pub(crate) fn delete__shell(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }
}
