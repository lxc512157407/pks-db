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

impl StorageBackend for BitcaskBackend {
    /// B49 架构级：表代际——DROP 递增（drop_table 内）。CREATE 不动
    /// （bitcask 的 DROP/重建对同 key 旧行的危害来自 DROP，CREATE 复位
    /// 会让"DROP+CREATE 净变化=0"失去信号，故只增不减）。
    fn table_generation(&self, table: &str) -> u64 {
        self.table_generation__shell(table)
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self.as_any__shell()
    }

    fn open(&self, _path: &Path) -> PksResult<()> {
        self.open__shell(_path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        self.create_table__shell(entity)
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        self.drop_table__shell(table)
    }

    fn rename_table(&self, old: &str, new: &str) -> PksResult<()> {
        self.rename_table__shell(old, new)
    }

    fn alter_rename_column(&self, _table: &str, _old: &str, _new: &str) -> PksResult<()> {
        self.alter_rename_column__shell(_table, _old, _new)
    }

    fn alter_add_column(&self, _table: &str, _field: &pks_common::entity::FieldDef) -> PksResult<()> {
        self.alter_add_column__shell(_table, _field)
    }

    /// P4.R1：接收 PksDb 创建的 entity_graph Arc，替换自身空 DashMap。
    ///
    /// 使 storage 层的 schema 查询（get_field_names/deserialize_row_with_graph）
    /// 能看到 create_table 写入的实体定义，修复 entity_graph 不同步问题。
    fn inject_entity_graph(
        &self,
        entity_graph: std::sync::Arc<dashmap::DashMap<String, EntityDef>>,
    ) {
        self.inject_entity_graph__shell(entity_graph)
    }

    /// 归属章/RLS 判定：查实例级 entity_graph（注入后与 PksDb 同一份）。
    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.table_has_field__shell(table, field)
    }

    fn set_camal_cache(
        &self,
        cache: std::sync::Arc<crate::camal_tuner::CamalParamsCache>,
    ) {
        self.set_camal_cache__shell(cache)
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.insert_binary__shell(table, key, values)
    }

    fn insert_binary_with_txn(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.insert_binary_with_txn__shell(table, key, values, txn_id)
    }

    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.insert_many_binary__shell(table, rows)
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.insert__shell(table, key, values)
    }

    fn insert_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.insert_with_txn__shell(table, key, values, txn_id)
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.insert_many__shell(table, rows)
    }

    /// K9：批量带事务归属写入，走真正的批量 journal 路径（替代 executor 逐条调用）
    fn insert_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.insert_many_with_txn__shell(table, rows, txn_id)
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        self.get_raw__shell(table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        self.get__shell(table, key)
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.update_binary__shell(table, key, updates)
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.update__shell(table, key, values)
    }

    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.update_with_txn__shell(table, key, values, txn_id)
    }

    fn update_many_with_txn(
        &self,
        table: &str,
        keys: &[i64],
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.update_many_with_txn__shell(table, keys, values, txn_id)
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.update_atomic__shell(table, key, atomic_data)
    }

    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.update_atomic_with_txn__shell(table, key, atomic_data, txn_id)
    }

    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.replace_binary__shell(table, key, values)
    }

    fn replace_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.replace_many_binary__shell(table, rows)
    }

    fn replace(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.replace__shell(table, key, values)
    }

    fn replace_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.replace_with_txn__shell(table, key, values, txn_id)
    }

    fn replace_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.replace_many__shell(table, rows)
    }

    fn replace_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, HashMap<String, Value>)],
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.replace_many_with_txn__shell(table, rows, txn_id)
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary__shell(table, key)
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete__shell(table, key)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        self.delete_with_txn__shell(table, key, txn_id)
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.scan_raw__shell(table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.scan__shell(table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.scan_projected__shell(table, fields)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.scan_filtered__shell(table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.scan_range__shell(table, start, end)
    }

    /// 🟠-23：返回指定表的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）
    fn sealed_region_metas(
        &self,
        table: &str,
    ) -> PksResult<Vec<pks_common::storage_backend::SealedRegionMeta>> {
        self.sealed_region_metas__shell(table)
    }

    /// 🟠-23：在候选 Region 集合上执行过滤扫描（区域裁剪版 scan_filtered）
    fn scan_filtered_in_regions(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        candidate_region_ids: &[u32],
    ) -> PksResult<Vec<Row>> {
        self.scan_filtered_in_regions__shell(table, filters, candidate_region_ids)
    }

    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.find_range_sorted__shell(field, low, high)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.count__shell(table)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        self.list_tables__shell()
    }

    fn flush(&self) -> PksResult<()> {
        self.flush__shell()
    }

    fn apply_camal_config(
        &self,
        memtable_size: usize,
        batch_count: usize,
        flush_interval_ms: u64,
    ) -> PksResult<()> {
        self.apply_camal_config__shell(memtable_size, batch_count, flush_interval_ms)
    }

    fn set_region_size(&self, bytes: u64) -> PksResult<()> {
        self.set_region_size__shell(bytes)
    }

    fn set_gc_threshold(&self, threshold: usize) -> PksResult<()> {
        self.set_gc_threshold__shell(threshold)
    }

    fn set_region_size_mb(&self, mb: u64) -> PksResult<()> {
        self.set_region_size_mb__shell(mb)
    }

    /// 🟠-24：热切换加密开关——从配置创建 provider 并替换 secure_provider。
    ///
    /// fail-closed：`enable=true` 但 provider 创建失败（crypto-gm 未编译 /
    /// provider 环境变量缺失）时返回 Err 且**不动现有 provider**——此前恒
    /// Ok(()) 静默落 None，用户请求加密实际明文落盘（get_encryption_enabled
    /// 回读 false 的 roundtrip 断裂，2026-09-19 定性）。enable=false 保持
    /// 无条件 Ok + 清空（关闭无害，旧密文仍可经 open_record 读取）。
    fn set_encryption(&self, enable: bool, provider_name: &str) -> PksResult<()> {
        self.set_encryption__shell(enable, provider_name)
    }

    /// 🟠-24：读取加密是否启用（secure_provider 是否存在）
    fn get_encryption_enabled(&self) -> bool {
        self.get_encryption_enabled__shell()
    }

    /// 🟠-24：读取加密 provider 名称（从环境变量，与 provider_from_config 一致）
    fn get_crypto_provider(&self) -> String {
        self.get_crypto_provider__shell()
    }

    /// 热切换 LZ4 压缩开关
    fn set_compression(&self, enable: bool) -> PksResult<()> {
        self.set_compression__shell(enable)
    }

    fn get_compression_enabled(&self) -> bool {
        self.get_compression_enabled__shell()
    }

    fn set_flush_interval_ms(&self, ms: u64) -> PksResult<()> {
        self.set_flush_interval_ms__shell(ms)
    }

    fn set_batch_buffer_kb(&self, kb: u64) -> PksResult<()> {
        self.set_batch_buffer_kb__shell(kb)
    }

    fn get_region_size_mb(&self) -> u64 {
        self.get_region_size_mb__shell()
    }

    fn get_flush_interval_ms(&self) -> u64 {
        self.get_flush_interval_ms__shell()
    }

    fn get_gc_threshold(&self) -> usize {
        self.get_gc_threshold__shell()
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        self.begin__shell(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.commit__shell(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.rollback__shell(txn_id)
    }
}

mod admin;
mod ddl;
mod write;
mod read;

