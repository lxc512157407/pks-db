//! ddl 域方法体（自 backend_impl.rs 抽壳下沉，1:1）。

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

    pub(crate) fn as_any__shell(&self) -> &dyn std::any::Any {
        self
    }

    pub(crate) fn open__shell(&self, _path: &Path) -> PksResult<()> {
        // BitcaskBackend 不走 trait open() 路径，应使用 open_path() 或 open_memory()
        Err(PksError::InvalidOperation(
            "BitcaskBackend::open() is unavailable; use BitcaskBackend::open_path() or open_memory()"
                .into(),
        ))
    }

    pub(crate) fn create_table__shell(&self, entity: &EntityDef) -> PksResult<()> {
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

    pub(crate) fn drop_table__shell(&self, table: &str) -> PksResult<()> {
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
                // 收集引擎层全部存活键：live_keys ∪ 哈希索引 ∪ DI。
                // 修复幽灵读（BATCH-48/49 门禁 mismatch 实锤）：
                // 旧实现仅取 live_keys，而 rotate 把热区旋到冷区后 live_keys 已清空，
                // 导致 remove 循环 0 次执行、引擎 ns 数据零回收；同名表 CREATE 复用该
                // ns（ensure_namespace 见 namespace_id 仍存在即复用），陈旧 DI/索引槽
                // 造成幽灵读。现改为枚举引擎全部键并兜底清空内存态。
                let mut keys: Vec<Vec<u8>> = ns.live_keys.collect_all();
                ns.index.for_each_entry(|kb, _off| keys.push(kb.to_vec()));
                if let Some(di) = ns.direct_index.read().as_ref() {
                    let mk = di.max_key();
                    for k in 0..mk {
                        if di.get(k).is_some() {
                            keys.push(k.to_le_bytes().to_vec());
                        }
                    }
                }
                keys.sort();
                keys.dedup();
                // B49 架构级：表代际递增（table_generation 查询用）
                {
                    let mut gens = self.table_generations.write();
                    *gens.entry(table.to_string()).or_insert(0) += 1;
                }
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
                // 物理删除：逐键打 Remove 墓碑 + 内存清理（索引命中部分）
                for key in &keys {
                    if let Err(e) = self.engine.remove(table, key) {
                        tracing::warn!(
                            table = %table,
                            error = %e,
                            "F2: drop_table failed to delete one key, continuing to clean the rest"
                        );
                    }
                }
                // 兜底清空：engine.remove 对「索引已清但 DI 仍在」的竞态残留盲视
                // （delete.rs remove 仅查 ns.index，索引缺失即 Ok(false) 不碰 DI）。
                // 显式清空 DI / 索引 / live_keys / record_count，确保复用 ns 的 CREATE 干净起步。
                if let Some(di) = ns.direct_index.read().as_ref() {
                    let mk = di.max_key();
                    for k in 0..mk {
                        if di.get(k).is_some() {
                            di.mark_removed(k);
                        }
                    }
                }
                ns.index.clear();
                ns.live_keys.clear();
                ns.record_count.store(0, std::sync::atomic::Ordering::Release);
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
}
