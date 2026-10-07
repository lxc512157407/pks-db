use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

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
            sort_cold_flush_by_pk: AtomicBool::new(super::cold_flush_pk_sort_default()),
        };
        backend.sync_entity_graph();
        Ok(backend)
    }

    /// **冷区下刷主键排序**开关读写（实验特性，默认关）。
    ///
    /// 打开后 rotate / bulk 直写在构建 PAX 块前按主键**升序**落块，换取
    /// 块内非降 + 块区间不重叠（zone_map 分区复活 + 未来可块内二分）。
    /// 语义不变：**同样的行集合、同样的查询结果**，只是物理顺序不同。
    ///
    /// 何时该开：主键不是按到达序单调分配（回填历史 / 多源并行导入 /
    /// 乱序到达 / 非自增业务主键），且查询常落在主键范围上。
    /// 何时不必开：主键本来就是自增 seq / 时间序 UUID 且纯追加——此时现状
    /// 布局已天然升序，付排序成本没有增量收益（`bulk-cluster-sort-cost` §结论1）。
    ///
    /// 注：显式 `recluster_table(Some(col))`（plan33 W2）是更强的 clustering
    /// （可按非主键列 + 全表压实），与本开关互补而非替代。
    pub fn set_sort_cold_flush_by_pk(&self, on: bool) {
        self.sort_cold_flush_by_pk.store(on, Ordering::Relaxed);
        // 单行走廊（insert_row → flush_buffer / insert_compact_batch）直接读
        // 各 PaxTable 的 `sort_flush_by_pk` 副本，不读本原子开关；运行期切换
        // 必须显式下发到所有已加载表，否则已建表不感知（建表时
        // `create_pax_table` 已按当时档位初始化，这里兜底覆盖运行期变更）。
        for entry in self.tables.iter() {
            entry.value().lock().sort_flush_by_pk = on;
        }
    }
    /// 见 [`Self::set_sort_cold_flush_by_pk`]
    pub fn sort_cold_flush_by_pk(&self) -> bool {
        self.sort_cold_flush_by_pk.load(Ordering::Relaxed)
    }

    /// 创建带 WAL 持久化的引擎
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        Self::new_persistent(data_dir, true)
    }

    /// P1-D5 结论 A：创建**不带本地 WAL** 的持久化引擎（聚类模式专用）。
    ///
    /// 聚类模式下 Raft 日志（`raft_log.dat`）是唯一权威，状态机状态由
    /// `raft_log` replay + snapshot 派生。本地 `pax.wal` 若同时开启会造成：
    /// ① 双日志双 fsync（同一条已提交写既写 pax.wal 又写 raft_log）；
    /// ② 越权漂移边界——`pax.wal` 与 `raft_log` 的 checkpoint/截断时机不同步时，
    ///    重启时 `pax.wal` replay 可能引入 `raft_log` 已截断/从未提交的条目，
    ///    使本节点多出集群共识未授权的行。
    ///
    /// 故聚类节点用本构造（`wal = None`），单节点/嵌入式仍用 [`Self::new_with_wal`]
    /// （PITR 本地恢复需要 pax.wal）。
    pub fn new_persistent_no_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        Self::new_persistent(data_dir, false)
    }

    /// [`Self::new_with_wal`] / [`Self::new_persistent_no_wal`] 共用实现。
    /// `with_wal=false` → 不打开 `pax.wal`（聚类模式）。
    fn new_persistent(data_dir: impl AsRef<Path>, with_wal: bool) -> std::io::Result<Self> {
        let dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&dir)?;
        // 直接构造 GroupCommitWal（不再经 PaxWalManager 薄包装层）。
        // 攒批 + fsync 在此入口统一完成，单机/分布式走同一套逻辑。
        // P1-D5：聚类模式（with_wal=false）下引擎不持本地 WAL——唯一权威是 raft_log。
        let wal = if with_wal {
            Some(Arc::new(GroupCommitWal::new(WalConfig::new(
                dir.join("pax.wal"),
            ))?))
        } else {
            None
        };
        let bitcask = BitcaskBackend::open_path(&dir).map_err(std::io::Error::other)?;
        let backend = PaxBackend {
            tables: dashmap::DashMap::new(),
            gpu_router: GpuExecutorRouter::new(),
            wal,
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
            sort_cold_flush_by_pk: AtomicBool::new(super::cold_flush_pk_sort_default()),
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
            let c =
                pks_common::storage_backend::StorageBackend::count(&self.bitcask, n).unwrap_or(0);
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
        // 冷区下刷「主键升序」开关：建表时同步 backend 当前档位（之后在
        // 本 backend 生命周期内创建的所有表都继承该设置；运行期再切换由
        // rotate / bulk 两条冷区路径直接读 backend 原子开关，不依赖此拷贝）。
        table.sort_flush_by_pk = self.sort_cold_flush_by_pk();
        parking_lot::Mutex::new(table)
    }

    pub(crate) fn sync_entity_graph(&self) {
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
}
