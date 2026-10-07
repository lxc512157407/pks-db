//! StorageBackend trait 实现
//!
//! 将 PaxBackend 的 StorageBackend trait 实现从 mod.rs 拆分出来，
//! 以满足单文件不超过 300 行的架构约束。
//! 辅助函数和部分方法体已拆至 backend_helpers.rs。

use super::backend_helpers::{apply_atomic_column_update, compact_values_to_map};
use super::*;
use pks_common::backend_utils::Transaction;
use pks_common::entity::EntityDef;
use pks_common::error::PksError;
use pks_common::storage_backend::StorageBackend;
use pks_common::value::{CompactValue, Row};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

impl StorageBackend for PaxBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self.as_any__shell()
    }

    fn open(&self, path: &Path) -> PksResult<()> {
        self.open__shell(path)
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        self.create_table__shell(entity)
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        self.drop_table__shell(table)
    }

    /// 表改名（Plan52 RENAME TABLE）：物理文件 rename + 内存键迁移 +
    /// bitcask namespace 改名（元数据操作，零数据迁移）。
    fn rename_table(&self, old: &str, new: &str) -> PksResult<()> {
        self.rename_table__shell(old, new)
    }

    /// 列重命名（Plan52 RENAME COLUMN）：表级 Mutex 内改 PaxTable 元数据。
    fn alter_rename_column(&self, table: &str, old: &str, new: &str) -> PksResult<()> {
        self.alter_rename_column__shell(table, old, new)
    }

    /// 尾追加列（Plan52 ADD COLUMN）：表级 Mutex 内改 PaxTable 元数据。
    fn alter_add_column(&self, table: &str, field: &pks_common::entity::FieldDef) -> PksResult<()> {
        self.alter_add_column__shell(table, field)
    }

    /// 摘列（ALTER TABLE DROP COLUMN）：表级 Mutex 内做 PaxTable 物理列移除
    /// （列存：删掉该位置的列数组 + 写缓冲区位置槽），零行重写。
    fn alter_drop_column(&self, table: &str, column: &str) -> PksResult<()> {
        self.alter_drop_column__shell(table, column)
    }

    /// P4.R1：接收 PksDb 创建的 entity_graph Arc，替换自身空 DashMap。
    ///
    /// 使 storage 层的 schema 查询（compact_values_to_map / WAL 重放建表）
    /// 能看到 create_table 写入的实体定义，修复 entity_graph 不同步问题。
    fn inject_entity_graph(&self, entity_graph: Arc<dashmap::DashMap<String, EntityDef>>) {
        self.inject_entity_graph__shell(entity_graph)
    }

    /// 归属章/RLS 判定：查实例级 entity_graph（注入后与 PksDb 同一份）。
    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.table_has_field__shell(table, field)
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

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.insert_binary__shell(table, key, values)
    }

    /// 无主键表 key 批量分配（PaxBackend 覆盖版）：per-table 单调高水位。
    ///
    /// 表首次分配时 scan 对齐既有 max(key)（此后不再扫）；分配 O(1)
    /// fetch_add。与 trait 默认实现（每批全表 scan）的差异见 trait 文档。
    fn next_nopk_keys(&self, table: &str, n: u64) -> PksResult<std::ops::Range<u64>> {
        self.next_nopk_keys__shell(table, n)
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

    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.replace_binary__shell(table, key, values)
    }

    /// 批量二进制写入——P0 阈值分流：
    /// - 大批量 (≥8192 行) 且无活跃事务：直接构建列存 PaxBlock 并 register，跳过 bitcask 全链路
    /// - 小批量或有活跃事务：走 bitcask 行存热区（低延迟点查友好 + 事务安全）
    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.insert_many_binary__shell(table, rows)
    }

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        self.get_raw__shell(table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        self.get__shell(table, key)
    }

    fn get_projected(
        &self,
        table: &str,
        key: i64,
        projection: &[String],
    ) -> PksResult<Option<Arc<Row>>> {
        self.get_projected__shell(table, key, projection)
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
        values: HashMap<String, serde_json::Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        self.update_with_txn__shell(table, key, values, txn_id)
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

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_binary__shell(table, key)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        self.delete_with_txn__shell(table, key, txn_id)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        self.scan__shell(table)
    }

    /// P0 列直出：pax 列块直接输出 ColumnarChunk（零行组装），bitcask 热区行
    /// （少量）转列追加为尾块。去重语义与 scan() 一致：热区同 key 覆盖 pax。
    fn scan_columns(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        self.scan_columns__shell(table, fields)
    }

    /// plan30：带块级剪枝提示的列直出。pax 块按 zone map × hint 交空跳块（
    /// `PaxTable::scan_columns_pruned`），热区尾块无 zone map 恒全量——正确性
    /// 由 DataFusion FilterExec 兜底，hints 仅减少 gather 数据量。
    fn scan_columns_pruned(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        self.scan_columns_pruned__shell(table, fields, hints)
    }

    /// plan32 W2.5：仅键扫描——空投影（count(*) 等无列聚合）不需要任何数据列。
    /// pax 侧零列接触（`PaxTable::scan_keys_pruned`：存活键 + zone map 剪枝）；
    /// 热区行存本就少量，仍走行路径取键（覆盖语义：热区 key 先剔除 pax 旧行）。
    fn scan_keys_pruned(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<Vec<pks_common::storage_backend::ColumnarChunk>> {
        self.scan_keys_pruned__shell(table, hints)
    }

    /// plan36 S2：流式列扫描。lazy 表按需解压磁盘块逐块产出（chunk 即弃，
    /// 内存界 = 在飞块）；eager 表走默认实现（Vec 打包）。
    ///
    /// 惰性块刚解压：无删除标记、pending 空、无热区覆盖——delta/stable 合并
    /// 语义退化为「stable 键集 ∖ delta 键集」判定（键集从 idx 区间推，不触块）。
    /// plan37：本方法由 [`LazyChunkStream`](crate::pax_backend::pax_lazy_stream::LazyChunkStream)
    /// 支撑（适配器串行消费），无锁并行消费走 [`Self::lazy_chunk_stream`]。
    fn scan_columns_iter(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, pks_common::storage_backend::RangeHint>,
    ) -> PksResult<(
        Box<dyn Iterator<Item = PksResult<pks_common::storage_backend::ColumnarChunk>> + Send>,
        usize,
    )> {
        self.scan_columns_iter__shell(table, fields, hints)
    }

    /// plan36 S2：lazy 表标记（provider 据此走流式 plan）。
    fn has_lazy_scan(&self, table: &str) -> bool {
        self.has_lazy_scan__shell(table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        self.scan_projected__shell(table, fields)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        self.scan_filtered__shell(table, filters)
    }

    fn scan_filtered_projected(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        fields: &[String],
    ) -> PksResult<Vec<Row>> {
        self.scan_filtered_projected__shell(table, filters, fields)
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.scan_raw__shell(table)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        self.scan_range__shell(table, start, end)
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

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        self.begin__shell(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.commit__shell(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.rollback__shell(txn_id)
    }

    /// PITR：回放本地 WAL 到 `as_of_lsn`（含），返回 `table` 在该 LSN 时刻的状态。
    ///
    /// 语义（AS OF）：遍历 WAL 中 `entry.lsn <= as_of_lsn` 的记录，按 table 过滤，
    /// 按 Insert/Update/Delete 重建内存状态。WAL 未启用或文件不存在时返回 Err。
    ///
    /// 注：此方法在 PaxBackend 自己的抽象边界内读自己的 WAL，不暴露 WAL 格式给查询层。
    fn pitr_scan_as_of(&self, table: &str, as_of_lsn: u64) -> PksResult<Vec<Row>> {
        self.pitr_scan_as_of__shell(table, as_of_lsn)
    }

    fn set_region_size_mb(&self, mb: u64) -> PksResult<()> {
        self.set_region_size_mb__shell(mb)
    }

    fn get_region_size_mb(&self) -> u64 {
        self.get_region_size_mb__shell()
    }

    fn set_flush_interval_ms(&self, ms: u64) -> PksResult<()> {
        self.set_flush_interval_ms__shell(ms)
    }

    fn get_flush_interval_ms(&self) -> u64 {
        self.get_flush_interval_ms__shell()
    }

    fn set_gc_threshold(&self, threshold: usize) -> PksResult<()> {
        self.set_gc_threshold__shell(threshold)
    }

    fn get_gc_threshold(&self) -> usize {
        self.get_gc_threshold__shell()
    }

    fn set_encryption(&self, enable: bool, provider_name: &str) -> PksResult<()> {
        self.set_encryption__shell(enable, provider_name)
    }

    fn get_encryption_enabled(&self) -> bool {
        self.get_encryption_enabled__shell()
    }

    fn get_crypto_provider(&self) -> String {
        self.get_crypto_provider__shell()
    }

    fn set_compression(&self, enable: bool) -> PksResult<()> {
        self.set_compression__shell(enable)
    }

    fn get_compression_enabled(&self) -> bool {
        self.get_compression_enabled__shell()
    }
}

mod admin;
mod ddl;
mod hot;
mod read;
mod write;

#[cfg(test)]
mod lazy_route_positive_tests;
#[cfg(test)]
mod lazy_stream_route_tests;
