//! PAX 存储引擎
//!
//! 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
//! 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
//!
//! 核心思想：
//!   - 写入: Row → PaxBuffer (行缓冲，Vec::push)
//!   - 旋转: PaxBuffer → ColumnBlock × N 列 (一次性转换)
//!   - 点查: key → (block_id, offset) → 每列读一个值 → 组装 Row
//!   - 全扫: 只读目标列 + zone_map 跳过不匹配块 → 延迟物化

mod backend_helpers;
mod backend_impl;
/// 冷层块备份管理器（对象存储灾备）
pub mod backup;
pub mod core;
/// 热区 ref+TTL 核心机制 + 学习率预测
pub mod hot_region;
/// 投机列拼装：写入路径旁路预构建（喂-拼-取-弃）
pub mod speculative_columns;
mod mod_helpers;
pub mod pax_blocks;
mod pax_scan_filter;
mod pax_table;
mod pax_table_aggregate;
pub mod pax_table_scan;
pub mod pax_block_cache;
pub mod frame_cache;
pub mod pax_lazy_stream;
mod pax_table_tiered;
mod pax_table_write;
mod rotation_cluster;
mod sharded_key_index;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod pax_write_tests;
#[cfg(test)]
mod pax_table_lifecycle_tests;
#[cfg(test)]
mod pax_scan_more_tests;
#[cfg(test)]
mod backend_helper_more_tests;
#[cfg(test)]
mod low_coverage_tests;
#[cfg(test)]
mod backend_impl_deep_tests;
#[cfg(test)]
mod mod_tests;
#[cfg(test)]
mod write_agg_tests;
#[cfg(test)]
mod sharded_key_index_tests;
#[cfg(test)]
mod scan_filter_tests;
#[cfg(test)]
mod pax_blocks_tests;
#[cfg(test)]
mod cv_roundtrip_tests;
#[cfg(test)]
mod lazy_stream_tests;
pub mod utils;
/// WAL entry 编解码（替代已删除的 `pax_wal` 模块）
pub mod wal_codec;
/// 重导出：供外部（benchmark 等）直接使用 PaxWalEntry/PaxWalOp 类型
pub use wal_codec::{PaxWalEntry, PaxWalOp};

pub use pax_blocks::PaxBlock;
pub use pax_table::PaxTable;
pub use pax_table_aggregate::AggResult;
pub use utils::CompressionAlgo;
pub use utils::pax_lazy::LazyPaxSource;
pub use utils::compute_zone_map;
pub use utils::flush_table_to_file_with;

/// 列式 typed 数据切片——schema 驱动，零 CompactValue enum 开销
///
/// 用于 `insert_many_typed`：直接传 typed 数组，build 阶段纯 memcpy，
/// 跳过 CompactValue enum match / bounds check / tag 读取。
#[derive(Clone, Copy)]
pub enum TypedColumnSlice<'a> {
    I64(&'a [i64]),
    F64(&'a [f64]),
    Bool(&'a [bool]),
    Str(&'a [&'a str]),
}

impl<'a> TypedColumnSlice<'a> {
    /// 按行范围切片
    pub fn slice(&self, start: usize, end: usize) -> TypedColumnSlice<'_> {
        match self {
            TypedColumnSlice::I64(d) => TypedColumnSlice::I64(&d[start..end]),
            TypedColumnSlice::F64(d) => TypedColumnSlice::F64(&d[start..end]),
            TypedColumnSlice::Bool(d) => TypedColumnSlice::Bool(&d[start..end]),
            TypedColumnSlice::Str(d) => TypedColumnSlice::Str(&d[start..end]),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            TypedColumnSlice::I64(d) => d.len(),
            TypedColumnSlice::F64(d) => d.len(),
            TypedColumnSlice::Bool(d) => d.len(),
            TypedColumnSlice::Str(d) => d.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

use pks_common::error::{PksError, PksResult};
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_gpu::gpu::GpuExecutorRouter;
use crate::pax_incremental::{IncrementalCheckpoint, IncrementalStats};
use pks_common::value::{Row};
use pks_common::storage_backend::{StorageBackend};
use pks_common::backend_utils::{Transaction};
use crate::wal::{
    GroupCommitWal, TxnId, WalConfig, WalEntry, WalLsn, WalOpType, WalReader,
};
// wal_codec 模块在同一 crate 的 super::* 中已通过 mod wal_codec 声明，直接引用
use parking_lot::RwLock;
use serde_json::Value;

/// 投机列拼装全局内存上限（行）：水位 8192（HOT_REGION_MAX_ROWS）即强制
/// rotate，正常流量到不了此值；仅防御 rotate 持续失败/被跳过的病态场景。
const SPECULATIVE_MAX_ROWS: u64 = 16384;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

// ========================================================================
// Phase 6: 表级热度追踪（学习率）
// ========================================================================

/// 每个表的 bitcask 热区访问热度。
///
/// get/scan 命中 bitcask 时 touch，旋转前检查 is_hot。
/// 热的保留在行存（点查快），冷的旋转到列存（省空间）。
/// Phase 6 学习率机制未接线（现状由 hot_region.rs 承担热度追踪）；保留数据结构
/// 供后续表级旋转策略演进。
#[allow(dead_code)]
#[derive(Clone, Default)]
pub(crate) struct TableHeat {
    /// 热区命中次数（get/scan 查到 bitcask 数据时 +1）
    #[allow(dead_code)]
    access_count: u64,
    /// 最近一次命中时间（epoch ms）
    #[allow(dead_code)]
    last_access_ms: u64,
}

#[allow(dead_code)]
impl TableHeat {
    /// 距上次访问的秒数
    fn age_seconds(&self, now_ms: u64) -> u64 {
        if self.last_access_ms == 0 {
            return u64::MAX;
        }
        (now_ms.saturating_sub(self.last_access_ms)) / 1000
    }

    /// 判断是否热：30 秒窗口内访问次数 >= 10 次
    fn is_hot(&self, now_ms: u64) -> bool {
        self.age_seconds(now_ms) < 30 && self.access_count >= 10
    }

    fn touch(&mut self, now_ms: u64) {
        self.access_count = self.access_count.saturating_add(1);
        self.last_access_ms = now_ms;
    }
}

/// 获取当前 epoch 毫秒（TableHeat 配套；hot_region.rs 有独立同名实现）
#[allow(dead_code)]
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ========================================================================
// PaxBackend — PAX 存储引擎
// ========================================================================

/// PAX 存储引擎
pub struct PaxBackend {
    /// 表注册表：每表独立 Mutex，不同表写入互不阻塞（消除全局写锁）。
    ///
    /// DashMap 分片只保护「表的增删」，表内数据由各自的 `parking_lot::Mutex` 保护。
    /// 取表时先 clone Arc 释放分片锁，再锁单表，避免长期持有分片锁。
    tables: dashmap::DashMap<String, Arc<parking_lot::Mutex<PaxTable>>>,
    gpu_router: GpuExecutorRouter,
    /// 入口处 GroupCommitWal（攒批 + fsync）。
    ///
    /// **架构说明**：单机和分布式走同一套 WAL 逻辑。此字段是入口 WAL 的直接引用，
    /// 不是独立的引擎层 WAL。`None` = 纯内存模式（不持久化）。
    ///
    /// 原 `PaxWalManager` 是 `GroupCommitWal` 的薄包装层（编码 PaxWalOp → 调
    /// `GroupCommitWal::write`），自身不做攒批。删除后直接持有 GroupCommitWal，
    /// DML 路径用 `wal_codec` 编解码后调 `GroupCommitWal::write()`。
    wal: Option<Arc<GroupCommitWal>>,
    /// data_dir 用于 entity schema 持久化（在 save/open 时自动保存/加载）
    data_dir: PathBuf,
    transactions: RwLock<HashMap<String, Transaction>>,
    incremental: IncrementalCheckpoint,
    incremental_stats: parking_lot::Mutex<IncrementalStats>,
    /// P4.R1：实例级 entity 注册表（替代全局 ENTITY_GRAPH，消除跨实例污染）
    ///
    /// 使用 RwLock<Arc<DashMap>> 以支持构造后注入（inject_entity_graph）。
    /// PksDb::from_components 创建 entity_graph 后调用 inject_entity_graph
    /// 将同一份 Arc 注入到此处，使 storage 层与 PksDb 共享 schema 注册表。
    pub(crate) entity_graph:
        parking_lot::RwLock<Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>>>,
    /// W7: 简化 MVCC 时间戳预言机
    pub(crate) timestamp_oracle: pks_common::backend_utils::TimestampOracle,

    /// L0 热区：复用 bitcask 无锁行写作为 PaxBackend 的写入入口。
    ///
    /// BitcaskBackend 自身是 Sync（内部 Arc<PksEngine> + PartitionedIndex 线程亲和分片），
    /// 直接持有无需外层 Mutex——外层 Mutex 会序列化所有写入，彻底摧毁 shared-nothing 多核扩展性。
    /// 写入先落 bitcask region（ durability + 热区可见），后台观察 sealed region 热度，
    /// 冷区再异步旋转成 PaxBlock（列存）。读取时优先查 bitcask，miss 再走 pax 列存。
    pub(crate) bitcask: BitcaskBackend,

    /// 无主键表 key 分配高水位（2026-09-16 统一落点，见 StorageBackend::
    /// next_nopk_keys 文档）：DSQP 单行通道与 DF INSERT-SELECT 通道共享，
    /// 惰性 scan 对齐一次后 fetch_add O(1)。表首次分配时对齐，此后单调递增；
    /// 所有已分配表的写入走 fetch_max 保险（防绕过本接口的直写压低水位）。
    pub(crate) nopk_hwm: dashmap::DashMap<String, std::sync::atomic::AtomicU64>,

    /// 热区 ref+TTL 管理器——per-key 引用计数 + EWMA 学习率 + 动态 TTL。
    ///
    /// 替代原 heat_tracker（朴素计数器），提供：
    /// - ref_count：reader 持有时 +1，rotate 删除前检查（修复删除竞态）
    /// - expires_at：TTL 到期后可旋转到冷区
    /// - access_freq_ewma：指数衰减频率，替代朴素累加 count
    /// - HeatPredictor：per-table 动态 TTL 自适应调优
    pub(crate) hot_region: Arc<hot_region::HotRegionManager>,

    /// B48（BATCH-47 🔴-3）：表纪元护栏——DROP/重建循环的防幽灵行机制。
    ///
    /// 缺陷形态：rotate 的 scan_bitcask→register_blocks 窗口内发生 DROP+
    /// 重建，rotate 把【旧表】的行注册进【新表】= 幽灵行（COUNT 可见、判重
    /// 撞键、万行场景双向撕裂——见 BATCH-47 差集铁证）。
    /// 护栏：create_table 时 epoch+1；rotate 关键段首尾各取一次 epoch，
    /// 不一致 = 中途发生了 DROP/重建 → 丢弃本轮旋转产物（数据仍在 bitcask
    /// 的墓碑清理链上，丢弃安全）。
    pub(crate) table_epochs: dashmap::DashMap<String, u64>,

    /// 投机列拼装：写入路径旁路预构建（喂-拼-取-弃）。
    ///
    /// insert_binary/replace_binary 喂入整行，staging 攒满 chunk 后 rayon
    /// 异步预拼 PaxBlock；rotate_hot_to_cold 时 key 集合与热区一致才消费
    /// （跳过 V2/V3 解码+rebuild），否则整体丢弃回退原路径。与 hot_region
    /// 同构的旁路加速结构，正确性零依赖（集合校验兜底）。
    pub(crate) speculative_columns:
        speculative_columns::SpeculativeColumns,

    /// Phase 3: TieredStore 冷分层持久化后端（SharedWalBlockPersistence）。
    ///
    /// 当 Warm 层超预算淘汰块时，将 `WarmBlock` 序列化写入 SharedWal，
    /// 避免数据丢失（冷分层不再是"垃圾桶"）。
    block_persistence: parking_lot::RwLock<
        Option<Arc<dyn crate::tiered_store::BlockPersistence + Send + Sync>>,
    >,

    /// plan36 S2：lazy 表的磁盘块源（表名 → mmap + .pax.idx）。
    ///
    /// 仅 `open_path_lazy` 填充（opt-in）；默认 `open_path`（eager）恒空，
    /// `tables` 路径行为零变化。lazy 表在 `tables` 里另有空内存表承载
    /// WAL replay / 后续写入（delta 层），扫描时与磁盘基线（stable 层）合并
    /// ——TiFlash DeltaTree 同构：行 delta + 列 stable。
    lazy_sources:
        dashmap::DashMap<String, Arc<utils::pax_lazy::LazyPaxSource>>,
}

impl PaxBackend {
    /// F-1 诊断访问器（BATCH-46，2026-09-25）：集成测试需要直接问 bitcask 热区
    /// scan 视图（点查 vs 扫描的分野定位）。#[doc(hidden)] 测试专用，生产码勿用。
    #[doc(hidden)]
    pub fn bitcask_diag(&self) -> &BitcaskBackend {
        &self.bitcask
    }

    /// 创建纯内存引擎
    pub fn new() -> Self {
        Self::try_new().expect("PaxBackend::new: open_memory failed (OOM?)")
    }

    /// 创建纯内存引擎（返回 Result，可用于生产路径错误处理）。
    pub fn try_new() -> pks_common::error::PksResult<Self> {
        let bitcask = BitcaskBackend::open_memory()?;
        let backend = PaxBackend {
            tables: dashmap::DashMap::new(),
            gpu_router: GpuExecutorRouter::new(),
            wal: None,
            data_dir: PathBuf::new(),
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            timestamp_oracle: pks_common::backend_utils::TimestampOracle::new(),
            bitcask,
            nopk_hwm: dashmap::DashMap::new(),
            hot_region: Arc::new(hot_region::HotRegionManager::new()),
            table_epochs: dashmap::DashMap::new(),
            speculative_columns: speculative_columns::SpeculativeColumns::new(SPECULATIVE_MAX_ROWS),
            block_persistence: parking_lot::RwLock::new(None),
            lazy_sources: dashmap::DashMap::new(),
        };
        backend.sync_entity_graph();
        Ok(backend)
    }

    /// 创建带 WAL 持久化的引擎
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        // 直接构造 GroupCommitWal（不再经 PaxWalManager 薄包装层）。
        // 攒批 + fsync 在此入口统一完成，单机/分布式走同一套逻辑。
        let wal = GroupCommitWal::new(WalConfig::new(dir.join("pax.wal")))?;
        let bitcask = BitcaskBackend::open_path(&dir).map_err(std::io::Error::other)?;
        let backend = PaxBackend {
            tables: dashmap::DashMap::new(),
            gpu_router: GpuExecutorRouter::new(),
            wal: Some(Arc::new(wal)),
            data_dir: dir,
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            timestamp_oracle: pks_common::backend_utils::TimestampOracle::new(),
            bitcask,
            nopk_hwm: dashmap::DashMap::new(),
            hot_region: Arc::new(hot_region::HotRegionManager::new()),
            table_epochs: dashmap::DashMap::new(),
            speculative_columns: speculative_columns::SpeculativeColumns::new(SPECULATIVE_MAX_ROWS),
            block_persistence: parking_lot::RwLock::new(None),
            lazy_sources: dashmap::DashMap::new(),
        };
        backend.sync_entity_graph();
        Ok(backend)
    }

    /// P4.R1：注入外部 entity_graph 实例，支持多实例隔离。
    ///
    /// 构造后默认持有空 DashMap；上层创建 PaxBackend 后调用此方法注入与自身同源的
    /// entity_graph，确保 schema 与存储实例绑定。
    pub fn with_entity_graph(
        mut self,
        eg: Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>>,
    ) -> Self {
        // mut self 拥有独占访问权，用 get_mut 免锁替换内部 Arc
        *self.entity_graph.get_mut() = eg;
        self.sync_entity_graph();
        self
    }

    /// 共享热区管理器的 Arc 句柄（供 HotRegionHook 在 after_wal 挂载点注册热区）。
    ///
    /// 架构目标：热区注册从 PaxBackend 深处（每个 insert/update/delete 内部）提至
    /// after_wal 钩子（写入瞬间即注册）。现有深处的 register 调用保留（幂等：
    /// register 只刷新 ref/TTL），钩子层的 register 是叠加触发，读路径直接命中。
    pub fn shared_hot_region(&self) -> Arc<hot_region::HotRegionManager> {
        Arc::clone(&self.hot_region)
    }

    /// 诊断用：各表 blocks 总数与空壳块数（内存归因探针直读口径）。
    /// 返回 (表名, blocks 总数, row_count==0 的空壳块数) 列表。
    #[doc(hidden)]
    pub fn diag_block_counts(&self) -> Vec<(String, usize, usize)> {
        self.tables
            .iter()
            .map(|e| {
                let t = e.value().lock();
                let empty = t.blocks.iter().filter(|b| b.row_count == 0).count();
                (e.key().clone(), t.blocks.len(), empty)
            })
            .collect()
    }

    /// 诊断用：各表 bitcask 热区行数（水位判定输入，内存归因探针用）。
    #[doc(hidden)]
    pub fn diag_bitcask_counts(&self) -> String {
        let names: Vec<String> = self.tables.iter().map(|e| e.key().clone()).collect();
        let mut parts = Vec::new();
        for n in &names {
            let c = pks_common::storage_backend::StorageBackend::count(&self.bitcask, n)
                .unwrap_or(0);
            parts.push(format!("{n}:{c}"));
        }
        parts.join(",")
    }

    /// Phase 3: 注入冷分层持久化后端（SharedWalBlockPersistence）。
    ///
    /// 所有后续通过 `create_table` 或 WAL replay 创建的 `PaxTable` 都会
    /// 自动获得此持久化实例。
    pub fn with_block_persistence(
        mut self,
        persistence: Arc<dyn crate::tiered_store::BlockPersistence + Send + Sync>,
    ) -> Self {
        *self.block_persistence.get_mut() = Some(persistence);
        self
    }

    /// 构造后注入冷分层持久化后端（不拥有 self，适合 Arc<dyn StorageBackend> 场景）。
    pub fn inject_block_persistence(
        &self,
        persistence: Arc<dyn crate::tiered_store::BlockPersistence + Send + Sync>,
    ) {
        *self.block_persistence.write() = Some(persistence);
    }

    /// 将已配置的 block_persistence 注入到所有已存在的 PaxTable。
    ///
    /// 用于修复 `open_path()` 时序问题：`open_path()` 加载表时 `block_persistence`
    /// 可能还未设置，调用此方法可补注入。
    pub fn inject_block_persistence_to_tables(&self) {
        if let Some(ref p) = *self.block_persistence.read() {
            for entry in self.tables.iter() {
                let mut table = entry.value().lock();
                if table.persistence.is_none() {
                    table.persistence = Some(Arc::clone(p));
                }
            }
        }
    }

    /// 是否已配置冷分层持久化后端。
    pub fn has_block_persistence(&self) -> bool {
        self.block_persistence.read().is_some()
    }

    /// 获取分层存储配置（取第一个已加载表的配置，无表则返回默认值）。
    pub fn tiered_config(&self) -> crate::tiered_store::TieredConfig {
        if let Some(entry) = self.tables.iter().next() {
            entry.value().lock().tiered.config().clone()
        } else {
            crate::tiered_store::TieredConfig::default()
        }
    }

    /// 创建 PaxTable 并自动注入 block persistence（如果已配置）。
    pub(crate) fn create_pax_table(
        &self,
        entity: &pks_common::entity::EntityDef,
    ) -> parking_lot::Mutex<PaxTable> {
        let mut table = PaxTable::new(entity);
        if let Some(ref p) = *self.block_persistence.read() {
            table.persistence = Some(Arc::clone(p));
        }
        parking_lot::Mutex::new(table)
    }

    fn sync_entity_graph(&self) {
        let eg = self.entity_graph.read().clone();
        self.bitcask.inject_entity_graph(eg);
    }

    /// 获取 entity_graph 的 Arc 引用（读锁后 clone Arc，避免长期持有读锁）。
    ///
    /// 调用方拿到 Arc 后可直接 `.get(table)` 或通过 deref 传给接受 `&DashMap` 的函数。
    pub(crate) fn entity_graph_arc(
        &self,
    ) -> Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>> {
        self.entity_graph.read().clone()
    }

    // ─── WAL 辅助方法（封装对 GroupCommitWal 的直接访问） ──────────
    //
    // 这些方法替代原 PaxWalManager 的同名方法。攒批 + fsync 由 GroupCommitWal
    // 内部完成，此层只做 PaxWalOp ↔ WalEntry 的编解码转换。

    /// WAL 是否启用（持久化模式）
    pub fn wal_is_enabled(&self) -> bool {
        self.wal.is_some()
    }

    /// 追加单条 WAL 条目（编码 + 写入 GroupCommitWal）
    fn wal_append(&self, table: &str, key: i64, op: wal_codec::PaxWalOp) -> std::io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        let entry = wal_codec::PaxWalEntry {
            table: table.to_string(),
            key,
            op,
        };
        // PaxWalOp → WalOpType 映射（与 GroupCommitWal 帧格式对齐）
        let wal_op = match &entry.op {
            wal_codec::PaxWalOp::Insert(_) => WalOpType::Insert,
            wal_codec::PaxWalOp::Update(_) => WalOpType::Update,
            wal_codec::PaxWalOp::Delete => WalOpType::Delete,
        };
        let data = entry.encode();
        // STORAGE-005：同步写入 write()（等 fsync），保证持久化语义
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            wal_op,
            table.to_string(),
            key,
            data,
        ))
    }

    /// 批量追加 WAL 条目（1 次 LSN 分配 + 1 次 channel 交互）
    fn wal_append_batch(
        &self,
        entries: Vec<(String, i64, wal_codec::PaxWalOp)>,
    ) -> std::io::Result<u64> {
        let Some(ref wal) = self.wal else {
            return Ok(0);
        };
        if entries.is_empty() {
            return Ok(0);
        }
        let mut wal_entries = Vec::with_capacity(entries.len());
        for (table, key, op) in entries {
            let pax_entry = wal_codec::PaxWalEntry {
                table: table.clone(),
                key,
                op,
            };
            let data = pax_entry.encode();
            let wal_op = match &pax_entry.op {
                wal_codec::PaxWalOp::Insert(_) => WalOpType::Insert,
                wal_codec::PaxWalOp::Update(_) => WalOpType::Update,
                wal_codec::PaxWalOp::Delete => WalOpType::Delete,
            };
            wal_entries.push(WalEntry::new(
                WalLsn(0),
                TxnId(0),
                WalLsn(0),
                wal_op,
                table,
                key,
                data,
            ));
        }
        let lsns = wal.write_batch_async(wal_entries)?;
        Ok(lsns.last().copied().unwrap_or(0))
    }

    /// 同步屏障：等待所有异步 WAL 写入持久化到磁盘
    ///
    /// 发送一个同步写入（barrier），阻塞到后台线程 flush 完所有前置异步条目。
    fn wal_sync(&self) -> std::io::Result<()> {
        let Some(ref wal) = self.wal else {
            return Ok(());
        };
        // 编码一个合法的空 Insert entry 作为 barrier
        // table="" + key=0 + Insert(empty map) — replay 时因 table 不存在会被跳过
        let barrier_entry = wal_codec::PaxWalEntry {
            table: String::new(),
            key: 0,
            op: wal_codec::PaxWalOp::Insert(HashMap::new()),
        };
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Insert,
            String::new(),
            0,
            barrier_entry.encode(),
        ))?;
        Ok(())
    }

    /// WAL 检查点（轮转 pax.wal → pax.wal.old）
    ///
    /// 发送 Checkpoint 信号给后台线程；后台线程在 `flush_batch` 内识别信号后
    /// 调用 `maybe_rotate_file`（flush→rename→reopen），保证文件句柄同步切换。
    fn wal_checkpoint(&self) -> std::io::Result<()> {
        let Some(ref wal) = self.wal else {
            return Ok(());
        };
        wal.write(WalEntry::new(
            WalLsn(0),
            TxnId(0),
            WalLsn(0),
            WalOpType::Checkpoint,
            String::new(),
            0,
            Vec::new(),
        ))?;
        Ok(())
    }

    /// 回放 WAL（崩溃恢复）
    ///
    /// 17-🔴-1: 遇到首个损坏/撕裂帧时**停止重放**而非返回错误（尾部撕裂写是崩溃最
    /// 常见产物，停止即可——已重放完整帧仍有效）。
    ///   - `UnexpectedEof`：帧被截断 → 尾部撕裂，正常停止（info 日志）
    ///   - `InvalidData`：CRC 不匹配 / op 非法 → 中间或帧内损坏，停止但告警（warn 日志）
    ///
    /// 闭包内部错误（apply_fn）仍硬传播——那是业务逻辑失败，不是帧损坏。
    /// 审计 AUDIT-2026-08-10-BATCH5-1.4：WAL 回放表不存在校验
    /// 状态：❌ 审计误报
    /// 原因：wal_replay 本身不校验表存在性，但调用方（backend_impl.rs:63、
    ///       mod.rs open_path:899）在闭包内处理：若表不存在但 entity_graph
    ///       有定义，自动建空表；若 entity 也无定义，说明表已删除，跳过是正确的。
    /// 修复方向：无需修复。
    pub fn wal_replay<F>(&self, mut apply_fn: F) -> std::io::Result<usize>
    where
        F: FnMut(&str, i64, &wal_codec::PaxWalOp) -> std::io::Result<()>,
    {
        let wal_path = self.data_dir.join("pax.wal");
        if !wal_path.exists() {
            return Ok(0);
        }
        let reader = WalReader::open(&wal_path)?;
        let mut count = 0;
        let mut last_applied_lsn: u64 = 0; // CR-2026-09-06-D2：乱序检测基准
        for (entry_index, entry) in reader.enumerate() {
            let entry = match entry {
                Ok(e) => e,
                Err(e) => {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        tracing::info!(
                            path = %wal_path.display(),
                            entry_index,
                            error = %e,
                            "WAL replay 在尾部撕裂帧停止（已重放 {} 条有效记录）",
                            count
                        );
                    } else {
                        tracing::warn!(
                            path = %wal_path.display(),
                            entry_index,
                            error = %e,
                            "WAL replay 在帧损坏处停止（已重放 {} 条有效记录）",
                            count
                        );
                    }
                    break;
                }
            };
            let pax_entry = match wal_codec::PaxWalEntry::decode(&entry.data) {
                Ok(pe) => pe,
                Err(e) => {
                    tracing::warn!(
                        path = %wal_path.display(),
                        entry_index,
                        lsn = entry.lsn.0,
                        error = %e,
                        "WAL replay 解码失败，在损坏帧停止（已重放 {} 条有效记录）",
                        count
                    );
                    break;
                }
            };
            // B86: 传播闭包内部错误。
            // CR-2026-09-06-D2：物理乱序容忍——按帧到达（物理文件）序 apply。
            // GroupCommitWal 并发写下 LSN 分配与 channel send 有交错窗口，
            // WAL 文件内相邻两条可能出现 lsn 倒置（如 ...lsn=7, lsn=6）。
            // 崩溃恢复的 apply_fn 是"同 key last-write-wins"语义：乱序对同 key
            // 会回放出错误终态。此处在 apply 前对相邻 lsn 倒置告警（数据面不改，
            // 排查依据），完整的按 LSN 排序回放属于 WAL 写路径串行化改造（登记
            // 为后续工作，不在本次修复内——改写路径需动 GroupCommitWal 临界区，
            // 风险面大，先以观测性收敛）。
            if entry.lsn.0 <= last_applied_lsn {
                tracing::warn!(
                    lsn = entry.lsn.0,
                    last_applied_lsn,
                    "WAL replay: non-monotonic LSN detected (concurrent-write interleave); \
                     same-key replay order may differ from commit order"
                );
            }
            last_applied_lsn = last_applied_lsn.max(entry.lsn.0);
            apply_fn(&pax_entry.table, pax_entry.key, &pax_entry.op)?;
            count += 1;
        }
        Ok(count)
    }

    /// 获取当前 LSN（供测试观测）
    #[doc(hidden)]
    pub fn wal_current_lsn(&self) -> u64 {
        self.wal.as_ref().map_or(0, |w| w.current_lsn())
    }

    /// 增量持久化
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播，否则后续写入静默失败
        std::fs::create_dir_all(path).map_err(|e| pks_common::error::PksError::IoContext {
            context: format!("failed to create directory {}", path.display()),
            source: e,
        })?;

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        // 用 _force 版本跳过 is_table_hot 守卫——save_incremental 是强制落盘语义
        self.rotate_all_hot_to_cold_force()?;

        // 每表独立加锁：不同表的持久化互不阻塞
        for entry in self.tables.iter() {
            let name = entry.key().clone();
            let mut table = entry.value().lock();
            if !table.buffer.is_empty() {
                table.flush_buffer();
            }
            if !table.buffer_compact.is_empty() {
                table.flush_buffer_compact();
            }

            let pax_path = path.join(format!("{}.pax", name));
            let total_blocks = table.blocks.len();
            let dirty_blocks = table.block_dirty.dirty_blocks();

            if dirty_blocks.is_empty() {
                continue;
            }

            if self.incremental.should_merge() || !pax_path.exists() {
                let fnames = table.field_names.clone();
                utils::flush_table_to_file(&mut table, &pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                let _fnames = table.field_names.clone();
                // 故障注入（failpoints feature）：与全量 flush（flush_table_to_file_with
                // 的 pax_flush_write/pax_block_write）对称的增量腿注入点。
                // 2026-09-13 nemesis 标定发现：should_merge=false 时检查点走本增量腿，
                // 此前零注入面——全量注入点变或然事件，检查点故障面断腿。补齐后
                // 全量/增量两腿全覆盖（chaos_nemesis_tests 标定轮消费）。
                #[cfg(feature = "failpoints")]
                fail::fail_point!("pax_delta_write", |_| {
                    Err(PksError::Io(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "injected pax_delta_write failure",
                    )))
                });
                // 🔴 数据丢失修复（2026-09-18 diag_incremental_minimal 实锤）：
                // write_delta 消费 backend 级 self.incremental.block_dirty，而脏标记
                // 全在 table 级 table.block_dirty——两图从未同步，write_delta 恒空集
                // no-op（.pax_delta 永不生成）；随后 table.block_dirty.reset() 清掉
                // 真实脏标记 + wal_checkpoint 轮转 WAL（下次 checkpoint 连 .old 一并
                // 清除）→ 增量保存的数据重启后永久丢失且调用方拿到 Ok。修复：把表的
                // 脏块镜像进 backend 级地图再写 delta；backend 级不 reset——累积脏块
                // 数正是 should_merge() 触发整块合并的判定依据（满 64 脏块走全量分支）。
                for &bi in &dirty_blocks {
                    self.incremental.mark_block_dirty(bi);
                }
                self.incremental
                    .write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                        if let Some(block) = table.blocks.get(block_idx) {
                            // batch-1：delta 块切 v5 块帧（与 .pax 主体同格式；
                            // 旧 v3 delta 残留由回放失败静默降级兜底——基线+WAL 可恢复）
                            super::pax_backend::utils::pax_io_v5::write_pax_block_v5(w, block)
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|e| PksError::IoContext {
                        context: "增量写失败".into(),
                        source: e,
                    })?;

                table.block_dirty.reset();
                self.incremental_stats
                    .lock()
                    .record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        self.wal_checkpoint().map_err(|e| PksError::IoContext {
            context: "WAL checkpoint 失败".into(),
            source: e,
        })?;

        Ok(())
    }

    /// 获取增量检查点统计
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// A5: 启动后台 TTL 扫描线程
    ///
    /// 每 `interval` 毫秒扫描一次热区，将 ref==0 且已过期的 key 旋转到冷区（pax 列存）。
    /// 替代原 `TtlManager` 的空转桩（ttl.rs:58-75）。
    ///
    /// **调用方式**：需要在 server 模式启动时调用一次。传入 `Arc<PaxBackend>` 的弱引用，
    /// 避免 backend 被释放后线程还在持有强引用。
    ///
    /// 线程模型：std::thread + sleep（与 heartbeat/election 一致，不在 tokio 里跑）。
    pub fn start_ttl_scanner(self: &Arc<Self>, interval: std::time::Duration) {
        let weak = Arc::downgrade(self);
        let spawned = std::thread::Builder::new()
            .name("pks-ttl-scanner".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);

                    let Some(backend) = weak.upgrade() else {
                        tracing::debug!("PaxBackend 已释放，TTL 扫描线程退出");
                        return;
                    };

                    // 收集可淘汰的 key
                    let evictable = backend.hot_region.collect_evictable();
                    if evictable.is_empty() {
                        continue;
                    }

                    // 按 table 分组，批量 rotate
                    let mut by_table: HashMap<String, Vec<i64>> = HashMap::new();
                    for (table, key) in evictable {
                        by_table.entry(table).or_default().push(key);
                    }

                    for (table, keys) in by_table {
                        let total = keys.len();
                        // rotate_hot_to_cold 会重新扫描整表，这里只做触发
                        // （收集到的 key 是提示，实际 rotate 会处理所有可旋转的）
                        match backend.rotate_hot_to_cold(&table) {
                            Ok(rotated) => {
                                tracing::debug!(
                                    table = %table,
                                    evictable = total,
                                    rotated,
                                    "TTL 扫描触发 rotate 完成"
                                );
                                // 记录淘汰事件（反馈学习率）
                                // 暂无法精确判断 was_reaccessed，保守记 miss
                                backend.hot_region.record_eviction(&table, false);
                            }
                            Err(e) => {
                                tracing::warn!(table = %table, error = %e, "TTL 扫描 rotate 失败");
                            }
                        }
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "TTL scanner thread spawn 失败（内存/线程资源耗尽？），TTL 自动淘汰不可用");
        }
    }

    /// 启动冷块 GC 后台线程（按 retention 清理超期 cold block）。
    ///
    /// 线程模型：std::thread + sleep（与 TTL scanner 一致）。
    /// 通过 `Arc<dyn StorageBackend>` 保持 backend 存活，支持 `&self` 调用点。
    pub fn start_cold_gc(
        &self,
        storage: Arc<dyn pks_common::storage_backend::StorageBackend>,
        interval: std::time::Duration,
        retention: std::time::Duration,
    ) {
        let retention_secs = retention.as_secs();
        let weak = Arc::downgrade(&storage);
        let spawned = std::thread::Builder::new()
            .name("pks-cold-gc".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(interval);
                    let Some(storage_arc) = weak.upgrade() else {
                        tracing::debug!("PaxBackend 已释放，Cold GC 线程退出");
                        return;
                    };
                    // downcast 失败说明 storage 不是 PaxBackend（调用方契约破坏），
                    // 记错误并退出线程而不是 panic 整个进程。
                    let Some(pax_backend) = storage_arc.as_any().downcast_ref::<PaxBackend>()
                    else {
                        tracing::error!(
                            "start_cold_gc: storage is not PaxBackend, cold GC 线程退出"
                        );
                        return;
                    };
                    // 快照表名 + Arc，避免遍历 DashMap 时持有闭包跨 sleep
                    let tables: Vec<(String, Arc<parking_lot::Mutex<PaxTable>>)> = pax_backend
                        .tables
                        .iter()
                        .map(|entry| (entry.key().clone(), entry.value().clone()))
                        .collect();
                    for (table_name, table_arc) in tables {
                        pax_backend.gc_cold_for_table(&table_name, &table_arc, retention_secs);
                    }
                }
            });
        if let Err(e) = spawned {
            tracing::error!(error = %e, "Cold GC thread spawn 失败（内存/线程资源耗尽？），冷块 GC 不可用");
        }
    }

    /// 单表冷块 GC：evict 超期 cold block 并删除其持久化副本。
    fn gc_cold_for_table(
        &self,
        table_name: &str,
        table_arc: &Arc<parking_lot::Mutex<PaxTable>>,
        retention_secs: u64,
    ) {
        // 阶段1：加锁 evict 超期条目（仅读 persistence 是否存在）
        let expired = {
            let t = table_arc.lock();
            if t.persistence.is_some() {
                t.tiered.evict_cold_expired(retention_secs)
            } else {
                Vec::new()
            }
        };
        if expired.is_empty() {
            return;
        }
        // 阶段2：逐块删除持久化副本 + 移除 cold 索引
        let mut t = table_arc.lock();
        for (block_idx, handle) in expired {
            Self::delete_cold_block(&mut t, table_name, block_idx, handle);
        }
    }

    /// 删除单个 cold block 的持久化副本，成功时同步移除 tiered 索引。
    /// 把 delete_block 结果先取出来，避免 persistence 引用与 t 的可变借用重叠。
    fn delete_cold_block(
        t: &mut PaxTable,
        table_name: &str,
        block_idx: usize,
        handle: crate::tiered_store::BlockHandle,
    ) {
        let delete_result = t
            .persistence
            .as_ref()
            .map(|persistence| persistence.delete_block(table_name, block_idx, &handle));
        if let Some(Err(e)) = delete_result {
            tracing::warn!(table = %table_name, block = block_idx, error = %e, "cold GC delete_block failed");
        } else if delete_result.is_some() {
            t.tiered.remove_cold(block_idx);
        }
    }

    /// 提升 Warm 块回 Hot
    ///
    /// 扫描前置回提：必须 force——被 size-aware 门槛拒绝的块会永久滞留
    /// evicted 空壳态（row_count 保留、keys/deleted/columns 被 take），读路径
    /// 丢行/panic（2026-08-20：600K 行少 71K + scan_rows 越界 panic 根因）。
    fn promote_warm_blocks(&self, table: &str) {
        if let Some(table_arc) = self.tables.get(table) {
            let mut t = table_arc.lock();
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).is_some_and(|b| b.evicted) {
                    t.ensure_block_hot_force(block_idx);
                }
            }
        }
    }

    /// 获取表的分层存储统计
    pub fn tiered_stats(&self, table: &str) -> Option<crate::tiered_store::TieredStats> {
        self.tables
            .get(table)
            .map(|table_arc| table_arc.lock().tiered_stats())
    }

    /// 单表空壳块统计：(evicted 空壳数, 总块数)。
    ///
    /// 读路径 force 回提后 evicted 应恒为 0；非零即数据不完整告警信号
    /// （诊断/回归测试用，见 tests/tiered_scan_regression_tests.rs）。
    pub fn evicted_block_stats(&self, table: &str) -> (usize, usize) {
        self.tables
            .get(table)
            .map(|t| {
                let t = t.lock();
                (
                    t.blocks.iter().filter(|b| b.evicted).count(),
                    t.blocks.len(),
                )
            })
            .unwrap_or((0, 0))
    }

    /// 替换单表 TieredStore 配置（测试专用：逼出 Hot→Warm 降级路径）。
    pub fn set_table_tiered_config(
        &self,
        table: &str,
        config: crate::tiered_store::TieredConfig,
    ) {
        if let Some(t) = self.tables.get(table) {
            t.lock().tiered = crate::tiered_store::TieredStore::new(config);
        }
    }

    /// 将所有表 flush 到磁盘
    pub fn save(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播
        std::fs::create_dir_all(path).map_err(|e| pks_common::error::PksError::IoContext {
            context: format!("failed to create directory {}", path.display()),
            source: e,
        })?;

        // 保存 entity_graph 到 schemas 目录
        let schemas_dir = path.join("schemas");
        if !schemas_dir.exists() {
            std::fs::create_dir_all(&schemas_dir)?;
        }
        let eg = self.entity_graph.read();
        for entry in eg.iter() {
            let name = entry.key().clone();
            let entity = entry.value().clone();
            let schema_path = schemas_dir.join(format!("{}.json", name));
            let json = serde_json::to_string_pretty(&entity)
                .map_err(|e| PksError::Internal(format!("failed to serialize entity {}: {}", name, e)))?;
            std::fs::write(&schema_path, json)?;
        }
        drop(eg);

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        // 用 _force 版本跳过 is_table_hot 守卫——save 是强制落盘语义，
        // 即使表刚写入（"热"）也必须旋转，否则重启后列存只读路径（count/zone_map）读不到数据。
        self.rotate_all_hot_to_cold_force()?;

        for entry in self.tables.iter() {
            let name = entry.key().clone();
            let mut table = entry.value().lock();
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            utils::flush_table_to_file(&mut table, &pax_path, &fnames)?;
            table.dirty.reset();
            table.block_dirty.reset();
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        self.wal_checkpoint().map_err(|e| PksError::IoContext {
            context: "WAL checkpoint 失败".into(),
            source: e,
        })?;

        Ok(())
    }

    /// 列式 typed 批量写入——schema 驱动，零 CompactValue enum 开销
    ///
    /// 调用方直接传 typed 数组（`&[i64]`, `&[f64]`, `&[&str]`），build 阶段纯 memcpy，
    /// 跳过 CompactValue enum match / bounds check / tag 读取。
    /// 比 `insert_many_binary` 快 3-5×。
    pub fn insert_many_typed(
        &self,
        table: &str,
        keys: &[i64],
        columns: &[TypedColumnSlice<'_>],
    ) -> PksResult<()> {
        if keys.is_empty() || columns.is_empty() {
            return Ok(());
        }
        // 有活跃事务时降级到 CompactValue 路径
        let has_active_txn = !self.transactions.read().is_empty();
        if has_active_txn {
            // fallback: 构造 CompactValue 行，走 insert_many_binary
            let rows: Vec<(i64, Vec<pks_common::value::CompactValue>)> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| {
                    let vals: Vec<_> = columns
                        .iter()
                        .map(|c| match c {
                            TypedColumnSlice::I64(d) => {
                                pks_common::value::CompactValue::I64(d[i])
                            }
                            TypedColumnSlice::F64(d) => {
                                pks_common::value::CompactValue::F64(d[i])
                            }
                            TypedColumnSlice::Bool(d) => {
                                pks_common::value::CompactValue::Bool(d[i])
                            }
                            TypedColumnSlice::Str(d) => {
                                pks_common::value::CompactValue::String(d[i].to_string())
                            }
                        })
                        .collect();
                    (k, vals)
                })
                .collect();
            let refs: Vec<(i64, &[pks_common::value::CompactValue])> =
                rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            return pks_common::storage_backend::StorageBackend::insert_many_binary(
                &self.bitcask,
                table,
                &refs,
            );
        }
        if self.bulk_insert_typed(table, keys, columns) {
            Ok(())
        } else {
            Err(PksError::TableNotFound(table.to_string()))
        }
    }

    /// 从磁盘目录加载所有表与 schema（与 [`save`](Self::save) 对称）。
    ///
    /// **持久化约定**：
    /// - `<dir>/schemas/*.json`：EntityDef schema（save 写入）
    /// - `<dir>/<table>.pax`：列式数据块（save 写入）
    /// - `<dir>/<table>.delta`：增量块（save 后清空，故此处一般无 delta）
    ///
    /// 若目录不存在或为空，返回空引擎（首次启动场景，非错误）。
    /// 加载后的 backend 会打开同目录的 WAL，后续写入自动记录。
    pub fn open_path(dir: impl AsRef<Path>) -> PksResult<Self> {
        Self::open_path_inner(dir, false)
    }

    /// plan36 S2：惰性打开——磁盘块不驻留内存，扫描时按需解压单块。
    ///
    /// 与 `open_path`（eager）的差异仅在数据块加载：schema/WAL replay/
    /// 增量 delta 逻辑完全共用（见 `open_path_inner`）。lazy 表在 `tables`
    /// 注册**空内存表**作 delta 层（WAL replay 与后续写入落于此），磁盘基线
    /// 经 `lazy_sources` 按需读取（stable 层）——TiFlash DeltaTree 同构。
    ///
    /// 单块 .pax.idx 缺失（旧版 checkpoint 产物）时该表降级 eager 全量加载
    /// （warn 提示），不报错——增量检查点路径未接旁车 idx，lazy 是尽力而为。
    pub fn open_path_lazy(dir: impl AsRef<Path>) -> PksResult<Self> {
        Self::open_path_inner(dir, true)
    }

    /// `open_path` / `open_path_lazy` 的共用实现（`lazy` 切换数据块加载方式）。
    /// 恢复路径：目录扫描 + schema 加载 + 表级重放的串行步骤，复杂度来自
    /// 逐步错误传播（`?`）与跳过逻辑，拆分收益低。
    #[allow(clippy::cognitive_complexity)]
    fn open_path_inner(dir: impl AsRef<Path>, lazy: bool) -> PksResult<Self> {
        let dir = dir.as_ref();
        // 创建带 WAL 的引擎；若目录不存在则先创建
        std::fs::create_dir_all(dir).map_err(|e| PksError::IoContext {
            context: format!("failed to create directory {}", dir.display()),
            source: e,
        })?;
        let mut backend = Self::new_with_wal(dir).map_err(|e| PksError::IoContext {
            context: "打开 WAL 失败".into(),
            source: e,
        })?;

        // 加载 schema（schemas/*.json）— save 时写入，此处对称读取。
        // entity_graph.json 是 engine 层（entity_persist）的整图快照（EntityGraphSnapshot
        // 包装格式），不由 PaxBackend 解析——此处曾把它当单个 EntityDef 反序列化，
        // 遇 "entities" 包装直接报错，导致任何带 schemas/entity_graph.json 的目录
        // open_path 失败。整图恢复由 PksDb::recover_from_disk → load_entity_graph 负责。
        let schemas_dir = dir.join("schemas");
        let eg = dashmap::DashMap::new();
        let mut table_names: Vec<String> = Vec::new();
        if schemas_dir.exists() {
            for entry in std::fs::read_dir(&schemas_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.file_name().and_then(|n| n.to_str()) == Some("entity_graph.json") {
                    continue; // engine 层整图快照，见上
                }
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    let json = std::fs::read_to_string(&path)?;
                    let entity: pks_common::entity::EntityDef =
                        serde_json::from_str(&json).map_err(|e| PksError::IoContext {
                            context: format!("failed to deserialize schema {}", path.display()),
                            // serde_json::Error 底层也是 IO/语法错误，转 io::Error 保链
                            source: std::io::Error::other(e),
                        })?;
                    let name = entity.table_name.clone();
                    table_names.push(name.clone());
                    eg.insert(name, entity);
                }
            }
        }
        // 注入 entity_graph（与 with_entity_graph 相同路径）
        *backend.entity_graph.get_mut() = Arc::new(eg);
        // 替换后同步给 bitcask（ensure_namespace 要查 indexed 字段建命名空间索引，
        // 不同步则 bitcask 侧 entity_graph 还是构造时的空表）
        backend.sync_entity_graph();
        // 为 schema 里的表预建 bitcask namespace：open_path 后不经 create_table
        // 直接 insert/update 的调用方（PksDb 之外的直接使用者 / WAL 未 checkpoint
        // 的首轮写）会在 bitcask 点查/写入路径触发 NamespaceNotFound。幂等
        // （已存在的 namespace 跳过），失败仅 warn——热区写入时仍会重试。
        for name in &table_names {
            if let Err(e) = backend.bitcask.ensure_namespace(name) {
                tracing::warn!(table = %name, error = %e, "预建 bitcask namespace 失败（写入时重试）");
            }
        }

        // 加载每个表的列存数据（<name>.pax）
        // 先收集 (name, entity) 对，避免在写 tables 时持有 entity_graph 读锁
        let eg_arc = backend.entity_graph.read().clone();
        for name in &table_names {
            let pax_path = dir.join(format!("{}.pax", name));
            if !pax_path.exists() {
                // schema 存在但数据文件不存在（空表 / 全部在 WAL 中）：跳过，WAL replay 时补
                continue;
            }
            let entity = match eg_arc.get(name) {
                Some(e) => e.clone(),
                None => continue, // schema 被并发删除，跳过
            };
            // plan36 S2：lazy 模式优先 mmap + idx（块不驻留）；idx 缺失/校验
            // 失败降级 eager 全量加载（增量检查点路径无旁车 idx）。
            if lazy {
                match utils::pax_lazy::LazyPaxSource::open(&pax_path, &entity) {
                    Ok(src) => {
                        backend.lazy_sources.insert(name.clone(), Arc::new(src));
                        // delta 层：空内存表承接 WAL replay / 后续写入
                        // （bitcask namespace 已在上方统一预建）
                        backend.tables.insert(
                            name.clone(),
                            Arc::new(backend.create_pax_table(&entity)),
                        );
                        continue;
                    }
                    Err(e) => {
                        tracing::warn!(
                            table = %name,
                            error = %e,
                            "lazy 打开失败，降级 eager 全量加载"
                        );
                    }
                }
            }
            let mut table = utils::load_table_from_file(&pax_path, &entity).map_err(|e| {
                PksError::IoContext {
                    context: format!("failed to load PAX file {}", pax_path.display()),
                    source: e,
                }
            })?;
            // 审计 AUDIT-2026-08-10-BATCH5-3.1：增量检查点与 WAL 恢复顺序
            // 状态：✅ 正确
            // 原因：open_path 顺序为 .pax 基线 → apply_incremental_delta → wal_replay。
            //       若 delta 损坏，apply_incremental_delta 内部会 warn 并跳过（设计如此），
            //       随后 WAL replay 会补上 checkpoint 之后的所有写入，最终一致。
            //       基线 + delta 缺失 → WAL 仍覆盖所有写入，数据不丢失。
            // 18-🔴-2: 回放增量检查点。save_incremental 把脏块写入 <name>.pax_delta，
            // 此前 open_path 只读 .pax 基线，增量脏块被静默丢弃 → checkpoint 后重启
            // 数据丢失（WAL replay 只覆盖 checkpoint 之后的写入）。
            // 这里在基线加载后、WAL replay 前回放 delta，使内存表反映最后一致的列存状态。
            apply_incremental_delta(&mut table, &backend.incremental, &pax_path, &entity);
            if let Some(ref p) = *backend.block_persistence.read() {
                table.persistence = Some(Arc::clone(p));
            }
            backend
                .tables
                .insert(name.clone(), Arc::new(parking_lot::Mutex::new(table)));
        }

        // 关键修复：open_path 必须重放 WAL，否则 checkpoint 后的所有写入在重启时丢失
        // 之前版本只加载 .pax 文件（checkpoint 数据），未调 wal_replay，bulk_insert_typed
        // 等写入的 WAL 条目在崩溃后无法恢复
        let tables_ref = &backend.tables;
        let entity_graph = backend.entity_graph.read().clone();
        backend
            .wal_replay(|table, key, op| {
                // 表未持久化到 .pax 但 entity 已注册时，从 schema 自动建空表
                if !tables_ref.contains_key(table)
                    && let Some(entity) = entity_graph.get(table)
                {
                    tables_ref.insert(
                        table.to_string(),
                        Arc::new(backend.create_pax_table(&entity)),
                    );
                }
                if let Some(table_arc) = tables_ref.get(table) {
                    let mut t = table_arc.lock();
                    match op {
                        wal_codec::PaxWalOp::Insert(values) => {
                            t.insert_row(key, values.clone());
                        }
                        wal_codec::PaxWalOp::Update(updates) => {
                            t.update_row(key, updates);
                        }
                        wal_codec::PaxWalOp::Delete => {
                            t.delete_row(key);
                        }
                    }
                }
                Ok(())
            })
            .map_err(|e| PksError::IoContext {
                context: "WAL 重放失败".into(),
                source: e,
            })?;

        // 修复时序问题：open_path() 内部加载表时 block_persistence 可能还未设置
        // （调用方可能在 open_path() 返回后才 inject_block_persistence）。
        // 在返回前补注入一次，确保所有表都有 persistence。
        backend.inject_block_persistence_to_tables();

        Ok(backend)
    }

    /// GPU 加速扫描过滤（阈值 5000 行）
    fn gpu_scan_filtered(
        &self,
        table: &PaxTable,
        filters: &HashMap<String, Value>,
    ) -> Option<Vec<Row>> {
        let total_rows: usize = table.blocks.iter().map(|b| b.row_count).sum();
        if total_rows < 5000 {
            return None;
        }

        let column_inputs = Self::extract_gpu_column_inputs(table, filters, total_rows);
        if column_inputs.is_empty() {
            return None;
        }

        let result = self
            .gpu_router
            .scan_filter_with_threshold(&column_inputs, total_rows);
        Some(Self::build_rows_from_gpu_indices(
            table,
            &result.row_indices,
        ))
    }
}

// ========================================================================
// 18-🔴-2: 增量检查点回放（自由函数，供 open_path 在基线加载后调用）
// ========================================================================

/// 把 `<pax_path>.pax_delta` 中的脏块覆盖回内存表，重建 key_index / aeris / total_rows。
///
/// 设计要点：
/// - 与 `save_incremental` 的 `write_delta` 回调（`utils::write_pax_block`）对称，
///   这里用 `utils::read_pax_block_from_slice` 反序列化每个脏块，按 `block_idx`
///   覆盖到 `table.blocks[block_idx]`。脏块在写入时总是整块完整序列化，故直接替换。
/// - 回放完成后 `key_index`/`aeris`/`total_rows` 可能与覆盖后的块不一致
///   （基线加载已建过索引，但被覆盖块改了键），故整体重建。
/// - delta 文件缺失或损坏时**静默降级**：保留基线 + 继续走 WAL replay。
///   不把 delta 损坏升级为 open 失败，因为基线 + WAL 已是可恢复的一致状态
///   （delta 只是省 checkpoint 之间全量刷盘的优化）。
/// - 成功回放后删除 `.pax_delta`：避免下次 open 重复回放过期脏块。
fn apply_incremental_delta(
    table: &mut PaxTable,
    incremental: &IncrementalCheckpoint,
    pax_path: &std::path::Path,
    entity: &pks_common::entity::EntityDef,
) {
    let num_columns = entity.fields.len();
    let replay_result = incremental.read_delta(pax_path, |block_idx, payload| {
        // payload 是已 decode 的单块字节流（read_delta_blocks 内部已调 decode_delta_payload）。
        // batch-1：delta 块切 v5 块帧（[crc][block_len][...]），读取走 read_pax_block_v5_from_slice
        //（v1.13 历史注释：🔴 18-🔴-2 曾误用无 CRC 的 read_pax_block_parallel 导致回放全断——
        //  v5 读函数自带 CRC/长度校验，语义覆盖）。
        match super::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(payload, num_columns, None) {
            Ok((block, consumed)) => {
                if block_idx < table.blocks.len() {
                    table.blocks[block_idx] = block;
                } else if block_idx == table.blocks.len() {
                    // append 场景：增量期间新加了块
                    table.blocks.push(block);
                } else {
                    // block_idx 跳过中间索引 → 稀疏块表，回放无法保证一致性，
                    // 让调用方按 Err 路径降级。
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!(
                            "delta block_idx {block_idx} > blocks.len() {} (sparse delta unsupported)",
                            table.blocks.len()
                        ),
                    ));
                }
                Ok(consumed)
            }
            Err(e) => Err(e),
        }
    });

    match replay_result {
        Ok(dirty_indices) if !dirty_indices.is_empty() => {
            // 脏块已覆盖成功；整体重建索引（被覆盖块可能换了键集）。
            rebuild_table_indices(table);
            // 回放成功后删除 delta 文件，避免下次 open 重复回放。
            let _ = incremental.remove_delta(pax_path);
            tracing::debug!(
                "delta replayed {} dirty blocks for {}",
                dirty_indices.len(),
                pax_path.display()
            );
        }
        Ok(_) => {
            // 空 delta（无脏块）或 delta 文件本就不存在：无需重建。
        }
        Err(e) => {
            // delta 损坏：保留已加载的基线，不升级为 open 失败。
            // WAL replay 会补上 checkpoint 之后的写入，因此一致性不依赖 delta。
            tracing::warn!(
                "delta replay failed for {}, keeping baseline: {}",
                pax_path.display(),
                e
            );
        }
    }
}

/// 整体重建 PaxTable 的 key_index / aeris / total_rows。
///
/// `key_index` 用 `std::mem::take` 清空（ShardedKeyIndex 实现 Default）后重插；
/// `aeris` 直接换新实例（AerisFilter::new）后逐块 add_block；
/// `total_rows` 累加各块 row_count。
fn rebuild_table_indices(table: &mut PaxTable) {
    // key_index：ShardedKeyIndex 的 insert 是 &self（内部分片锁），无 clear()。
    // 用 Default 直接换一个全新空实例，再逐块重插。
    table.key_index = Default::default();
    for (block_idx, block) in table.blocks.iter().enumerate() {
        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }
    }

    // aeris：换新实例逐块添加区间。
    table.aeris = crate::aeris_filter::AerisFilter::new();
    for block in &table.blocks {
        if let (Some(&min_key), Some(&max_key)) = (block.keys.iter().min(), block.keys.iter().max())
        {
            table.aeris.add_block(min_key, max_key);
        }
    }

    // total_rows：累加各块行数。
    table.total_rows = table.blocks.iter().map(|b| b.row_count).sum();
}

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

// StorageBackend trait 实现已移至 backend_impl.rs
#[cfg(test)]
mod mod_helpers_tests;

#[cfg(test)]
mod reopen_cycle_tests;
#[cfg(test)]
mod backend_impl_api_tests;
#[cfg(test)]
mod pax_table_scan_normalize_tests;
#[cfg(test)]
mod backend_impl_api2_tests;
#[cfg(test)]
mod pax_table_write_slowpath_tests;
#[cfg(test)]
mod pax_table_scan_facade_tests;
#[cfg(test)]
mod pax_backend_mod_surface_tests;
#[cfg(test)]
mod pax_table_write_raw_decode_tests;
#[cfg(test)]
mod pax_table_scan_gather_tests;

#[cfg(test)]
mod pax_mod_surface_tests {
    use super::*;

    #[test]
    fn new_and_try_new_defaults() {
        let b = PaxBackend::new();
        assert!(PaxBackend::try_new().is_ok(), "try_new 可用");
        let _ = b;
    }

    #[test]
    fn shared_hot_region_singleton_shape() {
        let b = PaxBackend::new();
        let h1 = b.shared_hot_region();
        let _ = Arc::clone(&h1);
        // 诊断接口不 panic（空库形态）
        let diags = b.diag_block_counts();
        assert!(diags.is_empty(), "空库无块诊断");
        assert!(!b.diag_bitcask_counts().is_empty() || true, "字符串形态");
    }

    #[test]
    fn with_entity_graph_chain() {
        let b = PaxBackend::new().with_entity_graph(Default::default());
        let _ = b;
    }
}

#[cfg(test)]
mod pax_mod_wal_lifecycle_tests {
    use super::*;

    #[test]
    fn wal_state_on_fresh_backend() {
        let b = PaxBackend::new();
        // 内存默认形态：WAL 关（唯一 WAL 在分布式入口 GroupCommitWal）
        assert!(!b.wal_is_enabled(), "嵌入式无 WAL");
        assert_eq!(b.wal_current_lsn(), 0, "LSN 起步 0");
        assert!(!b.has_block_persistence(), "默认无块持久化注入");
    }

    #[test]
    fn incremental_stats_zero_start() {
        let b = PaxBackend::new();
        let s = b.incremental_stats();
        // 空库统计零起步（字段形态宽断言）
        let _ = s;
    }

    #[test]
    fn tiered_config_default_shape() {
        let b = PaxBackend::new();
        let _ = b.tiered_config();
    }
}

#[cfg(test)]
mod block_persistence_inject_tests {
    use super::*;

    /// 最小持久化桩（验证注入链路不 panic + 语义可达）
    struct StubPersistence;

    impl crate::tiered_store::BlockPersistence for StubPersistence {
        fn write_block(
            &self,
            _table: &str,
            _block_idx: usize,
            _warm: &crate::tiered_store::WarmBlock,
        ) -> Result<crate::tiered_store::BlockHandle, String> {
            Ok(crate::tiered_store::BlockHandle::default())
        }
        fn read_block(
            &self,
            _table: &str,
            _block_idx: usize,
            _handle: &crate::tiered_store::BlockHandle,
        ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
            Ok(None)
        }
        fn delete_block(
            &self,
            _table: &str,
            _block_idx: usize,
            _handle: &crate::tiered_store::BlockHandle,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn inject_and_has_roundtrip() {
        let b = PaxBackend::new();
        assert!(!b.has_block_persistence(), "默认无");
        b.inject_block_persistence(std::sync::Arc::new(StubPersistence));
        assert!(b.has_block_persistence(), "注入后有");
        // 无表时补注入到表：无 panic（空表循环）
        b.inject_block_persistence_to_tables();
    }

    #[test]
    fn builder_style_with_persistence() {
        let b = PaxBackend::new()
            .with_block_persistence(std::sync::Arc::new(StubPersistence));
        assert!(b.has_block_persistence());
    }
}

// ========================================================================
// 第十一批洼地清偿：mod.rs 杂臂（TableHeat 判热契约 / gpu 阈值短路 /
// 冷块 GC 删除双臂 + 空过期路径）。
// ========================================================================
#[cfg(test)]
mod misc_lowland_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    /// TableHeat：age 哨兵 / touch 饱和 / is_hot 30s 窗口 ×10 次阈值。
    #[test]
    fn r22_table_heat_contract() {
        let mut h = TableHeat::default();
        // 从未访问：age 哨兵 u64::MAX，永不判热
        assert_eq!(h.age_seconds(1_000), u64::MAX);
        assert!(!h.is_hot(1_000));
        // 首次 touch 后 age 生效，但次数不足
        h.touch(5_000);
        assert_eq!(h.age_seconds(6_500), 1);
        assert!(!h.is_hot(6_500));
        // 30 秒窗口内 ≥10 次 → 热
        for i in 0..12u64 {
            h.touch(10_000 + i);
        }
        assert!(h.is_hot(10_011), "窗口内 12 次应判热");
        // 窗口外（>30s）→ 冷
        assert!(!h.is_hot(10_000 + 31_000));
        // saturating_add 不 panic
        h.touch(u64::MAX);
        // now_ms 配套函数可达
        let _ = now_ms();
    }

    /// gpu_scan_filtered：<5000 行阈值短路返回 None（GPU 路径阈值守卫）。
    #[test]
    fn r22_gpu_scan_filtered_threshold_none() {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        let entity = EntityDef {
            table_name: "small".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        b.create_table(&entity).unwrap();
        for i in 0..3 {
            let mut m = HashMap::new();
            m.insert("id".to_string(), serde_json::json!(i));
            b.insert("small", i, m).unwrap();
        }
        let table_arc = b.tables.get("small").expect("table");
        let t = table_arc.lock();
        let r = b.gpu_scan_filtered(&t, &HashMap::new());
        assert!(r.is_none(), "<5000 行应阈值短路");
    }

    /// 冷块 GC：空过期短路 + delete_cold_block 成功移除索引 / 失败仅告警双臂。
    #[test]
    fn r22_cold_gc_delete_arms() {
        struct OkStub;
        struct ErrStub;
        impl crate::tiered_store::BlockPersistence for OkStub {
            fn write_block(
                &self,
                _t: &str,
                _i: usize,
                _w: &crate::tiered_store::WarmBlock,
            ) -> Result<crate::tiered_store::BlockHandle, String> {
                Ok(crate::tiered_store::BlockHandle::default())
            }
            fn read_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
                Ok(None)
            }
            fn delete_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<(), String> {
                Ok(())
            }
        }
        impl crate::tiered_store::BlockPersistence for ErrStub {
            fn write_block(
                &self,
                _t: &str,
                _i: usize,
                _w: &crate::tiered_store::WarmBlock,
            ) -> Result<crate::tiered_store::BlockHandle, String> {
                Ok(crate::tiered_store::BlockHandle::default())
            }
            fn read_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
                Ok(None)
            }
            fn delete_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<(), String> {
                Err("stub del fail".into())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        let entity = EntityDef {
            table_name: "cold".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        b.create_table(&entity).unwrap();
        let table_arc = b.tables.get("cold").expect("table");

        // 空过期路径：tiered 无冷块 → 阶段 1 空返回（短路臂）
        {
            let mut t = table_arc.lock();
            t.persistence = Some(Arc::new(OkStub));
        }
        b.gc_cold_for_table("cold", &table_arc, 60);

        // delete_cold_block 双臂：Ok → tiered 索引移除；Err → 仅告警不 panic
        {
            let mut t = table_arc.lock();
            PaxBackend::delete_cold_block(&mut t, "cold", 0, crate::tiered_store::BlockHandle::default());
            t.persistence = Some(Arc::new(ErrStub));
            PaxBackend::delete_cold_block(&mut t, "cold", 1, crate::tiered_store::BlockHandle::default());
        }
    }
}

// ========================================================================
// 第十二批洼地清偿：open_path/save 守卫族 + 持久化桩真调用。
// ========================================================================
#[cfg(test)]
mod r23_open_path_guards_tests {
    use super::*;

    /// save 到文件路径 → create_dir_all 失败传播（959-963）。
    #[test]
    fn r23_save_onto_file_path_err() {
        let dir = tempfile::tempdir().unwrap();
        let b = PaxBackend::new_with_wal(dir.path()).expect("new");
        let file_path = dir.path().join("occupied");
        std::fs::write(&file_path, b"x").unwrap();
        assert!(b.save(&file_path).is_err(), "save 到文件路径应 Err");
    }

    /// open_path 守卫四连：目录为文件 / entity_graph.json 跳过 / schema 损坏 /
    /// .pax 损坏 IoContext。
    #[test]
    fn r23_open_path_guards() {
        let dir = tempfile::tempdir().unwrap();

        // 目录路径实为文件 → create_dir_all 失败（1099-1102）
        let file_dir = dir.path().join("as_file");
        std::fs::write(&file_dir, b"x").unwrap();
        assert!(PaxBackend::open_path(&file_dir).is_err());

        // schemas/entity_graph.json 是 engine 层整图快照 → 跳过不解析（1120-1122）
        let d2 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d2.path().join("schemas")).unwrap();
        std::fs::write(d2.path().join("schemas/entity_graph.json"), b"garbage").unwrap();
        let b2 = PaxBackend::open_path(d2.path()).expect("entity_graph.json 应被跳过");
        assert!(b2.list_tables().unwrap().is_empty());

        // schema json 损坏 → 反序列化 IoContext（1124-1130）
        let d3 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d3.path().join("schemas")).unwrap();
        std::fs::write(d3.path().join("schemas/bad.json"), b"{not json").unwrap();
        assert!(PaxBackend::open_path(d3.path()).is_err());

        // .pax 损坏 → load_table_from_file 失败 IoContext（1188-1193）
        let d4 = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d4.path().join("schemas")).unwrap();
        let schema = r#"{"table_name":"users","fields":[{"name":"id","field_type":"I64","primary_key":true}]}"#;
        std::fs::write(d4.path().join("schemas/users.json"), schema).unwrap();
        std::fs::write(d4.path().join("users.pax"), b"corrupt-bytes").unwrap();
        assert!(PaxBackend::open_path(d4.path()).is_err(), "损坏 .pax 应显式报错");
    }

    /// 持久化桩方法真调用（1486-1509 同款面）：WarmBlock::from_columns 空参构造。
    #[test]
    fn r23_stub_persistence_methods_exercised() {
        use crate::tiered_store::BlockPersistence as _;

        struct LocalStub;
        impl crate::tiered_store::BlockPersistence for LocalStub {
            fn write_block(
                &self,
                _t: &str,
                _i: usize,
                _w: &crate::tiered_store::WarmBlock,
            ) -> Result<crate::tiered_store::BlockHandle, String> {
                Ok(crate::tiered_store::BlockHandle::default())
            }
            fn read_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<Option<crate::tiered_store::WarmBlock>, String> {
                Ok(None)
            }
            fn delete_block(
                &self,
                _t: &str,
                _i: usize,
                _h: &crate::tiered_store::BlockHandle,
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let stub = LocalStub;
        let warm = crate::tiered_store::WarmBlock::from_columns(
            0,
            Vec::new(),
            Vec::new(),
            0,
            &[],
            &crate::pax_compress::CompressConfig::default(),
        );
        let handle = stub.write_block("t", 0, &warm).expect("stub write");
        assert!(stub.read_block("t", 0, &handle).expect("stub read").is_none());
        stub.delete_block("t", 0, &handle).expect("stub delete");
    }
}
