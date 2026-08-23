use super::PksEngine;
use super::ZoneMapStrategyStats;
use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::journal::SyncPolicy;
use crate::storage::bitcask::region::RegionManager;
use crate::storage::bitcask::vlog::VLogManager;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

impl PksEngine {
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    pub fn open_with_policy(path: &Path, sync_policy: SyncPolicy) -> EngineResult<Self> {
        let regions = RegionManager::open(path, sync_policy)?;
        let vlog = VLogManager::open(path)?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        let engine = Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
            camal_cache: std::sync::OnceLock::new(),
            // 🔴-2: compact 互斥锁初始化
            compact_lock: std::sync::Mutex::new(()),
        };
        engine.recover_runtime_state()?;
        Ok(engine)
    }

    /// 从持久化 journal 恢复 namespace、hash index、live_keys、record_count 和字段索引。
    fn recover_runtime_state(&self) -> EngineResult<()> {
        let num_shards = self.index_shard_count();
        let records = self.regions.recovery_scan()?;
        for (payload, _) in &records {
            if let format::Record::Namespace {
                ns_id,
                name,
                indexed_fields,
            } = format::decode_record(payload)?
            {
                let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
                    ns_id,
                    String::from_utf8_lossy(name).to_string(),
                    &indexed_fields,
                    num_shards,
                ));
                self.namespaces.write().insert(ns_id, Arc::clone(&rt));
                self.namespace_names.write().insert(rt.name.clone(), ns_id);
                self.next_ns_id
                    .fetch_max(ns_id as u64 + 1, Ordering::AcqRel);
            }
        }

        for (payload, offset) in records {
            match format::decode_record(&payload)? {
                format::Record::Insert {
                    ns_id, key, value, ..
                } => {
                    self.apply_insert_recovery(ns_id, key, value, offset);
                }
                format::Record::VLogInsert {
                    ns_id,
                    key,
                    vlog_segment,
                    vlog_offset,
                    vlog_value_len,
                    ..
                } => {
                    self.apply_vlog_insert_recovery(
                        ns_id,
                        key,
                        offset,
                        vlog_segment,
                        vlog_offset,
                        vlog_value_len,
                    );
                }
                format::Record::Remove { ns_id, key } => {
                    self.apply_remove_recovery(ns_id, key);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 恢复 Insert 记录：重建索引、live_keys、record_count、字段索引。
    fn apply_insert_recovery(&self, ns_id: u16, key: &[u8], value: &[u8], offset: u64) {
        if let Some(ns) = self.apply_index_recovery(ns_id, key, offset) {
            ns.field_indexes.write().insert_record(value, offset);
        }
    }

    /// 恢复 VLogInsert 记录：索引同 Insert，值从 vlog 读取后再建字段索引。
    fn apply_vlog_insert_recovery(
        &self,
        ns_id: u16,
        key: &[u8],
        offset: u64,
        vlog_segment: u16,
        vlog_offset: u32,
        vlog_value_len: u32,
    ) {
        if let Some(ns) = self.apply_index_recovery(ns_id, key, offset) {
            let vref = crate::storage::bitcask::vlog::VLogRef {
                segment_id: vlog_segment,
                offset: vlog_offset,
                value_len: vlog_value_len,
            };
            match self.vlog.read(&vref) {
                Ok(vlog_value) => {
                    ns.field_indexes.write().insert_record(&vlog_value, offset);
                }
                // STORAGE-002 修复：VLog 读取失败（磁盘损坏/文件截断）不再静默吞没，
                // 记录 error 日志。数据本身已写入 Region 日志（offset 有效），
                // 主键哈希索引仍由 apply_index_recovery 重建，仅字段倒排索引缺失该记录。
                Err(e) => {
                    tracing::error!(
                        key = ?key,
                        offset,
                        segment_id = vlog_segment,
                        vlog_offset,
                        "VLog read failed; the field inverted index will lack this record (primary-key index unaffected): {}",
                        e
                    );
                }
            }
        }
    }

    /// 恢复路径公共前置：定位 namespace + 重建 hash 索引、live_keys、record_count。
    /// 返回 ns 引用供调用方继续填充 field_indexes。
    fn apply_index_recovery(
        &self,
        ns_id: u16,
        key: &[u8],
        offset: u64,
    ) -> Option<Arc<NamespaceRuntime>> {
        use crate::storage::bitcask::index::ReplaceResult;
        let ns = self.namespaces.read().get(&ns_id).cloned()?;
        let result = ns.index.replace(key, offset, |_| None);
        ns.live_keys.insert(key.to_vec());
        if matches!(result, ReplaceResult::Inserted) {
            ns.record_count.fetch_add(1, Ordering::AcqRel);
        }
        Some(ns)
    }

    /// 恢复 Remove 记录：从索引/live_keys 移除并递减计数。
    fn apply_remove_recovery(&self, ns_id: u16, key: &[u8]) {
        let Some(ns) = self.namespaces.read().get(&ns_id).cloned() else {
            return;
        };
        let remove_result = ns.index.remove(key, |_| true);
        if let Some(old_offset) = remove_result {
            ns.field_indexes.write().remove_by_ptr(old_offset);
            ns.live_keys.remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub fn open_memory() -> EngineResult<Self> {
        let regions = RegionManager::open_memory()?;
        let vlog = VLogManager::open_memory()?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        Ok(Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
            camal_cache: std::sync::OnceLock::new(),
            // 🔴-2: compact 互斥锁初始化
            compact_lock: std::sync::Mutex::new(()),
        })
    }
}
