//! 命名空间与 schema 管理（自 open.rs 1:1 下沉）：ensure_namespace/update_ns_schema/serialize 等。

/// Bitcask 后端打开和初始化模块
use pks_common::entity;
use pks_common::error::{PksError, PksResult};
use crate::bitcask::engine::PksEngine;
use crate::bitcask_backend::txn_journal::TxnJournal;
use crate::gc_worker::GcWorker;
use pks_common::value::Row;
use crate::secure_record::provider_for_test;
use crate::secure_record::{SharedCryptoProvider, provider_from_env};
use parking_lot::RwLock as PLRwLock;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 已封存 Region 达到此数量时触发 GC 压缩（运行时可被 CAMAL 调整）
use std::sync::atomic::{AtomicU64, AtomicUsize};
use super::BitcaskBackend;

impl BitcaskBackend {

    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试
    #[doc(hidden)]
    pub fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            let indexed: Vec<String> = self
                .entity_graph_arc()
                .get(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                match self.engine.create_namespace(table) {
                    Ok(()) => {}
                    Err(crate::bitcask::engine::EngineError::NamespaceExists(_)) => {
                        // 并发或恢复场景：namespace 已被 recover_runtime_state / 其他线程创建，
                        // 直接使用即可，不返回错误。
                    }
                    Err(e) => return Err(PksError::BitcaskEngine(Box::new(e))),
                }
            } else {
                match self.engine.create_namespace_with_index(table, &indexed) {
                    Ok(()) => {}
                    Err(crate::bitcask::engine::EngineError::NamespaceExists(_)) => {
                        // 并发或恢复场景：namespace 已存在，直接使用。
                    }
                    Err(e) => return Err(PksError::BitcaskEngine(Box::new(e))),
                }
            }

            if let Some(ent) = self.entity_graph_arc().get(table) {
                if let Some(pk) = ent.primary_key()
                    && pk.field_type == entity::FieldType::I64
                {
                    let cap = 65536;
                    let _ = self.engine.enable_direct_index(table, cap);
                }
                // 🟠-22：注册完整字段名+类型列表，供 append 路径解码 V2/V3 格式更新 ZoneMap
                if let Ok(ns_id) = self.engine.namespace_id(table) {
                    let field_names: Vec<String> =
                        ent.fields.iter().map(|f| f.name.clone()).collect();
                    let field_types: Vec<pks_common::entity::FieldType> =
                        ent.fields.iter().map(|f| f.field_type.clone()).collect();
                    self.engine
                        .regions
                        .register_ns_schema(ns_id, field_names, field_types);
                }
            }
        }
        Ok(())
    }

    /// 更新 namespace 的 schema（Plan52 RENAME/ADD COLUMN 用）：
    /// 当 PaxTable 的 field_names/types 变更时，同步 bitcask 热区的 schema 注册。
    pub fn update_ns_schema(&self, table: &str) -> PksResult<()> {
        let eg = self.entity_graph_arc();
        let ent = eg
            .get(table)
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let ns_id = self
            .engine
            .namespace_id(table)
            .map_err(|e| PksError::BitcaskEngine(Box::new(e)))?;
        let field_names: Vec<String> = ent.fields.iter().map(|f| f.name.clone()).collect();
        let field_types: Vec<pks_common::entity::FieldType> =
            ent.fields.iter().map(|f| f.field_type.clone()).collect();
        drop(ent);
        self.engine
            .regions
            .register_ns_schema(ns_id, field_names, field_types);
        // 🔴 修复（ALTER ADD/RENAME/DROP COLUMN + 写新列值丢失）：本方法经
        // alter_{add,rename,drop}_column__shell 同步 bitcask 热区 schema，但此前
        // 只更新了 regions 的 namespace schema，**未失效 BitcaskBackend 自身的
        // `schema_cache`**。该缓存由 `cached_field_names`/`cached_field_types`
        // 在热写入路径（insert_binary__shell 等）读取，仅在 create/drop table
        // 与 inject_entity_graph 时清空。于是 ADD COLUMN 后首次写入仍用旧
        // field_names=[id,v] 装配 Row，而 values 数组含新列（位置越界无名字
        // 映射）被静默丢弃——`SELECT *` 回读不到新列。此处统一失效缓存，使
        // 后续 `cached_field_names` 从已更新的 entity_graph 重建（含新列）。
        self.invalidate_schema_cache();
        Ok(())
    }

    /// 🟠-24：热切换加密 provider（供 Dashboard 配置驱动）。
    ///
    /// 传入 None 关闭加密（后续写入明文），传入 Some(provider) 启用加密。
    /// 已有数据不受影响：open_value_bytes 靠 is_secure_record magic 探测幂等解密。
    #[allow(dead_code)] // Dashboard 配置驱动入口（测试覆盖；生产接线中）
    pub(crate) fn set_secure_provider(&self, provider: Option<SharedCryptoProvider>) {
        *self.secure_provider.write() = provider;
    }
}
