/// RegionManager 结构定义和初始化
use super::super::helpers::{discover_region_ids, parse_value_to_json, region_path};
use super::super::types::*;
use crate::storage::bitcask::journal::{Journal, SyncPolicy};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

/// Region 加载结果：journal 映射表 + meta 映射表
type LoadedRegions = (HashMap<u16, Arc<Journal>>, HashMap<u16, RegionMeta>);

/// Region 管理器
pub struct RegionManager {
    pub(crate) base_path: PathBuf,
    pub(crate) regions: parking_lot::RwLock<HashMap<u16, Arc<Journal>>>,
    pub(crate) metas: parking_lot::RwLock<HashMap<u16, RegionMeta>>,
    pub(crate) active_region: AtomicU64,
    pub(crate) sync_policy: SyncPolicy,
    /// Region 封存阈值（bytes），运行时可被 CAMAL 调整
    pub(crate) max_region_bytes: AtomicU64,
    pub(crate) memory: bool,
    /// D3：CAMAL 调优参数缓存（实例级）。由 PksEngine::set_camal_cache 转发注入。
    pub(crate) camal_cache: std::sync::OnceLock<Arc<crate::storage::camal_tuner::CamalParamsCache>>,
}

impl RegionManager {
    /// 打开磁盘模式的 RegionManager
    pub fn open(path: &Path, sync_policy: SyncPolicy) -> std::io::Result<Self> {
        let mut region_ids = discover_region_ids(path)?;
        if region_ids.is_empty() {
            region_ids.push(0);
        }
        region_ids.sort_unstable();
        let active_region = *region_ids.last().unwrap_or(&0);
        let (regions, metas) = Self::load_regions(path, &region_ids, active_region, sync_policy)?;
        Ok(Self {
            base_path: path.to_path_buf(),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(active_region as u64),
            sync_policy,
            max_region_bytes: AtomicU64::new(DEFAULT_MAX_REGION_BYTES),
            memory: false,
            camal_cache: std::sync::OnceLock::new(),
        })
    }

    /// 加载所有 region 的 journal 和 metadata
    fn load_regions(
        path: &Path,
        region_ids: &[u16],
        active_region: u16,
        sync_policy: SyncPolicy,
    ) -> std::io::Result<LoadedRegions> {
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        for region_id in region_ids {
            let rp = region_path(path, *region_id);
            let journal = Arc::new(Journal::open(&rp, sync_policy)?);
            let state = if *region_id == active_region {
                RegionState::Open
            } else {
                RegionState::Sealed
            };
            let meta = Self::build_meta_from_journal(*region_id, state, &journal);
            metas.insert(*region_id, meta);
            regions.insert(*region_id, journal);
        }
        Ok((regions, metas))
    }

    /// 扫描 journal 构建 RegionMeta
    fn build_meta_from_journal(
        region_id: u16,
        state: RegionState,
        journal: &Journal,
    ) -> RegionMeta {
        let mut meta = RegionMeta::new(region_id, state, journal.file_size());
        if let Ok(records) = journal.recovery_scan() {
            for (payload, _) in records {
                meta.record_count += 1;
                if let Ok(crate::storage::bitcask::format::Record::Insert { key, value, .. }) =
                    crate::storage::bitcask::format::decode_record(&payload)
                {
                    meta.key_zone.update(key);
                    // A91/A-20/A-21/A-47: 统一调用公共函数处理格式字节（铁律 22）
                    // 原三处各自实现格式判断，仅此处（build_meta_from_journal）正确，
                    // helpers.rs / ops.rs 仅尝试 JSON 解析导致 BINCODE 失效，现统一收敛。
                    if let Some(row) = parse_value_to_json(value, None) {
                        if let Some(obj) = row.as_object() {
                            for (field, val) in obj {
                                meta.field_zone.update_from_value(field, val);
                            }
                        }
                    }
                }
            }
        }
        meta
    }

    /// 打开纯内存模式
    pub fn open_memory() -> std::io::Result<Self> {
        let journal = Arc::new(Journal::open_memory()?);
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        metas.insert(
            0,
            RegionMeta::new(0, RegionState::Open, journal.file_size()),
        );
        regions.insert(0, journal);
        Ok(Self {
            base_path: PathBuf::from(":memory:"),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(0),
            sync_policy: SyncPolicy::OnFlush,
            max_region_bytes: AtomicU64::new(DEFAULT_MAX_REGION_BYTES),
            memory: true,
            camal_cache: std::sync::OnceLock::new(),
        })
    }

    pub(crate) fn get_region(&self, region_id: u16) -> std::io::Result<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("region {} not found", region_id),
            )
        })
    }
}
