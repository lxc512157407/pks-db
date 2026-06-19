use super::error::EngineResult;
use super::fidx_worker::start_fidx_worker;
use super::PksEngine;
use super::ZoneMapStrategyStats;
use crate::storage::bitcask::journal::SyncPolicy;
use crate::storage::bitcask::region::RegionManager;
use crate::storage::bitcask::vlog::VLogManager;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

impl PksEngine {
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    pub fn open_with_policy(path: &Path, sync_policy: SyncPolicy) -> EngineResult<Self> {
        let regions = RegionManager::open(path, sync_policy)?;
        let vlog = VLogManager::open(path)?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        let (sender, handle) = start_fidx_worker(namespaces.clone());
        let engine = Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            sync_policy,
            path: Some(path.to_path_buf()),
            fidx_sender: sender,
            _fidx_worker: Some(handle),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
        };
        Ok(engine)
    }

    pub fn open_memory() -> EngineResult<Self> {
        let regions = RegionManager::open_memory()?;
        let vlog = VLogManager::open_memory()?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        let (sender, handle) = start_fidx_worker(namespaces.clone());
        Ok(Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            sync_policy: SyncPolicy::OnFlush,
            path: None,
            fidx_sender: sender,
            _fidx_worker: Some(handle),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
        })
    }
}
