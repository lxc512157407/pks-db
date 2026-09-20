/// Bitcask 后端打开和初始化模块
use pks_common::entity;
use pks_common::error::{PksError, PksResult};
use crate::bitcask::engine::PksEngine;
use crate::bitcask_backend::txn_journal::TxnJournal;
use crate::gc_worker::GcWorker;
use pks_common::value::Row;
use crate::secure_record::provider_for_test;
use crate::secure_record::{SharedCryptoProvider, provider_from_env};
use parking_lot::RwLock as PLRwLock;
use std::collections::{HashMap, HashSet};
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
///
/// BATCH14-⚪-4.1: 审计报告认为 BitcaskBackend 结构体过大、职责过多。
/// 这是有意为之的工程取舍：
/// - 单例 backend 生命周期内，所有字段共享同一 Arc<PksEngine>，内存布局紧凑（~200 bytes）
/// - 拆分为 TransactionManager/CacheManager 会增加 Arc<Mutex<>> 嵌套 + 方法转发开销
/// - 当前 23 个方法分布在 backend_helpers/update/scan 子模块，已满足"控制文件长度"
///
/// 未来若任一子模块超过 1000 行，再考虑拆分 trait 对象。
#[allow(dead_code)]
pub struct BitcaskBackend {
    // 铁律 17 方案 2：secure_record 集成测试需读 engine 验证落盘字节为 SecureRecord 格式，
    // public API 不暴露原始字节，故通过 #[doc(hidden)] pub 让测试可见
    #[doc(hidden)]
    pub engine: Arc<PksEngine>,
    pub(crate) path: Option<PathBuf>,
    // BATCH14-🟡-3.4 排除备注：parking_lot 与 std::sync::RwLock 混用是历史原因
    // （早期用 std::sync，后续高性能路径换 parking_lot），
    // 不是 bug。两种锁均正确处理 poison 错误（.map_err(|_| PksError::DatabaseError)），
    // 不会因 panic 永久阻塞。统一为 parking_lot 是后续重构选项，非必须。
    pub(crate) transactions:
        std::sync::RwLock<HashMap<String, pks_common::backend_utils::Transaction>>,
    pub(crate) record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
    /// Layer 5 缓存更新：delete/update 时记录被删 key，get_impl 在 engine.get 前拦截。
    /// 避免已删 key 被 stale record_cache 或并发 insert 复活。
    pub(crate) deleted_keys: parking_lot::RwLock<HashMap<String, HashSet<i64>>>,
    /// GC 触发阈值（运行时可被 CAMAL 调整）
    pub(crate) gc_sealed_threshold: Arc<AtomicUsize>,
    pub(crate) secure_provider: parking_lot::RwLock<Option<SharedCryptoProvider>>,
    /// 是否启用 LZ4 值压缩（运行时可热切换）
    pub(crate) compression_enabled: std::sync::atomic::AtomicBool,
    _gc_worker: Option<GcWorker>,
    /// W7: 简化 MVCC 时间戳预言机（事务 begin/commit/rollback 时调用）。
    /// Arc 共享：同一实例也供后台 GC 闭包查询 active_count（🟠-1 修复），保证 GC
    /// 在有活跃事务时不压缩（compact 会破坏快照可见性）。
    pub(crate) timestamp_oracle: std::sync::Arc<pks_common::backend_utils::TimestampOracle>,
    /// Plan 3 S3.2：update_binary 新旧值相同跳过 insert 的累计次数（测试观测用）
    pub(crate) noop_skip_count: AtomicU64,
    /// P4.R1：实例级 entity 注册表（替代全局 ENTITY_GRAPH，消除跨实例污染）
    ///
    /// 使用 RwLock<Arc<DashMap>> 以支持构造后注入（inject_entity_graph）。
    /// PksDb::from_components 创建 entity_graph 后调用 inject_entity_graph
    /// 将同一份 Arc 注入到此处，使 storage 层与 PksDb 共享 schema 注册表。
    pub(crate) entity_graph:
        parking_lot::RwLock<Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>>>,
    /// plan51 §5.2 SchemaCache：表名 → (field_names, field_types) 的 Arc 缓存。
    ///
    /// `get_field_names/get_field_types`（utils.rs）原每次调用全量克隆
    /// entity 的字段名字符串（每 insert 请求 ≥2 次：names+types）——schema
    /// 查询税。本缓存建一次复用 Arc；**失效 = DDL 全量清空**（plan51 三轮
    /// 修订口径：DDL 频率低，第一版不做细粒度失效；create_table/drop_table/
    /// inject_entity_graph 时 `clear`）。DML 不动 schema，无需失效。
    pub(crate) schema_cache: parking_lot::RwLock<HashMap<String, Arc<crate::bitcask_backend::utils::CachedSchema>>>,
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
    pub txn_journal: Mutex<TxnJournal>,
}

/// per-key 原子操作锁的分片数（2^16，固定内存，哈希分布均匀）。
pub(crate) const KEY_LOCK_SHARDS: usize = 1 << 16;

impl BitcaskBackend {
    pub fn open_memory() -> PksResult<Self> {
        Self::open_with_engine(Arc::new(PksEngine::open_memory()?))
    }

    /// ephemeral 模式（Plan 42：纯内存引擎，µs 级打开，关闭即丢）
    ///
    /// 与 open_memory 同款 GC/MVCC 装配——GC 对 ephemeral 同样必要
    ///（region 只增不减的 OOM 面与存储 backend 无关）。
    pub fn open_ephemeral() -> PksResult<Self> {
        Self::open_with_engine(Arc::new(PksEngine::open_ephemeral()?))
    }

    /// 内存族公共装配：GC worker + MVCC oracle + 锁分片（open_memory/open_ephemeral 共用）
    fn open_with_engine(engine: Arc<PksEngine>) -> PksResult<Self> {
        // H15/BT2 修复：内存模式也启用后台 GC，避免 region 只增不减导致内存泄漏
        // 复用 open_path 中的 GcWorker 启动逻辑，保证一致行为
        // BATCH14-🟠-5 排除备注：内存模式启用 GC 是 H15/BT2 的刻意修复，
        // 纯内存 backend 的 region 只增不减（无 compact），
        // 长期运行会 OOM。GC 在内存模式下 compact 内存数据结构，开销远小于磁盘 GC。
        // 若测试需要禁用 GC，可设 gc_worker=None，但生产内存模式必须保留。
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));
        let engine_for_check = Arc::clone(&engine);
        let gc_threshold_for_check = Arc::clone(&gc_threshold);
        // 🟠-1 修复（审计报告 24）：GC check/compact 必须咨询 MVCC TimestampOracle。
        // compact() 保留每个 key 的最新值并丢弃旧版本/删除标记；若并发长跑事务仍
        // 引用被覆写/删除的版本，compact 会回收它 → 该事务的快照读取丢失数据。
        // 用 Arc 共享同一 oracle 实例给 backend 字段和 GC 闭包。
        let timestamp_oracle: Arc<pks_common::backend_utils::TimestampOracle> =
            Arc::new(pks_common::backend_utils::TimestampOracle::new());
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
                    "GC compact deferred: active transaction detected (min_active_ts={}), skipping this compaction round",
                    oracle_for_compact.min_active_ts()
                );
                return;
            }
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("in-memory mode background GC compaction failed: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);
        // plan45 S2a：profile 关后台 GC 时 start_with_callbacks 静默返回 None
        // ——部署者无从得知 region 只增不减（本内存档即 H15/BT2 修复所防的
        // OOM 面回归）。WARN 把"没开"变成可观测事实（与审计 GC 双 0 WARN 同构）。
        if gc_worker.is_none() {
            tracing::warn!(
                "bitcask 后台 GC 未启用（profile gc_background_thread=false，内存模式）：\
                 region 只增不减，长驻场景建议显式开启 gc_background_thread 或换用 \
                 Server 档 profile"
            );
        }

        Ok(Self {
            engine,
            path: None,
            transactions: std::sync::RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            deleted_keys: parking_lot::RwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: parking_lot::RwLock::new(load_secure_provider()),
            compression_enabled: std::sync::atomic::AtomicBool::new(false),
            _gc_worker: gc_worker,
            timestamp_oracle,
            noop_skip_count: AtomicU64::new(0),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            schema_cache: parking_lot::RwLock::new(HashMap::new()),
            key_locks: (0..KEY_LOCK_SHARDS)
                .map(|_| Arc::new(parking_lot::Mutex::new(())))
                .collect(),
            txn_journal: Mutex::new(TxnJournal::disabled()),
        })
    }

    /// 测试专用：打开带固定 SecureRecord provider 的内存后端（铁律 16/17：迁移到 tests/ 后必须可访问）。
    #[doc(hidden)]
    pub fn open_memory_secure_for_test() -> PksResult<Self> {
        let backend = Self::open_memory()?;
        *backend.secure_provider.write() = Some(provider_for_test([7u8; 16])?);
        Ok(backend)
    }

    pub fn open_path(path: &Path) -> PksResult<Self> {
        // path 是数据库**目录**（auto_id/vector/entity 等上层持久化都按目录用 path.join）。
        // 但 BitcaskEngine 层是「文件基」语义（region_path(base,0)==base）——若直接把目录传给
        // PksEngine::open，region 0 会指向目录本身、Journal::open 打开目录失败（access denied）。
        // 故引擎在目录内打开一个 base 文件（path/pks.data）：region 0 = path/pks.data，
        // region N / vlog 是其兄弟文件（也在目录内），与上层目录语义一致。
        std::fs::create_dir_all(path).map_err(PksError::Io)?;
        let engine_base = path.join("pks.data");
        let engine = Arc::new(
            PksEngine::open(&engine_base)?,
        );

        // GC 阈值——运行时可被 CAMAL 调整
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));

        // 🟠-1 修复（审计报告 24）：GC check/compact 必须咨询 MVCC TimestampOracle。
        // compact() 保留每个 key 的最新值并丢弃旧版本/删除标记；并发长跑事务仍引用
        // 被覆写/删除的版本时，compact 会回收它 → 快照读取丢失数据。用 Arc 共享
        // 同一 oracle 实例给 backend 字段和 GC 闭包。
        let timestamp_oracle: Arc<pks_common::backend_utils::TimestampOracle> =
            Arc::new(pks_common::backend_utils::TimestampOracle::new());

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
                    "GC compact deferred: active transaction detected (min_active_ts={}), skipping this compaction round",
                    oracle_for_compact.min_active_ts()
                );
                return;
            }
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("background GC compaction failed: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);
        // plan45 S2a：同内存模式——磁盘档 profile 关 GC 时静默，WAL region
        // 文件将持续累积（磁盘无限增）。WARN 提示长驻部署显式开启。
        if gc_worker.is_none() {
            tracing::warn!(
                "bitcask 后台 GC 未启用（profile gc_background_thread=false，磁盘模式）：\
                 WAL region 文件只增不减，长驻场景建议显式开启 gc_background_thread \
                 或换用 Server 档 profile"
            );
        }

        let backend = Self {
            engine,
            path: Some(path.to_path_buf()),
            transactions: std::sync::RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            deleted_keys: parking_lot::RwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: parking_lot::RwLock::new(load_secure_provider()),
            compression_enabled: std::sync::atomic::AtomicBool::new(false),
            _gc_worker: gc_worker,
            timestamp_oracle,
            noop_skip_count: AtomicU64::new(0),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            schema_cache: parking_lot::RwLock::new(HashMap::new()),
            key_locks: (0..KEY_LOCK_SHARDS)
                .map(|_| Arc::new(parking_lot::Mutex::new(())))
                .collect(),
            txn_journal: Mutex::new(TxnJournal::open(path)),
        };

        // CR-2026-09-06-C2：txn_journal WAL 的 IO 级 replay 失败（权限/磁盘错误）
        // 拒绝带脏启动——静默降级为空日志会丢掉全部 undo 信息，未提交事务的
        // 幻影行将永久残留且后续无任何恢复手段。与下方 recover_pending_txns
        // 的 🟠-2 口径对齐（失败上抛让运维介入，而非伪装成功启动）。
        // 注：尾部撕裂帧不在此列（replay 内部已安全截断，返回 Ok）。
        if let Some(reason) = backend
            .txn_journal
            .lock()
            .map(|j| j.replay_error().map(str::to_string))
            .unwrap_or_else(|e| Some(format!("txn_journal lock poisoned: {e}")))
        {
            return Err(PksError::StorageError(format!(
                "txn_journal.wal replay failed ({reason}); refusing to start with potentially \
                 unrecoverable uncommitted transactions. Fix the underlying IO issue (permissions/\
                 disk) and restart."
            )));
        }

        // Phase 4：engine.recover_runtime_state 已无差别重放所有 journal insert（含
        // 未提交幻影行），此处回放 txn_journal 中未 Committed 事务的 undo，消除幻影行
        // /恢复被覆盖旧值，保证重启后无悬挂脏数据（ACID Atomicity 跨重启）。
        if let Err(e) = backend.recover_pending_txns() {
            tracing::error!(error = %e, "crash-recovery undo failed; uncommitted data may remain");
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
        eg: Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>>,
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
    pub fn entity_graph_arc(&self) -> Arc<dashmap::DashMap<String, pks_common::entity::EntityDef>> {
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
        crate::bitcask_backend::serialize::serialize_row_safe(row, schema_available)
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
                    Err(crate::bitcask::engine::EngineError::NamespaceExists(_)) => {
                        // 并发或恢复场景：namespace 已被 recover_runtime_state / 其他线程创建，
                        // 直接使用即可，不返回错误。
                    }
                    Err(e) => return Err(PksError::BitcaskEngine(Box::new(e))),
                }
            } else {
                match self.engine.create_namespace_with_index(table, &indexed) {
                    Ok(()) => {}
                    Err(crate::bitcask::engine::EngineError::NamespaceExists(_)) => {
                        // 并发或恢复场景：namespace 已存在，直接使用。
                    }
                    Err(e) => return Err(PksError::BitcaskEngine(Box::new(e))),
                }
            }

            if let Some(ent) = self.entity_graph_arc().get(table) {
                if let Some(pk) = ent.primary_key()
                    && pk.field_type == entity::FieldType::I64
                {
                    let cap = 65536;
                    let _ = self.engine.enable_direct_index(table, cap);
                }
                // 🟠-22：注册完整字段名+类型列表，供 append 路径解码 V2/V3 格式更新 ZoneMap
                if let Ok(ns_id) = self.engine.namespace_id(table) {
                    let field_names: Vec<String> =
                        ent.fields.iter().map(|f| f.name.clone()).collect();
                    let field_types: Vec<pks_common::entity::FieldType> =
                        ent.fields.iter().map(|f| f.field_type.clone()).collect();
                    self.engine
                        .regions
                        .register_ns_schema(ns_id, field_names, field_types);
                }
            }
        }
        Ok(())
    }

    /// 更新 namespace 的 schema（Plan52 RENAME/ADD COLUMN 用）：
    /// 当 PaxTable 的 field_names/types 变更时，同步 bitcask 热区的 schema 注册。
    pub fn update_ns_schema(&self, table: &str) -> PksResult<()> {
        let eg = self.entity_graph_arc();
        let ent = eg
            .get(table)
            .ok_or_else(|| PksError::TableNotFound(table.to_string()))?;
        let ns_id = self
            .engine
            .namespace_id(table)
            .map_err(|e| PksError::BitcaskEngine(Box::new(e)))?;
        let field_names: Vec<String> = ent.fields.iter().map(|f| f.name.clone()).collect();
        let field_types: Vec<pks_common::entity::FieldType> =
            ent.fields.iter().map(|f| f.field_type.clone()).collect();
        drop(ent);
        self.engine
            .regions
            .register_ns_schema(ns_id, field_names, field_types);
        Ok(())
    }

    /// 🟠-24：热切换加密 provider（供 Dashboard 配置驱动）。
    ///
    /// 传入 None 关闭加密（后续写入明文），传入 Some(provider) 启用加密。
    /// 已有数据不受影响：open_value_bytes 靠 is_secure_record magic 探测幂等解密。
    #[allow(dead_code)] // Dashboard 配置驱动入口（测试覆盖；生产接线中）
    pub(crate) fn set_secure_provider(&self, provider: Option<SharedCryptoProvider>) {
        *self.secure_provider.write() = provider;
    }
}
