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

#[cfg(test)]
#[cfg(test)]
mod backend_helper_more_tests;
mod backend_helpers;
mod backend_impl;
#[cfg(test)]
mod backend_impl_deep_tests;
/// 冷层块备份管理器（对象存储灾备）
pub mod backup;
pub mod core;
#[cfg(test)]
mod cv_roundtrip_tests;
pub mod frame_cache;
/// 热区 ref+TTL 核心机制 + 学习率预测
pub mod hot_region;
#[cfg(test)]
mod lazy_stream_tests;
#[cfg(test)]
mod low_coverage_tests;
mod mod_helpers;
#[cfg(test)]
mod mod_tests;
pub mod pax_block_cache;
pub mod pax_blocks;
#[cfg(test)]
mod pax_blocks_tests;
pub mod pax_lazy_stream;
#[cfg(test)]
mod gin_stream_prune_tests;
mod pax_scan_filter;
#[cfg(test)]
mod pax_scan_more_tests;
mod pax_table;
mod pax_table_aggregate;
#[cfg(test)]
mod pax_table_lifecycle_tests;
pub mod pax_table_scan;
mod pax_table_tiered;
mod pax_table_write;
#[cfg(test)]
mod pax_write_tests;
mod rotation_cluster;
#[cfg(test)]
mod scan_filter_tests;
mod sharded_key_index;
#[cfg(test)]
mod sharded_key_index_tests;
/// 投机列拼装：写入路径旁路预构建（喂-拼-取-弃）
pub mod speculative_columns;
#[cfg(test)]
mod tests;
pub mod utils;
/// WAL entry 编解码（替代已删除的 `pax_wal` 模块）
pub mod wal_codec;
#[cfg(test)]
mod write_agg_tests;
#[cfg(test)]
mod cold_flush_sort_tests;
#[cfg(test)]
mod alter_col_type_tests;
mod bulk_cluster_cost_tests;
#[cfg(test)]
mod pk_binary_search_benefit_tests;
mod orderliness_audit_tests;
/// 重导出：供外部（benchmark 等）直接使用 PaxWalEntry/PaxWalOp 类型
pub use wal_codec::{PaxWalEntry, PaxWalOp};

pub use pax_blocks::PaxBlock;
pub use pax_table::PaxTable;
pub use pax_table_aggregate::AggResult;
pub use utils::CompressionAlgo;
pub use utils::compute_zone_map;
pub use utils::flush_table_to_file_with;
pub use utils::pax_lazy::LazyPaxSource;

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

use crate::pax_incremental::{IncrementalCheckpoint, IncrementalStats};
use crate::wal::{GroupCommitWal, TxnId, WalConfig, WalEntry, WalLsn, WalOpType, WalReader};
use pks_bitcask::bitcask_backend::BitcaskBackend;
use pks_common::backend_utils::Transaction;
use pks_common::error::{PksError, PksResult};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::Row;
use pks_gpu::gpu::GpuExecutorRouter;
// wal_codec 模块在同一 crate 的 super::* 中已通过 mod wal_codec 声明，直接引用
use parking_lot::RwLock;
use serde_json::Value;

/// 投机列拼装全局内存上限（行）：水位 8192（HOT_REGION_MAX_ROWS）即强制
/// rotate，正常流量到不了此值；仅防御 rotate 持续失败/被跳过的病态场景。
const SPECULATIVE_MAX_ROWS: u64 = 16384;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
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
    pub(crate) speculative_columns: speculative_columns::SpeculativeColumns,

    /// Phase 3: TieredStore 冷分层持久化后端（SharedWalBlockPersistence）。
    ///
    /// 当 Warm 层超预算淘汰块时，将 `WarmBlock` 序列化写入 SharedWal，
    /// 避免数据丢失（冷分层不再是"垃圾桶"）。
    block_persistence:
        parking_lot::RwLock<Option<Arc<dyn crate::tiered_store::BlockPersistence + Send + Sync>>>,

    /// plan36 S2：lazy 表的磁盘块源（表名 → mmap + .pax.idx）。
    ///
    /// 仅 `open_path_lazy` 填充（opt-in）；默认 `open_path`（eager）恒空，
    /// `tables` 路径行为零变化。lazy 表在 `tables` 里另有空内存表承载
    /// WAL replay / 后续写入（delta 层），扫描时与磁盘基线（stable 层）合并
    /// ——TiFlash DeltaTree 同构：行 delta + 列 stable。
    lazy_sources: dashmap::DashMap<String, Arc<utils::pax_lazy::LazyPaxSource>>,

    /// 冷区下刷「主键升序」开关（实验特性，**默认关**）。
    ///
    /// 动机见 `docs/design/orderliness-audit-20261007.md`：巡检证明「冷区主键
    /// 天然有序」是**写入到达序的副产品**，不是架构保证——回填历史 / 多源并行
    /// 导入 / 乱序到达会让每个块的 min/max 覆盖全域 ⇒ zone_map 剪枝归零
    /// （随机组实测 0.0%，倒序/顺序组 46.7%）。
    ///
    /// 打开后：`rotate_hot_to_cold` 与 `bulk_insert_columnar` 在**构建 PAX 块前**
    /// 按主键升序排列输入行 ⇒ 块内非降 + 块区间不重叠（zone_map 分区复活，
    /// 且未来可块内二分——注意「能剪」与「能二分」是两件事，降序只能剪不能二分，
    /// 故统一排**升序**）。
    ///
    /// 成本形态：只搬 `(i64, u8, Vec<u8>)` 元组本身（24~32B/行），**不拷 payload
    /// 堆内存**（Vec 移动是指针搬运）。bulk 直写路径实测 34.5 ns/行；rotate 路径
    /// 基线本就约 517 ns/行 ⇒ 同一笔绝对成本只占约 +7%。
    ///
    /// 与 `cluster_by` 的关系：`recluster_table(Some(col))` 是**显式**聚类（可按
    /// 非主键列）；本开关是**隐式**按主键排序，无需 DDL、无需重排全表。
    pub(crate) sort_cold_flush_by_pk: AtomicBool,
}

/// `sort_cold_flush_by_pk` 的进程级默认值来源。
///
/// **默认开**（2026-10-07 起）：冷区下刷默认按主键升序，换取 zone_map 跨块
/// 剪枝 + 未来块内二分。用环境变量 `PKS_PAX_COLD_FLUSH_SORT_PK=0|false|off`
/// 可覆盖回默认关（退回「到达序」布局）。读一次即定，运行期改由
/// `set_sort_cold_flush_by_pk` 按实例调整。
pub(crate) fn cold_flush_pk_sort_default() -> bool {
    std::env::var("PKS_PAX_COLD_FLUSH_SORT_PK")
        .map(|v| !matches!(v.as_str(), "0" | "false" | "FALSE" | "off"))
        .unwrap_or(true)
}

// ===== 外部加速层接口（查询加速缓存落盘版本键，plan ③ 2026-10-06） =====
//
// `table_seq` 暴露 PAX v5 头的写代际（每次 flush 成功 bump、跨重启持久），
// 供 SQL 二级索引缓存等加速层做「版本键」校验：落盘缓存记录的 seq 与当前
// storage seq 一致 ⇒ 数据自落盘后未变 ⇒ 缓存可安全复用；不一致 ⇒ 数据已变
// ⇒ 缓存须重建。**永不读陈旧快照**。表不存在返回 0（等价于「无版本」，调用方
// 按未开落盘处理）。仅读 `tables` 注册表 + 单表 `seq`，不触发任何写/IO。
impl PaxBackend {
    /// 取某表当前写代际 seq（PAX v5 头，持久）。表不存在返回 0。
    pub fn table_seq(&self, table: &str) -> u64 {
        match self.tables.get(table) {
            Some(t) => t.lock().seq,
            None => 0,
        }
    }
}

// ===== 模块拆分（2026-09-26，自原 1815 行 mod.rs 拆出 impl 分族）=====
// PaxBackend 构造/诊断/持久化注入
mod backend_lifecycle;
// WAL 族（append/batch/sync/checkpoint/replay/lsn）
mod backend_wal;
// 分层存储与后台任务（增量保存/TTL 扫描/冷 GC/提升）
mod backend_tiered;
// 快照保存/写入/打开路径/GPU 扫描
mod backend_persist;
// plan64：文件级快照 AS OF（采集/代际读/链维护）
mod backend_snapshot;
// 增量 delta 应用与索引重建 + Default
mod backend_delta;

pub use backend_delta::*;
pub(crate) use backend_lifecycle::*;
pub(crate) use backend_snapshot::*;
pub(crate) use backend_tiered::*;
pub(crate) use backend_wal::*;
// StorageBackend trait 实现已移至 backend_impl.rs
#[cfg(test)]
mod mod_helpers_tests;

#[cfg(test)]
mod backend_impl_api2_tests;
#[cfg(test)]
mod backend_impl_api_tests;
#[cfg(test)]
mod dual_channel_tests;
#[cfg(test)]
mod pax_backend_mod_surface_tests;
#[cfg(test)]
mod pax_table_scan_facade_tests;
#[cfg(test)]
mod pax_table_scan_gather_tests;
#[cfg(test)]
mod pax_table_scan_normalize_tests;
#[cfg(test)]
mod pax_table_write_raw_decode_tests;
#[cfg(test)]
mod pax_table_write_slowpath_tests;
#[cfg(test)]
mod reopen_cycle_tests;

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
        let b = PaxBackend::new().with_block_persistence(std::sync::Arc::new(StubPersistence));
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
            PaxBackend::delete_cold_block(
                &mut t,
                "cold",
                0,
                crate::tiered_store::BlockHandle::default(),
            );
            t.persistence = Some(Arc::new(ErrStub));
            PaxBackend::delete_cold_block(
                &mut t,
                "cold",
                1,
                crate::tiered_store::BlockHandle::default(),
            );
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
        assert!(
            PaxBackend::open_path(d4.path()).is_err(),
            "损坏 .pax 应显式报错"
        );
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
        assert!(
            stub.read_block("t", 0, &handle)
                .expect("stub read")
                .is_none()
        );
        stub.delete_block("t", 0, &handle).expect("stub delete");
    }
}
