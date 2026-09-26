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
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
    fn open(&self, _path: &Path) -> PksResult<()> {
        // BitcaskBackend 不走 trait open() 路径，应使用 open_path() 或 open_memory()
        Err(PksError::InvalidOperation(
            "BitcaskBackend::open() is unavailable; use BitcaskBackend::open_path() or open_memory()"
                .into(),
        ))
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        self.ensure_namespace(&entity.table_name)?;
        // Bug修复：重复 create_table 应报错，而非静默覆盖 schema。
        // 修复前用 eg.insert 直接覆盖，会导致旧数据与新 schema 不一致（数据损坏风险）。
        // F7: 改用写锁保证「存在性检查 + 插入」原子。原 read() 下两线程可并发
        // 双过 contains_key 检查后都 insert，后者静默覆盖前者 schema（TOCTOU）。
        let eg = self.entity_graph.write();
        if eg.contains_key(&entity.table_name) {
            return Err(pks_common::error::PksError::ValidationError(format!(
                "table {} already exists; create_table refuses to overwrite (drop_table first to rebuild)",
                entity.table_name
            )));
        }
        // 注册到 entity_graph（storage 层也需要维护 entity 注册表）
        eg.insert(entity.table_name.clone(), entity.clone());
        drop(eg);
        // plan51 §5.2：schema 变更，全量失效
        self.invalidate_schema_cache();

        // 🟠-22：注册完整字段名+类型列表，供 append 路径解码 V2/V3 格式更新 ZoneMap。
        // ensure_namespace 在 entity_graph.insert 之前执行，此时 schema 尚未注册，
        // 所以在这里补注册。
        if let Ok(ns_id) = self.engine.namespace_id(&entity.table_name) {
            let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
            let field_types: Vec<pks_common::entity::FieldType> =
                entity.fields.iter().map(|f| f.field_type.clone()).collect();
            self.engine
                .regions
                .register_ns_schema(ns_id, field_names, field_types);
        }

        Ok(())
    }

    fn drop_table(&self, table: &str) -> PksResult<()> {
        // F2: 物理删除该 namespace 的全部 key（逐个打 Remove tombstone）。
        // 修复前只删 entity_graph + record_cache，物理数据残留 —— 更糟的是 compact()
        // 会把残留表的 Insert 记录重新写回（ns 未注销 → latest 保留），空间永不回收。
        // tombstone 后：下次 compact() 构造 latest 时 Remove 胜出 → 这些 key 被丢弃 →
        // 物理回收；Remove 记录持久且 reopen 时重放，故重启安全。
        //
        // 只取 live_keys 的 key 快照（不读 value），避免大表 drop 时把全部 value 读进内存。
        // namespace 不存在（表未在 engine 注册）时记 warn 后跳过。
        match self.engine.get_ns_runtime(table) {
            Ok(ns) => {
                let keys: Vec<Vec<u8>> = ns.live_keys.collect_all();
                // B49：DROP 把全部 key 登记进 deleted_keys——跨 DROP 的迟到
                // update（如 uid backfill 在 tokio 池中挂起后恢复）会被
                // update 路径的 Layer 5 tombstone 兜底拦截，不再把旧行
                // 写进重建后的同名表（幽灵行，SLT index/delete 万行实锤）。
                // bitcask 幽灵链完整版见 docs/audit/BATCH-49.md。
                {
                    let mut dk = self.deleted_keys.write();
                    let set = dk.entry(table.to_string()).or_default();
                    for key in &keys {
                        if key.len() == 8 {
                            let mut arr = [0u8; 8];
                            arr.copy_from_slice(key);
                            set.insert(i64::from_le_bytes(arr));
                        }
                    }
                }
                for key in keys {
                    if let Err(e) = self.engine.remove(table, &key) {
                        tracing::warn!(
                            table = %table,
                            error = %e,
                            "F2: drop_table failed to delete one key, continuing to clean the rest"
                        );
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    table = %table,
                    error = %e,
                    "F2: drop_table failed to resolve namespace (unregistered?), skipping physical deletion"
                );
            }
        }
        // 清理 entity_graph 注册（Plan 4 核心：删除实例级 schema 记录）
        self.entity_graph.read().remove(table);
        // 清理行缓存，防止已删除表的残留查询
        self.record_cache.write().remove(table);
        // plan51 §5.2：schema 变更，全量失效
        self.invalidate_schema_cache();
        Ok(())
    }

    fn rename_table(&self, old: &str, new: &str) -> PksResult<()> {
        // bitcask engine 层的 namespace rename（元数据操作，无数据迁移）
        self.engine.rename_namespace(old, new)?;
        // entity_graph 由 engine 层处理
        Ok(())
    }

    fn alter_rename_column(&self, _table: &str, _old: &str, _new: &str) -> PksResult<()> {
        // bitcask 层是 L0 行缓冲，schema 由 PaxBackend 维护
        // rename column 只改 PaxTable 的 field_names，不涉及 bitcask 层
        Ok(())
    }

    fn alter_add_column(&self, _table: &str, _field: &pks_common::entity::FieldDef) -> PksResult<()> {
        // bitcask 层是 L0 行缓冲，schema 由 PaxBackend 维护
        // add column 只改 PaxTable 的 field_names，不涉及 bitcask 层
        Ok(())
    }

    /// P4.R1：接收 PksDb 创建的 entity_graph Arc，替换自身空 DashMap。
    ///
    /// 使 storage 层的 schema 查询（get_field_names/deserialize_row_with_graph）
    /// 能看到 create_table 写入的实体定义，修复 entity_graph 不同步问题。
    fn inject_entity_graph(
        &self,
        entity_graph: std::sync::Arc<dashmap::DashMap<String, EntityDef>>,
    ) {
        *self.entity_graph.write() = entity_graph;
        // plan51 §5.2：换图后旧缓存全部失效（全量清空）
        self.invalidate_schema_cache();
    }

    /// 归属章/RLS 判定：查实例级 entity_graph（注入后与 PksDb 同一份）。
    fn table_has_field(&self, table: &str, field: &str) -> bool {
        self.entity_graph_arc()
            .get(table)
            .is_some_and(|e| e.fields.iter().any(|f| f.name == field))
    }

    fn set_camal_cache(
        &self,
        cache: std::sync::Arc<crate::camal_tuner::CamalParamsCache>,
    ) {
        // D3：转发给 PksEngine（及其内部 RegionManager），实例级 CAMAL 缓存
        self.engine.set_camal_cache(cache);
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
        };
        BitcaskBackend::insert_row_impl(self, table, &row)
    }

    fn insert_binary_with_txn(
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
        };
        BitcaskBackend::insert_row_with_txn_impl(self, table, &row, txn_id)
    }

    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        // 直接走零 clone 快路径（含 L3 自适应分批），跳过 Row/SmallVec 构造
        // rows 已经是 &[(i64, &[CompactValue])]，无需任何 clone
        BitcaskBackend::insert_many_binary_refs_impl(self, table, rows)
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    fn insert_with_txn(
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

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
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

    /// K9：批量带事务归属写入，走真正的批量 journal 路径（替代 executor 逐条调用）
    fn insert_many_with_txn(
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

    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        BitcaskBackend::get_raw_impl(self, table, key)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        BitcaskBackend::get_impl(self, table, key)
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        BitcaskBackend::update_binary_impl(self, table, key, updates)
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        BitcaskBackend::update_impl(self, table, key, values)
    }

    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_with_txn_impl(self, table, key, values, txn_id)
    }

    fn update_many_with_txn(
        &self,
        table: &str,
        keys: &[i64],
        values: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_many_with_txn_impl(self, table, keys, values, txn_id)
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_impl(self, table, key, atomic_data)
    }

    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
        txn_id: Option<&str>,
    ) -> PksResult<()> {
        BitcaskBackend::update_atomic_with_txn_impl(self, table, key, atomic_data, txn_id)
    }

    fn replace_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = self.cached_field_names(table);
        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
        };
        BitcaskBackend::replace_row_impl(self, table, &row)
    }

    fn replace_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        BitcaskBackend::replace_many_binary_refs_impl(self, table, rows)
    }

    fn replace(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.replace_with_txn(table, key, values, None)
    }

    fn replace_with_txn(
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

    fn replace_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.replace_many_with_txn(table, rows, None)
    }

    fn replace_many_with_txn(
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

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        BitcaskBackend::delete_impl(self, table, key)
    }

    fn delete(&self, table: &str, key: i64) -> PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    fn delete_with_txn(&self, table: &str, key: i64, txn_id: Option<&str>) -> PksResult<()> {
        BitcaskBackend::delete_with_txn_impl(self, table, key, txn_id)
    }

    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        BitcaskBackend::scan_raw_impl(self, table)
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_impl(self, table)
    }

    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_projected_impl(self, table, fields)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_filtered_hashmap_impl(self, table, filters)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_range_impl(self, table, start, end)
    }

    /// 🟠-23：返回指定表的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）
    fn sealed_region_metas(
        &self,
        table: &str,
    ) -> PksResult<Vec<pks_common::storage_backend::SealedRegionMeta>> {
        BitcaskBackend::sealed_region_metas_impl(self, table)
    }

    /// 🟠-23：在候选 Region 集合上执行过滤扫描（区域裁剪版 scan_filtered）
    fn scan_filtered_in_regions(
        &self,
        table: &str,
        filters: &HashMap<String, Value>,
        candidate_region_ids: &[u32],
    ) -> PksResult<Vec<Row>> {
        BitcaskBackend::scan_filtered_in_regions_impl(self, table, filters, candidate_region_ids)
    }

    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        BitcaskBackend::find_range_sorted_impl(self, field, low, high)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        BitcaskBackend::count_impl(self, table)
    }

    fn list_tables(&self) -> PksResult<Vec<String>> {
        BitcaskBackend::list_tables_impl(self)
    }

    fn flush(&self) -> PksResult<()> {
        self.engine.flush()?;
        Ok(())
    }

    fn apply_camal_config(
        &self,
        memtable_size: usize,
        batch_count: usize,
        flush_interval_ms: u64,
    ) -> PksResult<()> {
        self.engine
            .apply_camal_config(memtable_size, batch_count, flush_interval_ms)?;
        Ok(())
    }

    fn set_region_size(&self, bytes: u64) -> PksResult<()> {
        self.engine.set_max_region_bytes(bytes);
        Ok(())
    }

    fn set_gc_threshold(&self, threshold: usize) -> PksResult<()> {
        self.gc_sealed_threshold
            .store(threshold, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn set_region_size_mb(&self, mb: u64) -> PksResult<()> {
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

    /// 🟠-24：热切换加密开关——从配置创建 provider 并替换 secure_provider。
    ///
    /// fail-closed：`enable=true` 但 provider 创建失败（crypto-gm 未编译 /
    /// provider 环境变量缺失）时返回 Err 且**不动现有 provider**——此前恒
    /// Ok(()) 静默落 None，用户请求加密实际明文落盘（get_encryption_enabled
    /// 回读 false 的 roundtrip 断裂，2026-09-19 定性）。enable=false 保持
    /// 无条件 Ok + 清空（关闭无害，旧密文仍可经 open_record 读取）。
    fn set_encryption(&self, enable: bool, provider_name: &str) -> PksResult<()> {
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

    /// 🟠-24：读取加密是否启用（secure_provider 是否存在）
    fn get_encryption_enabled(&self) -> bool {
        self.secure_provider.read().is_some()
    }

    /// 🟠-24：读取加密 provider 名称（从环境变量，与 provider_from_config 一致）
    fn get_crypto_provider(&self) -> String {
        std::env::var("PKSDB_CRYPTO_PROVIDER").unwrap_or_else(|_| "gmcrypto".to_string())
    }

    /// 热切换 LZ4 压缩开关
    fn set_compression(&self, enable: bool) -> PksResult<()> {
        self.compression_enabled
            .store(enable, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn get_compression_enabled(&self) -> bool {
        self.compression_enabled
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn set_flush_interval_ms(&self, ms: u64) -> PksResult<()> {
        self.engine.set_flush_interval_ms(ms);
        Ok(())
    }

    fn set_batch_buffer_kb(&self, kb: u64) -> PksResult<()> {
        self.engine.set_batch_buffer_kb(kb);
        Ok(())
    }

    fn get_region_size_mb(&self) -> u64 {
        self.engine.max_region_bytes() / (1024 * 1024)
    }

    fn get_flush_interval_ms(&self) -> u64 {
        self.engine.flush_interval_ms()
    }

    fn get_gc_threshold(&self) -> usize {
        self.gc_sealed_threshold
            .load(std::sync::atomic::Ordering::Acquire)
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        self.begin_impl(txn_id)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        self.commit_impl(txn_id)
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        self.rollback_impl(txn_id)
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R3 全量批（plan41-coverage-closure，2026-09-17）：trait 转发层的独立行为面
// ——建表幂等拒 / drop 清理 / 配置 setter 族 / 溢出防护 / 加密开关 / 空批 Ok。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod backend_impl_deep_tests {
    use super::*;
    use pks_common::entity::FieldDef;
    use pks_common::storage_backend::StorageBackend as _;

    fn backend() -> BitcaskBackend {
        BitcaskBackend::open_memory().unwrap()
    }

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: pks_common::entity::FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: pks_common::entity::FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn trait_open_unavailable_with_guidance() {
        let b = backend();
        let err = b.open(Path::new("/tmp/x")).expect_err("trait open 拒绝");
        let msg = format!("{err}");
        assert!(msg.contains("open_path"), "错误指引用真实 API：{msg}");
    }

    #[test]
    fn create_table_registers_and_lists() {
        let b = backend();
        b.create_table(&entity("t1")).unwrap();
        let tables = b.list_tables().unwrap();
        assert!(tables.contains(&"t1".to_string()));
        assert!(!tables.contains(&"nope".to_string()));
    }

    #[test]
    fn create_table_duplicate_rejected_no_silent_overwrite() {
        // Bug 修复回归锚：重复 create_table 报错（防旧数据与新 schema 不一致）
        let b = backend();
        b.create_table(&entity("dup")).unwrap();
        let err = b.create_table(&entity("dup")).expect_err("重复建表拒");
        assert!(format!("{err}").contains("already exists"));
    }

    #[test]
    fn drop_table_unregisters_and_cleans() {
        let b = backend();
        b.create_table(&entity("gone")).unwrap();
        b.insert_binary("gone", 1, &[CompactValue::I64(1), CompactValue::I64(5)]).unwrap();
        assert!(b.table_has_field("gone", "v"));
        b.drop_table("gone").unwrap();
        // 语义实锤（2026-09-17 R3）：drop_table 清 entity_graph + record_cache +
        // 数据 tombstone，但【不清 engine namespace】——list_tables（engine 视角）
        // 仍列表名。双源不一致登记挂账（注销 ns 影响 tombstone 持久化语义，归
        // storage 域裁决）；schema 查询视角的清理是确定契约。
        assert!(
            !b.table_has_field("gone", "v"),
            "schema 查询随 drop 失效（entity_graph 清理）"
        );
    }

    #[test]
    fn table_has_field_semantics() {
        let b = backend();
        b.create_table(&entity("hf")).unwrap();
        assert!(b.table_has_field("hf", "id"));
        assert!(b.table_has_field("hf", "v"));
        assert!(!b.table_has_field("hf", "ghost"), "未知字段 false");
        assert!(!b.table_has_field("no_table", "id"), "未知表 false");
    }

    #[test]
    fn insert_many_empty_ok() {
        let b = backend();
        b.create_table(&entity("ie")).unwrap();
        b.insert_many("ie", &[]).unwrap();
        b.insert_many_binary("ie", &[]).unwrap();
        b.insert_many_with_txn("ie", &[], None).unwrap();
        assert_eq!(b.count("ie").unwrap(), 0);
    }

    #[test]
    fn region_size_mb_roundtrip_and_overflow_guard() {
        // STORAGE-016：mb*1024*1024 溢出防护
        let b = backend();
        b.set_region_size_mb(64).unwrap();
        assert_eq!(b.get_region_size_mb(), 64);
        let big = u64::MAX;
        let err = b.set_region_size_mb(big).expect_err("溢出拒绝");
        assert!(format!("{err}").contains("overflows"), "{err}");
    }

    #[test]
    fn config_setters_roundtrip() {
        let b = backend();
        b.set_gc_threshold(500).unwrap();
        assert_eq!(b.get_gc_threshold(), 500);
        b.set_flush_interval_ms(250).unwrap();
        assert_eq!(b.get_flush_interval_ms(), 250);
        b.set_compression(false).unwrap();
        assert!(!b.get_compression_enabled());
        b.set_compression(true).unwrap();
        assert!(b.get_compression_enabled());
        b.set_batch_buffer_kb(128).unwrap();
    }

    #[test]
    fn encryption_toggle_off_disables() {
        let b = backend();
        // 默认无 provider
        let before = b.get_encryption_enabled();
        // 显式关闭：provider 置 None
        b.set_encryption(false, "none").unwrap();
        assert!(!b.get_encryption_enabled(), "enable=false → 无 provider");
        let _ = before; // 默认值不锁（依赖环境变量）
    }

    #[test]
    fn txn_lifecycle_via_trait() {
        let b = backend();
        b.create_table(&entity("tx")).unwrap();
        let txn = b.begin("txn-r3-1").unwrap();
        assert_eq!(txn.txn_id, "txn-r3-1");
        b.insert_with_txn(
            "tx",
            1,
            HashMap::from([("id".to_string(), serde_json::json!(1)), ("v".to_string(), serde_json::json!(10))]),
            Some("txn-r3-1"),
        )
        .unwrap();
        // 语义实锤：storage 层无 MVCC——insert_with_txn 即时可见（隔离在
        // executor 层，storage txn 的价值 = undo journal 支持 rollback 还原）
        let visible = b.get("tx", 1).unwrap();
        assert!(visible.is_some(), "写入即时可见（无 MVCC）");
        // rollback 路径：undo journal 还原（幻影行删除契约）
        b.rollback("txn-r3-1").unwrap();
        let rolled_back = b.get("tx", 1).unwrap();
        assert!(rolled_back.is_none(), "rollback 撤销 insert（undo 契约）");
        // 对照：commit 路径不撤销
        b.begin("txn-r3-2").unwrap();
        b.insert_with_txn(
            "tx",
            2,
            HashMap::from([("id".to_string(), serde_json::json!(2)), ("v".to_string(), serde_json::json!(20))]),
            Some("txn-r3-2"),
        )
        .unwrap();
        b.commit("txn-r3-2").unwrap();
        assert!(b.get("tx", 2).unwrap().is_some(), "commit 后行存活");
    }

    // ==================== set_encryption fail-closed 契约（2026-09-19） ====================
    //
    // 修复回归锚：此前 enable=true + provider 创建失败时恒 Ok(()) 静默落 None，
    // 用户请求加密实际明文落盘（export 回读 false 的 roundtrip 断裂）。现契约：
    // - enable=true 且 provider 不可得 → Err(CryptoError)，现有 provider 不动
    // - enable=true 且 provider 可得（crypto-gm 面 + env 就绪）→ Ok + 生效
    // - enable=false → 无条件 Ok + 清空（关闭无害）

    #[test]
    fn encryption_enable_unavailable_fails_closed() {
        let b = backend();
        // 非 crypto-gm 编译面：任何 provider 名都不可得 → 必须显式 Err
        #[cfg(not(feature = "crypto-gm"))]
        {
            let err = b
                .set_encryption(true, "internal")
                .expect_err("非 crypto-gm 面 enable=true 必须拒绝");
            assert!(
                format!("{err}").contains("no crypto provider"),
                "错误消息应指明 provider 不可得：{err}"
            );
            assert!(!b.get_encryption_enabled(), "拒绝后不得有 provider");
        }
        // crypto-gm 编译面：provider 名存在但 env 未配（InternalProvider::from_env
        // 读 PKSDB_TEST_KEY 之类 env）→ 同样 fail-closed。env 命名以 from_env 实现为准，
        // 用未配置的 env 语境断言；若测试环境恰好配了 env，则该面退化为 Ok 断言
        //（双口径都不允许 panic/静默 None+Ok 组合）。
        #[cfg(feature = "crypto-gm")]
        {
            let r = b.set_encryption(true, "internal");
            match r {
                Ok(()) => assert!(b.get_encryption_enabled(), "Ok 路径必须真生效"),
                Err(e) => assert!(
                    format!("{e}").contains("no crypto provider"),
                    "Err 路径消息指明根因：{e}"
                ),
            }
        }
    }

    #[test]
    fn encryption_enable_failure_preserves_existing_provider() {
        let b = backend();
        // crypto-gm 面：先真开一个 provider（test 通道）再请求一个必然失败的
        // enable——现有 provider 必须保持（热切换失败不降级正在保护的会话）。
        #[cfg(feature = "crypto-gm")]
        {
            let key = [7u8; 16];
            if let Ok(p) = crate::secure_record::provider_for_test(key) {
                *b.secure_provider.write() = Some(p);
                assert!(b.get_encryption_enabled());
                // unknown provider 名经 GmCryptoProvider::from_env——env 缺失
                // 时 None → Err；即使 from_env 意外成功也不得清掉旧 provider
                let _ = b.set_encryption(true, "no_such_provider_x");
                assert!(
                    b.get_encryption_enabled(),
                    "失败的 enable 不得清掉现有 provider"
                );
            }
        }
        // 非 crypto-gm 面无 provider 概念，本测试退化为占位（语义由上一测试锁）
        #[cfg(not(feature = "crypto-gm"))]
        {
            assert!(!b.get_encryption_enabled());
        }
    }
}
