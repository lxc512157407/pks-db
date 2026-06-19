/// Bitcask 后端打开和初始化模块
use crate::entity;
use crate::error::{PksError, PksResult};
use crate::storage::binary_codec::BlockKeyRangeIndex;
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::field_index::FieldIndex;
use crate::storage::gc_worker::GcWorker;
use crate::storage::pks_backend::Row;
#[cfg(test)]
use crate::storage::secure_record::provider_for_test;
use crate::storage::secure_record::{provider_from_env, SharedCryptoProvider};
use parking_lot::RwLock as PLRwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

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
    pub(crate) engine: Arc<PksEngine>,
    pub(crate) transactions: RwLock<HashMap<String, crate::storage::pks_backend::Transaction>>,
    #[allow(dead_code)]
    pub(crate) indexes: RwLock<HashMap<String, FieldIndex>>,
    pub(crate) record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
    /// H116/batch10 真修复：block_indexes 改 parking_lot::RwLock，消除 3 处 .unwrap() 中毒风险
    pub(crate) block_indexes: PLRwLock<HashMap<String, BlockKeyRangeIndex>>,
    /// GC 触发阈值（运行时可被 CAMAL 调整）
    pub(crate) gc_sealed_threshold: Arc<AtomicUsize>,
    pub(crate) secure_provider: Option<SharedCryptoProvider>,
    _gc_worker: Option<GcWorker>,
    /// Plan 3 S3.2：update_binary 新旧值相同跳过 insert 的累计次数（测试观测用）
    pub(crate) noop_skip_count: AtomicU64,
}

impl BitcaskBackend {
    pub fn open_memory() -> PksResult<Self> {
        let engine =
            Arc::new(PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?);

        // H15/BT2 修复：内存模式也启用后台 GC，避免 region 只增不减导致内存泄漏
        // 复用 open_path 中的 GcWorker 启动逻辑，保证一致行为
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));
        let engine_for_check = Arc::clone(&engine);
        let gc_threshold_for_check = Arc::clone(&gc_threshold);
        let check_fn = Arc::new(move || {
            engine_for_check.sealed_region_count()
                >= gc_threshold_for_check.load(std::sync::atomic::Ordering::Acquire)
        });
        let engine_for_compact = Arc::clone(&engine);
        let compact_fn = Arc::new(move || {
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("内存模式后台 GC 压缩失败: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);

        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: PLRwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: load_secure_provider(),
            _gc_worker: gc_worker,
            noop_skip_count: AtomicU64::new(0),
        })
    }

    #[cfg(test)]
    pub(crate) fn open_memory_secure_for_test() -> PksResult<Self> {
        let mut backend = Self::open_memory()?;
        backend.secure_provider = Some(provider_for_test([7u8; 16])?);
        Ok(backend)
    }

    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine =
            Arc::new(PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?);

        // GC 阈值——运行时可被 CAMAL 调整
        let gc_threshold = Arc::new(AtomicUsize::new(DEFAULT_GC_SEALED_THRESHOLD));

        // 启动后台 GC — 复用 GcWorker 的循环/休眠/shutdown 逻辑
        let engine_for_check = Arc::clone(&engine);
        let gc_threshold_for_check = Arc::clone(&gc_threshold);
        let check_fn = Arc::new(move || {
            engine_for_check.sealed_region_count()
                >= gc_threshold_for_check.load(std::sync::atomic::Ordering::Acquire)
        });
        let engine_for_compact = Arc::clone(&engine);
        let compact_fn = Arc::new(move || {
            if let Err(e) = engine_for_compact.compact() {
                tracing::warn!("后台 GC 压缩失败: {:?}", e);
            }
        });
        let gc_worker = GcWorker::start_with_callbacks(check_fn, compact_fn);

        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: PLRwLock::new(HashMap::new()),
            gc_sealed_threshold: gc_threshold,
            secure_provider: load_secure_provider(),
            _gc_worker: gc_worker,
            noop_skip_count: AtomicU64::new(0),
        })
    }

    /// Plan 3 S3.2：返回 update_binary 因新旧值相同而跳过 insert 的累计次数。
    ///
    /// 测试观测用（铁律 13）：直接证明空更新路径被触发，而非仅靠行为副作用推断。
    #[doc(hidden)]
    pub fn noop_skip_count(&self) -> u64 {
        self.noop_skip_count
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            let indexed: Vec<String> = entity::get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                self.engine
                    .create_namespace(table)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            } else {
                self.engine
                    .create_namespace_with_index(table, &indexed)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            }

            if let Some(ent) = entity::get_entity(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536;
                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
            }
        }
        Ok(())
    }

    /// A63: 检查指定 key 是否被活跃事务修改（用于事务隔离）
    ///
    /// 返回值：
    /// - Some(snapshot_bytes): 如果有活跃事务修改了该 key，返回快照中的旧值
    /// - None: 如果没有活跃事务修改该 key
    pub(crate) fn get_snapshot_for_key(&self, table: &str, key: i64) -> Option<Vec<u8>> {
        let snapshot_key = format!("{}\x00{}", table, key);
        let txns = self.transactions.read().ok()?;
        for txn in txns.values() {
            if txn.status == crate::storage::pks_backend::TransactionStatus::Active {
                if let Some(bytes) = txn.snapshot.get(&snapshot_key) {
                    return Some(bytes.clone());
                }
            }
        }
        None
    }
}
