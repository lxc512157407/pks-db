use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use super::PksEngine;
use super::ZoneMapStrategyStats;
use crate::storage::bitcask::format;
use crate::storage::bitcask::journal::SyncPolicy;
use crate::storage::bitcask::region::RegionManager;
use crate::storage::bitcask::vlog::VLogManager;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

impl PksEngine {
    /// 以默认 sync 策略（`OnFlush`）打开或创建一个持久化引擎实例。
    ///
    /// 等价于 [`open_with_policy`](Self::open_with_policy) 传入 `SyncPolicy::OnFlush`。
    /// 打开时会执行 `recover_runtime_state` 从 journal 恢复命名空间、索引等运行时状态。
    ///
    /// - `path`：数据目录路径，不存在时会自动创建
    ///
    /// # 返回
    ///
    /// 成功返回构造好的 `PksEngine`；打开 Region/VLog 或恢复失败时返回错误。
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    /// 以指定 sync 策略打开或创建一个持久化引擎实例。
    ///
    /// 构造 RegionManager、VLogManager 与命名空间映射，初始化 ZoneMap 自适应
    /// 学习器（初始阈值 0.3），并调用 `recover_runtime_state` 从 journal
    /// 重放 Namespace/Insert/Remove 记录以重建内存索引。
    ///
    /// - `path`：数据目录路径
    /// - `sync_policy`：journal 落盘策略（`OnFlush` / `WriteThrough` 等）
    ///
    /// # 返回
    ///
    /// 成功返回 `PksEngine`；Region/VLog 打开失败或恢复阶段出错时返回错误。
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
            sync_policy,
            path: Some(path.to_path_buf()),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
        };
        engine.recover_runtime_state()?;
        Ok(engine)
    }

    /// 从持久化 journal 恢复 namespace、hash index、live_keys、record_count 和字段索引。
    fn recover_runtime_state(&self) -> EngineResult<()> {
        use crate::storage::bitcask::index::ReplaceResult;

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
                    if let Some(ns) = self.namespaces.read().get(&ns_id).cloned() {
                        let result = ns.index.replace(key, offset, |_| None);
                        ns.live_keys.write().insert(key.to_vec());
                        if matches!(result, ReplaceResult::Inserted) {
                            ns.record_count.fetch_add(1, Ordering::AcqRel);
                        }
                        ns.field_indexes.write().insert_record(value, offset);
                    }
                }
                format::Record::Remove { ns_id, key } => {
                    if let Some(ns) = self.namespaces.read().get(&ns_id).cloned() {
                        if let Some(old_offset) = ns.index.remove(key, |_| true) {
                            ns.field_indexes.write().remove_by_ptr(old_offset);
                            ns.live_keys.write().remove(key);
                            ns.record_count.fetch_sub(1, Ordering::AcqRel);
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 创建一个纯内存引擎实例（不持久化，进程退出即丢失）。
    ///
    /// Region 与 VLog 均使用内存后端，`path` 设为 `None`，sync_policy 固定
    /// 为 `OnFlush`（实际无副作用）。适合单元测试、缓存或临时计算场景。
    ///
    /// # 返回
    ///
    /// 成功返回空的 `PksEngine`；内存后端初始化失败时返回错误。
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
            sync_policy: SyncPolicy::OnFlush,
            path: None,
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
        })
    }
}
