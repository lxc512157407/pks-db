/// RegionManager 结构定义和初始化
use super::super::helpers::{discover_region_ids, region_path};
use super::super::types::*;
use crate::storage::bitcask::journal::{Journal, SyncPolicy};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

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
                    // A91: 根据格式字节选择正确的解析方式
                    // 原代码仅尝试 JSON 解析，但实际存储格式为 bincode/V2 二进制格式
                    // value 结构: [format_byte 1B][key 8B][payload...]
                    if value.len() > 9
                        && value[0] == crate::storage::bitcask::format::FORMAT_BINCODE
                    {
                        // 自描述格式：跳过格式字节和 key，使用内嵌字段名解码
                        let empty_fn = std::sync::Arc::new(Vec::new());
                        if let Some(row) =
                            crate::storage::bitcask_backend::serialize::decode_self_describing_payload(
                                0,
                                &value[9..],
                                &empty_fn,
                            )
                        {
                            for (field, val) in row.iter() {
                                meta.field_zone
                                    .update_from_value(field, &val.to_json_value());
                            }
                        }
                    } else if value.len() > 9
                        && value[0] == crate::storage::bitcask::format::FORMAT_V2
                    {
                        // V2 格式需要表 schema（字段名列表）才能解码，此处无法获取
                        // TODO: 恢复时若能获取表名映射，可补充 V2 zone map 构建
                    } else {
                        // 回退：尝试 JSON 解析（适用于遗留 JSON 格式或原始数据）
                        if let Ok(row) = serde_json::from_slice::<serde_json::Value>(value) {
                            if let Some(obj) = row.as_object() {
                                for (field, val) in obj {
                                    meta.field_zone.update_from_value(field, val);
                                }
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
