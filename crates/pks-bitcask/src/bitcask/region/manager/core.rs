/// RegionManager 结构定义和初始化
use super::super::helpers::{discover_region_ids, parse_value_to_json, region_path};
use super::super::types::*;
use crate::bitcask::journal::{Journal, SyncPolicy};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

/// Region 加载结果：journal 映射表 + meta 映射表
type LoadedRegions = (HashMap<u16, Arc<Journal>>, HashMap<u16, RegionMeta>);

/// 内存模式下并发写入的 region shard 数量下限和上限
const MIN_SHARDS: usize = 8;
const MAX_SHARDS: usize = 64;

/// 根据当前机器物理核数动态计算最优 shard 数
///
/// 压测结论：shard 数 = 物理核数时最优（1:1 映射，零锁竞争）。
/// - shard < 物理核：多线程共享 shard → Mutex 竞争 → 扩展性倒退
/// - shard = 物理核：1:1 映射，shared-nothing → 线性扩展（最优点）
/// - shard >> 物理核：数据分散，page cache 碎片化，batch 有效大小下降
///
/// 结果必须是 2 的幂（与 hash 对齐），范围 [8, 64]。
///
/// §11.99 v1 后暂未被 open_memory 调用（惰性 shard 起步量 4），保留供
/// v2 懒创建上限使用；加 allow 防 dead_code 告警。
#[allow(dead_code)]
fn optimal_shard_count() -> usize {
    // 压测结论（零 clone 版本）：
    //   8核机器 → 8 shards 最优
    //   16核机器 → 16 shards 最优
    //   32核机器 → 64 shards 反而比 16 快 5%（更细粒度 cache line 对齐）
    //
    // 策略：取逻辑核心数（SMT 线程数），向上取整到 2 的幂，范围 [8, 64]。
    // 这台机器 32 逻辑核 → 32 → 上取整 32，但实测 64 更优，
    // 所以直接取逻辑核数的下一个 2 次幂。
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);

    // 向上取整到最近的 2 的幂，但不超过 MAX_SHARDS
    // 实测表明 shard 数 = 逻辑核数的下一个 2 次幂时最优（更细粒度 cache line 对齐）
    let mut shards = MIN_SHARDS;
    while shards <= logical && shards < MAX_SHARDS {
        shards *= 2;
    }
    shards
}

/// 🟠-22：namespace schema（字段名+类型），供 append 路径解码 V2/V3 格式
pub(crate) struct NsSchema {
    pub field_names: Vec<String>,
    pub field_types: Vec<pks_common::entity::FieldType>,
}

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
    /// 内存模式下的并发写入 shard 数（0=磁盘模式单 region，>0=内存模式多 region）
    pub(crate) write_shards: usize,
    /// D3：CAMAL 调优参数缓存（实例级）。由 PksEngine::set_camal_cache 转发注入。
    pub(crate) camal_cache: std::sync::OnceLock<Arc<crate::camal_tuner::CamalParamsCache>>,
    /// 🟠-22：ns_id → 完整字段名+类型列表（用于 append 路径解码 V2/V3 格式更新 ZoneMap）。
    pub(crate) ns_schemas: parking_lot::RwLock<HashMap<u16, Arc<NsSchema>>>,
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
            write_shards: 0,
            camal_cache: std::sync::OnceLock::new(),
            ns_schemas: parking_lot::RwLock::new(HashMap::new()),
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
                if let Ok(crate::bitcask::format::Record::Insert {
                    ns_id,
                    key,
                    value,
                    ..
                }) = crate::bitcask::format::decode_record(&payload)
                {
                    meta.key_zone.update(key);
                    // A91/A-20/A-21/A-47: 统一调用公共函数处理格式字节（铁律 22）
                    // 原三处各自实现格式判断，仅此处（build_meta_from_journal）正确，
                    // helpers.rs / ops.rs 仅尝试 JSON 解析导致 BINCODE 失效，现统一收敛。
                    // 🟠-22：按 ns_id 隔离 ZoneMap，避免跨表污染。
                    if let Some(row) = parse_value_to_json(value, None)
                        && let Some(obj) = row.as_object()
                    {
                        for (field, val) in obj {
                            meta.update_field(ns_id, field, val);
                        }
                    }
                }
            }
        }
        meta
    }

    /// 打开纯内存模式（创建多个并发写入 region）
    ///
    /// §11.99 惰性 shard 优化（v1）：open_memory 固定创建 8 个 shard
    /// （契约下限，替代 optimal_shard_count 的 32 核→64），省 56/60 次临时
    /// 文件创建链（§11.99 实测单 shard ~65ms）。写压扩展的懒创建留 v2。
    pub fn open_memory() -> std::io::Result<Self> {
        let initial_shards = MIN_SHARDS;
        let target_shards = initial_shards;
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        for id in 0..initial_shards as u16 {
            let journal = Arc::new(Journal::open_memory()?);
            metas.insert(
                id,
                RegionMeta::new(id, RegionState::Open, journal.file_size()),
            );
            regions.insert(id, journal);
        }
        Ok(Self {
            base_path: PathBuf::from(":memory:"),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(0),
            sync_policy: SyncPolicy::OnFlush,
            max_region_bytes: AtomicU64::new(DEFAULT_MAX_REGION_BYTES),
            memory: true,
            write_shards: target_shards,
            camal_cache: std::sync::OnceLock::new(),
            ns_schemas: parking_lot::RwLock::new(HashMap::new()),
        })
    }

    /// 打开 ephemeral 模式（Plan 42：纯内存，无临时文件 I/O）
    ///
    /// 与 open_memory 的区别：journal 是 WriteBackend::Mem（Vec）——
    /// 无临时文件创建/mmap/drop 清理，打开成本 µs 级。关闭即丢，无崩溃恢复语义。
    pub fn open_ephemeral() -> std::io::Result<Self> {
        let initial_shards = MIN_SHARDS;
        let mut regions = HashMap::new();
        let mut metas = HashMap::new();
        for id in 0..initial_shards as u16 {
            let journal = Arc::new(Journal::open_ephemeral()?);
            metas.insert(
                id,
                RegionMeta::new(id, RegionState::Open, journal.file_size()),
            );
            regions.insert(id, journal);
        }
        Ok(Self {
            base_path: PathBuf::from(":ephemeral:"),
            regions: parking_lot::RwLock::new(regions),
            metas: parking_lot::RwLock::new(metas),
            active_region: AtomicU64::new(0),
            sync_policy: SyncPolicy::OnFlush,
            max_region_bytes: AtomicU64::new(DEFAULT_MAX_REGION_BYTES),
            memory: true,
            write_shards: initial_shards,
            camal_cache: std::sync::OnceLock::new(),
            ns_schemas: parking_lot::RwLock::new(HashMap::new()),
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

    /// 返回所有已封印 Region 的元数据（用于 ZoneMap/Bloom 裁剪）
    pub fn sealed_regions(&self) -> Vec<RegionMeta> {
        let metas = self.metas.read();
        metas
            .values()
            .filter(|m| m.state == RegionState::Sealed)
            .cloned()
            .collect()
    }

    /// 🟠-22：注册 namespace 的完整字段名+类型列表（供 append 路径解码 V2/V3 格式更新 ZoneMap）。
    ///
    /// 由 BitcaskBackend::create_table 调用。
    pub fn register_ns_schema(
        &self,
        ns_id: u16,
        field_names: Vec<String>,
        field_types: Vec<pks_common::entity::FieldType>,
    ) {
        self.ns_schemas.write().insert(
            ns_id,
            Arc::new(NsSchema {
                field_names,
                field_types,
            }),
        );
    }
}
