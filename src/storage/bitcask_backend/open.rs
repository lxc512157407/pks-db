/// Bitcask 后端打开和初始化模块
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::bitcask::core::BitcaskEngineCore;
use crate::storage::bitcask_backend::txn_journal::TxnJournal;
use crate::storage::gc_worker::GcWorker;
use crate::storage::pipeline_core::builder::{DynPipeline, PipelineBuilder};
use crate::storage::pks_backend::Row;
use crate::storage::secure_record::provider_for_test;
use crate::storage::secure_record::{SharedCryptoProvider, provider_from_env};
use parking_lot::RwLock as PLRwLock;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// 已封存 Region 达到此数量时触发 GC 压缩（运行时可被 CAMAL 调整）
use std::sync::atomic::{AtomicU64, AtomicUsize};

/// GC 阈值默认值
const DEFAULT_GC_SEALED_THRESHOLD: usize = 4;

fn load_secure_provider() -> Option<SharedCryptoProvider> {
    provider_from_env()
}

/// BitcaskBackend 存储后端
#[allow(dead_code)]
pub struct BitcaskBackend {
    // 铁律 17 方案 2：secure_record 集成测试需读 engine 验证落盘字节为 SecureRecord 格式，
    // public API 不暴露原始字节，故通过 #[doc(hidden)] pub 让测试可见
    #[doc(hidden)]
    pub engine: Arc<PksEngine>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) transactions:
        std::sync::RwLock<HashMap<String, crate::storage::pks_backend::Transaction>>,
    pub(crate) record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
    /// GC 触发阈值（运行时可被 CAMAL 调整）
    pub(crate) gc_sealed_threshold: Arc<AtomicUsize>,
    pub(crate) secure_provider: parking_lot::RwLock<Option<SharedCryptoProvider>>,
    /// 是否启用 LZ4 值压缩（运行时可热切换）
    pub(crate) compression_enabled: std::sync::atomic::AtomicBool,
    _gc_worker: Option<GcWorker>,
    /// W7: 简化 MVCC 时间戳预言机（事务 begin/commit/rollback 时调用）。
    /// Arc 共享：同一实例也供后台 GC 闭包查询 active_count（🟠-1 修复），保证 GC
    /// 在有活跃事务时不压缩（compact 会破坏快照可见性）。
    pub(crate) timestamp_oracle:
        std::sync::Arc<crate::storage::pks_backend::TimestampOracle>,
    /// Plan 3 S3.2：update_binary 新旧值相同跳过 insert 的累计次数（测试观测用）
    pub(crate) noop_skip_count: AtomicU64,
    /// P4.R1：实例级 entity 注册表（替代全局 ENTITY_GRAPH，消除跨实例污染）
    ///
    /// 使用 RwLock<Arc<DashMap>> 以支持构造后注入（inject_entity_graph）。
    /// PksDb::from_components 创建 entity_graph 后调用 inject_entity_graph
    /// 将同一份 Arc 注入到此处，使 storage 层与 PksDb 共享 schema 注册表。
    pub(crate) entity_graph:
        parking_lot::RwLock<Arc<dashmap::DashMap<String, crate::entity::EntityDef>>>,
    /// Bug修复（I1）：per-key 原子操作分片锁表。
    /// update_atomic_with_txn_impl 的 Read-Modify-Write 必须对同一 (table, key) 串行化，
    /// 否则并发 $inc 等原子操作会丢失更新（实测 10 线程并发丢失 83% 更新）。
    ///
    /// Code review I1 修复：原先用 DashMap<String, Arc<Mutex>> 会随 key 基数无限增长（内存泄漏）。
    /// 改为固定大小分片（KEY_LOCK_SHARDS=65536），通过 hash_key 选分片：
    /// - 固定内存（~2.6MB），不随 key 增长
    /// - 不同 key 命中不同分片的概率高，保留并发吞吐
    /// - parking_lot::Mutex 不中毒（避免单 key panic 永久不可用，解决 review S8）
    pub(crate) key_locks: Vec<Arc<parking_lot::Mutex<()>>>,
    /// Phase 4 崩溃恢复：事务撤销日志持久化。
    /// 内存模式 / 无目录 → `TxnJournal::disabled()`（no-op，退化为原有纯内存行为）；
    /// 持久化模式 → `TxnJournal::open(dir)`，begin/写操作记录 undo，commit/rollback
    /// 落盘终态，重启 `recover_pending_txns` 对未 Committed 事务回放 undo。
    /// 锁粒度：仅在 append/mark_* 时短暂持有（纯内存操作），persist 在持锁内调用
    ///（commit/rollback 已是低频终态路径，可接受）。
    pub(crate) txn_journal: Mutex<TxnJournal>,
    /// 🟠-24 pipeline_core：存储管道装饰器栈（可选）。
    ///
    /// 当启用时，get/scan 路径通过 pipeline 做异步解密/解压；
    /// insert 路径仍走传统 `seal_value_bytes`（保持 direct_index/MVCC 兼容）。
    /// None 表示关闭 pipeline，行为与旧版完全一致。
    pub(crate) pipeline: Option<Arc<DynPipeline>>,
}

/// per-key 原子操作锁的分片数（2^16，固定内存，哈希分布均匀）。
pub(crate) const KEY_LOCK_SHARDS: usize = 1 << 16;

impl BitcaskBackend {
    pub fn open_memory() -> PksResult<Self> {
        let engine =
            Arc::new(PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?);

        // H15/BT2 修复：内存模式也启用后台 GC，避免 region 只增不减导致内存泄漏
        // 复用 open_path 中的 GcWorker 启动逻辑，保证一致行为
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));
        let engine_for_check = Arc::clone(&engine);
        let gc_threshold_for_check = Arc::clone(&gc_threshold);
        // 🟠-1 修复（审计报告 24）：GC check/compact 必须咨询 MVCC TimestampOracle。
        // compact() 保留每个 key 的最新值并丢弃旧版本/删除标记；若并发长跑事务仍
        // 引用被覆写/删除的版本，compact 会回收它 → 该事务的快照读取丢失数据。
        // 用 Arc 共享同一 oracle 实例给 backend 字段和 GC 闭包。
        let timestamp_oracle: Arc<crate::storage::pks_backend::TimestampOracle> =
            Arc::new(crate::storage::pks_backend::TimestampOracle::new());
        let oracle_for_check = Arc::clone(&timestamp_oracle);
        let check_fn = Arc::new(move || {
            // 有活跃事务时推迟 GC（compact 会破坏快照可见性）
            if oracle_for_check.active_count() > 0 {
                return false;
            }
            engine_for_check.sealed_region_count()
                >= gc_threshold_for_check.load(std::sync::atomic::Ordering::Acquire)
        });
        let engine_for_compact = Arc::clone(&engine);
        let oracle_for_compact = Arc::clone(&timestamp_oracle);
        let compact_fn = Arc::new(move || {
            // 二次确认：check→compact 之间可能新开了事务
            if oracle_for_compact.active_count() > 0 {
                tracing::info!(
                    "GC compact 推迟：检测到活跃事务（min_active_ts={}），跳过本轮压缩",
                    oracle_for_compact.min_active_ts()
                );
                return;
            }
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("内存模式后台 GC 压缩失败: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);

        Ok(Self {
            engine,
            path: None,
            transactions: std::sync::RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: parking_lot::RwLock::new(load_secure_provider()),
            compression_enabled: std::sync::atomic::AtomicBool::new(false),
            _gc_worker: gc_worker,
            timestamp_oracle,
            noop_skip_count: AtomicU64::new(0),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            key_locks: (0..KEY_LOCK_SHARDS)
                .map(|_| Arc::new(parking_lot::Mutex::new(())))
                .collect(),
            txn_journal: Mutex::new(TxnJournal::disabled()),
            pipeline: None,
        })
    }

    /// 测试专用：打开带固定 SecureRecord provider 的内存后端（铁律 16/17：迁移到 tests/ 后必须可访问）。
    #[doc(hidden)]
    pub fn open_memory_secure_for_test() -> PksResult<Self> {
        let backend = Self::open_memory()?;
        *backend.secure_provider.write() = Some(provider_for_test([7u8; 16])?);
        Ok(backend)
    }

    /// 🟠-24：使用 pipeline_core 装饰器栈打开内存后端。
    ///
    /// 启用 CryptoLayer（SecureRecord 加密），可选 CompressionLayer / WalLayer。
    /// 适合测试 pipeline 路径或 Dashboard 配置驱动场景。
    pub fn open_memory_with_pipeline(
        enable_crypto: bool,
        enable_compression: bool,
        enable_wal: bool,
    ) -> PksResult<Self> {
        let mut backend = Self::open_memory()?;
        backend.init_pipeline(enable_crypto, enable_compression, enable_wal)?;
        Ok(backend)
    }

    /// 根据 Dashboard 配置初始化 pipeline_core 装饰器栈。
    ///
    /// CryptoLayer 使用 SecureRecordEncryptor 保持与现有 secure_record 格式兼容。
    pub fn init_pipeline(
        &mut self,
        enable_crypto: bool,
        enable_compression: bool,
        enable_wal: bool,
    ) -> PksResult<()> {
        // 确保 pipeline 专用 namespace 存在（忽略已存在错误）
        const PIPELINE_NS: &str = "__pipeline_core__";
        if self.engine.namespace_id(PIPELINE_NS).is_err() {
            match self.engine.create_namespace(PIPELINE_NS) {
                Ok(()) => {}
                Err(crate::storage::bitcask::engine::EngineError::NamespaceExists(_)) => {}
                Err(e) => return Err(PksError::StorageError(e.to_string())),
            }
        }
        let core = Box::new(BitcaskEngineCore::from_backend(self));
        let mut builder = PipelineBuilder::new();
        if enable_crypto {
            let encryptor = crate::storage::bitcask_backend::secure::SecureRecordEncryptor::new(
                self.secure_provider.read().clone(),
            );
            builder = builder.with_crypto(Box::new(encryptor));
        }
        if enable_compression {
            builder = builder.with_compression(Box::new(
                crate::storage::pipeline_core::compress::NoopCompressor,
            ));
        }
        if enable_wal {
            builder = builder.with_wal(Arc::new(
                crate::storage::pipeline_core::wal::InMemoryWal::new(),
            ));
        }
        self.pipeline = Some(Arc::new(builder.build(core)));
        Ok(())
    }

    pub fn open_path(path: &Path) -> PksResult<Self> {
        // path 是数据库**目录**（auto_id/vector/entity 等上层持久化都按目录用 path.join）。
        // 但 BitcaskEngine 层是「文件基」语义（region_path(base,0)==base）——若直接把目录传给
        // PksEngine::open，region 0 会指向目录本身、Journal::open 打开目录失败（access denied）。
        // 故引擎在目录内打开一个 base 文件（path/pks.data）：region 0 = path/pks.data，
        // region N / vlog 是其兄弟文件（也在目录内），与上层目录语义一致。
        std::fs::create_dir_all(path).map_err(|e| {
            PksError::StorageError(format!("创建目录失败 {}: {}", path.display(), e))
        })?;
        let engine_base = path.join("pks.data");
        let engine = Arc::new(
            PksEngine::open(&engine_base).map_err(|e| PksError::StorageError(e.to_string()))?,
        );

        // GC 阈值——运行时可被 CAMAL 调整
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));

        // 🟠-1 修复（审计报告 24）：GC check/compact 必须咨询 MVCC TimestampOracle。
        // compact() 保留每个 key 的最新值并丢弃旧版本/删除标记；并发长跑事务仍引用
        // 被覆写/删除的版本时，compact 会回收它 → 快照读取丢失数据。用 Arc 共享
        // 同一 oracle 实例给 backend 字段和 GC 闭包。
        let timestamp_oracle: Arc<crate::storage::pks_backend::TimestampOracle> =
            Arc::new(crate::storage::pks_backend::TimestampOracle::new());

        // 启动后台 GC — 复用 GcWorker 的循环/休眠/shutdown 逻辑
        let engine_for_check = Arc::clone(&engine);
        let gc_threshold_for_check = Arc::clone(&gc_threshold);
        let oracle_for_check = Arc::clone(&timestamp_oracle);
        let check_fn = Arc::new(move || {
            // 有活跃事务时推迟 GC（compact 会破坏快照可见性）
            if oracle_for_check.active_count() > 0 {
                return false;
            }
            engine_for_check.sealed_region_count()
                >= gc_threshold_for_check.load(std::sync::atomic::Ordering::Acquire)
        });
        let engine_for_compact = Arc::clone(&engine);
        let oracle_for_compact = Arc::clone(&timestamp_oracle);
        let compact_fn = Arc::new(move || {
            // 二次确认：check→compact 之间可能新开了事务
            if oracle_for_compact.active_count() > 0 {
                tracing::info!(
                    "GC compact 推迟：检测到活跃事务（min_active_ts={}），跳过本轮压缩",
                    oracle_for_compact.min_active_ts()
                );
                return;
            }
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("后台 GC 压缩失败: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);

        let backend = Self {
            engine,
            path: Some(path.to_path_buf()),
            transactions: std::sync::RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: parking_lot::RwLock::new(load_secure_provider()),
            compression_enabled: std::sync::atomic::AtomicBool::new(false),
            _gc_worker: gc_worker,
            timestamp_oracle,
            noop_skip_count: AtomicU64::new(0),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            key_locks: (0..KEY_LOCK_SHARDS)
                .map(|_| Arc::new(parking_lot::Mutex::new(())))
                .collect(),
            txn_journal: Mutex::new(TxnJournal::open(path)),
            pipeline: None,
        };

        // Phase 4：engine.recover_runtime_state 已无差别重放所有 journal insert（含
        // 未提交幻影行），此处回放 txn_journal 中未 Committed 事务的 undo，消除幻影行
        // /恢复被覆盖旧值，保证重启后无悬挂脏数据（ACID Atomicity 跨重启）。
        if let Err(e) = backend.recover_pending_txns() {
            tracing::error!(error = %e, "崩溃恢复 undo 失败，可能残留未提交数据");
            return Err(e);
        }

        Ok(backend)
    }

    /// Plan 3 S3.2：返回 update_binary 因新旧值相同而跳过 insert 的累计次数。
    ///
    /// 测试观测用（铁律 13）：直接证明空更新路径被触发，而非仅靠行为副作用推断。
    #[doc(hidden)]
    pub fn noop_skip_count(&self) -> u64 {
        self.noop_skip_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// P4.R1：注入外部 entity_graph 实例，支持多实例隔离。
    ///
    /// 构造后默认持有空 DashMap；上层（PksDb/DsqpExecutor）创建 BitcaskBackend 后
    /// 调用此方法注入与自身同源的 entity_graph，确保 schema 与存储实例绑定。
    pub fn with_entity_graph(
        mut self,
        eg: Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) -> Self {
        // mut self 拥有独占访问权，用 get_mut 免锁替换内部 Arc
        *self.entity_graph.get_mut() = eg;
        self
    }

    /// 获取 entity_graph 的 Arc 引用（读锁后 clone Arc，避免长期持有读锁）。
    ///
    /// 调用方拿到 Arc 后可直接 `.get(table)` 或通过 deref 传给接受 `&DashMap` 的函数。
    /// 临时 Arc 的生命周期由调用点的语句/块作用域保证。
    /// 铁律 17 §4：#[doc(hidden)] pub 暴露给集成测试
    #[doc(hidden)]
    pub fn entity_graph_arc(&self) -> Arc<dashmap::DashMap<String, crate::entity::EntityDef>> {
        self.entity_graph.read().clone()
    }

    /// 检查表是否已注册 schema（fields 非空）
    ///
    /// 关系型表通过 `create_table(EntityDef{fields:[...]})` 注册 schema，
    /// 序列化可用紧凑的 V2 bitmap 格式。
    /// 未注册的表（非关系型/Document 模式）字段名从数据推断，
    /// 必须用自描述格式（FORMAT_BINCODE）确保 rollback/重启后可恢复。
    #[doc(hidden)]
    pub fn is_schema_registered(&self, table: &str) -> bool {
        self.entity_graph_arc()
            .get(table)
            .is_some_and(|e| !e.fields.is_empty())
    }

    /// schema-aware 安全序列化：检查表 schema 注册状态后选择格式
    #[doc(hidden)]
    pub fn serialize_row_for_table(&self, row: &Row, table: &str) -> Vec<u8> {
        let schema_available = self.is_schema_registered(table);
        crate::storage::bitcask_backend::serialize::serialize_row_safe(row, schema_available)
    }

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
                    Err(crate::storage::bitcask::engine::EngineError::NamespaceExists(
                        _,
                    )) => {
                        // 并发或恢复场景：namespace 已被 recover_runtime_state / 其他线程创建，
                        // 直接使用即可，不返回错误。
                    }
                    Err(e) => return Err(PksError::StorageError(e.to_string())),
                }
            } else {
                match self.engine.create_namespace_with_index(table, &indexed) {
                    Ok(()) => {}
                    Err(crate::storage::bitcask::engine::EngineError::NamespaceExists(
                        _,
                    )) => {
                        // 并发或恢复场景：namespace 已存在，直接使用。
                    }
                    Err(e) => return Err(PksError::StorageError(e.to_string())),
                }
            }

            if let Some(ent) = self.entity_graph_arc().get(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536;
                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
                // 🟠-22：注册完整字段名+类型列表，供 append 路径解码 V2/V3 格式更新 ZoneMap
                if let Ok(ns_id) = self.engine.namespace_id(table) {
                    let field_names: Vec<String> =
                        ent.fields.iter().map(|f| f.name.clone()).collect();
                    let field_types: Vec<crate::entity::FieldType> =
                        ent.fields.iter().map(|f| f.field_type.clone()).collect();
                    self.engine.regions.register_ns_schema(ns_id, field_names, field_types);
                }
            }
        }
        Ok(())
    }

    /// 🟠-24：热切换加密 provider（供 Dashboard 配置驱动）。
    ///
    /// 传入 None 关闭加密（后续写入明文），传入 Some(provider) 启用加密。
    /// 已有数据不受影响：open_value_bytes 靠 is_secure_record magic 探测幂等解密。
    pub(crate) fn set_secure_provider(&self, provider: Option<SharedCryptoProvider>) {
        *self.secure_provider.write() = provider;
    }
}
