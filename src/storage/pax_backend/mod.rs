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
pub mod core;
mod mod_helpers;
mod pax_blocks;
mod pax_scan_filter;
mod pax_table;
mod pax_table_scan;
mod pax_table_tiered;
mod pax_table_write;
mod sharded_key_index;
#[cfg(test)]
mod tests;
pub mod utils;

pub use pax_blocks::PaxBlock;
pub use pax_table::PaxTable;
pub use utils::compute_zone_map;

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
}

use crate::error::{PksError, PksResult};
use crate::storage::gpu::GpuExecutorRouter;
use crate::storage::pax_incremental::{IncrementalCheckpoint, IncrementalStats};
use crate::storage::bitcask_backend::BitcaskBackend;
use crate::storage::pax_wal::PaxWalManager;
use crate::storage::pks_backend::{Row, StorageBackend, Transaction};
use parking_lot::RwLock;
use serde_json::Value;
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
#[derive(Clone, Default)]
pub(crate) struct TableHeat {
    /// 热区命中次数（get/scan 查到 bitcask 数据时 +1）
    access_count: u64,
    /// 最近一次命中时间（epoch ms）
    last_access_ms: u64,
}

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

/// 获取当前 epoch 毫秒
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
    tables: RwLock<HashMap<String, PaxTable>>,
    gpu_router: GpuExecutorRouter,
    wal: PaxWalManager,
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
        parking_lot::RwLock<Arc<dashmap::DashMap<String, crate::entity::EntityDef>>>,
    /// W7: 简化 MVCC 时间戳预言机
    pub(crate) timestamp_oracle: crate::storage::pks_backend::TimestampOracle,

    /// L0 热区：复用 bitcask 无锁行写作为 PaxBackend 的写入入口。
    ///
    /// BitcaskBackend 自身是 Sync（内部 Arc<PksEngine> + PartitionedIndex 线程亲和分片），
    /// 直接持有无需外层 Mutex——外层 Mutex 会序列化所有写入，彻底摧毁 shared-nothing 多核扩展性。
    /// 写入先落 bitcask region（ durability + 热区可见），后台观察 sealed region 热度，
    /// 冷区再异步旋转成 PaxBlock（列存）。读取时优先查 bitcask，miss 再走 pax 列存。
    pub(crate) bitcask: BitcaskBackend,

    /// Phase 6: 表级热度追踪——记录每个表在 bitcask 热区的访问频率。
    /// 旋转前检查热度：热的保留行存（点查快），冷的旋转列存（省空间）。
    pub(crate) heat_tracker: parking_lot::Mutex<HashMap<String, TableHeat>>,
}

impl PaxBackend {
    /// 创建纯内存引擎
    pub fn new() -> Self {
        let bitcask = BitcaskBackend::open_memory().expect("bitcask init");
        let backend = PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal: PaxWalManager::new_in_memory(),
            data_dir: PathBuf::new(),
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            timestamp_oracle: crate::storage::pks_backend::TimestampOracle::new(),
            bitcask,
            heat_tracker: parking_lot::Mutex::new(HashMap::new()),
        };
        backend.sync_entity_graph();
        backend
    }

    /// 创建带 WAL 持久化的引擎
    pub fn new_with_wal(data_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let wal = PaxWalManager::new_with_wal(&data_dir)?;
        let data_dir = data_dir.as_ref().to_path_buf();
        let bitcask = BitcaskBackend::open_path(&data_dir)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        let backend = PaxBackend {
            tables: RwLock::new(HashMap::new()),
            gpu_router: GpuExecutorRouter::new(),
            wal,
            data_dir,
            transactions: RwLock::new(HashMap::new()),
            incremental: IncrementalCheckpoint::new(),
            incremental_stats: parking_lot::Mutex::new(IncrementalStats::default()),
            entity_graph: parking_lot::RwLock::new(Arc::new(dashmap::DashMap::new())),
            timestamp_oracle: crate::storage::pks_backend::TimestampOracle::new(),
            bitcask,
            heat_tracker: parking_lot::Mutex::new(HashMap::new()),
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
        eg: Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) -> Self {
        // mut self 拥有独占访问权，用 get_mut 免锁替换内部 Arc
        *self.entity_graph.get_mut() = eg;
        self.sync_entity_graph();
        self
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
    ) -> Arc<dashmap::DashMap<String, crate::entity::EntityDef>> {
        self.entity_graph.read().clone()
    }

    /// 增量持久化
    pub fn save_incremental(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播，否则后续写入静默失败
        std::fs::create_dir_all(path).map_err(|e| {
            crate::error::PksError::StorageError(format!("创建目录失败 {}: {}", path.display(), e))
        })?;

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        self.rotate_all_hot_to_cold()?;
        let mut tables = self.tables.write();

        for (name, table) in tables.iter_mut() {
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
                utils::flush_table_to_file(table, &pax_path, &fnames)?;
                table.dirty.reset();
                table.block_dirty.reset();
                self.incremental.reset();
                self.incremental.remove_delta(&pax_path).ok();
                self.incremental_stats.lock().record_full(total_blocks);
            } else {
                let _fnames = table.field_names.clone();
                self.incremental
                    .write_delta(&pax_path, total_blocks as u32, |w, block_idx| {
                        if let Some(block) = table.blocks.get(block_idx) {
                            utils::write_pax_block(w, block)
                        } else {
                            Ok(())
                        }
                    })
                    .map_err(|e| PksError::StorageError(format!("增量写失败: {}", e)))?;

                table.block_dirty.reset();
                self.incremental_stats
                    .lock()
                    .record_incremental(dirty_blocks.len(), total_blocks);
            }
        }

        self.wal
            .checkpoint()
            .map_err(|e| PksError::StorageError(format!("WAL checkpoint 失败: {}", e)))?;

        Ok(())
    }

    /// 获取增量检查点统计
    pub fn incremental_stats(&self) -> IncrementalStats {
        self.incremental_stats.lock().clone()
    }

    /// 提升 Warm 块回 Hot
    fn promote_warm_blocks(&self, table: &str) {
        let mut tables = self.tables.write();
        if let Some(t) = tables.get_mut(table) {
            for block_idx in 0..t.blocks.len() {
                if t.blocks.get(block_idx).is_some_and(|b| b.evicted) {
                    t.ensure_block_hot(block_idx);
                }
            }
        }
    }

    /// 获取表的分层存储统计
    pub fn tiered_stats(&self, table: &str) -> Option<crate::storage::tiered_store::TieredStats> {
        let tables = self.tables.read();
        tables.get(table).map(|t| t.tiered_stats())
    }

    /// 将所有表 flush 到磁盘
    pub fn save(&self, path: &Path) -> PksResult<()> {
        // A4: create_dir_all 失败必须传播
        std::fs::create_dir_all(path).map_err(|e| {
            crate::error::PksError::StorageError(format!("创建目录失败 {}: {}", path.display(), e))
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
                .map_err(|e| PksError::Internal(format!("序列化 entity {} 失败: {}", name, e)))?;
            std::fs::write(&schema_path, json)?;
        }
        drop(eg);

        // flush bitcask 热区（保证行存数据落盘，save 后重启可从 bitcask 恢复）
        StorageBackend::flush(&self.bitcask)?;

        // Phase 5: save 前强制旋转所有热区数据到列存（保证磁盘只有列存）
        self.rotate_all_hot_to_cold()?;

        let mut tables = self.tables.write();
        for (name, table) in tables.iter_mut() {
            let pax_path = path.join(format!("{}.pax", name));
            let fnames = table.field_names.clone();
            utils::flush_table_to_file(table, &pax_path, &fnames)?;
            table.dirty.reset();
            table.block_dirty.reset();
            self.incremental.remove_delta(&pax_path).ok();
        }
        self.incremental.reset();

        self.wal
            .checkpoint()
            .map_err(|e| PksError::StorageError(format!("WAL checkpoint 失败: {}", e)))?;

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
            let rows: Vec<(i64, Vec<crate::storage::pks_backend::CompactValue>)> = keys
                .iter()
                .enumerate()
                .map(|(i, &k)| {
                    let vals: Vec<_> = columns
                        .iter()
                        .map(|c| match c {
                            TypedColumnSlice::I64(d) => crate::storage::pks_backend::CompactValue::I64(d[i]),
                            TypedColumnSlice::F64(d) => crate::storage::pks_backend::CompactValue::F64(d[i]),
                            TypedColumnSlice::Bool(d) => crate::storage::pks_backend::CompactValue::Bool(d[i]),
                            TypedColumnSlice::Str(d) => crate::storage::pks_backend::CompactValue::String(d[i].to_string()),
                        })
                        .collect();
                    (k, vals)
                })
                .collect();
            let refs: Vec<(i64, &[crate::storage::pks_backend::CompactValue])> =
                rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            return crate::storage::pks_backend::StorageBackend::insert_many_binary(
                &self.bitcask, table, &refs,
            );
        }
        if self.bulk_insert_typed(table, keys, columns) {
            Ok(())
        } else {
            Err(PksError::StorageError(format!("表不存在: {}", table)))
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
        let dir = dir.as_ref();
        // 创建带 WAL 的引擎；若目录不存在则先创建
        std::fs::create_dir_all(dir).map_err(|e| {
            PksError::StorageError(format!("创建目录失败 {}: {}", dir.display(), e))
        })?;
        let mut backend = Self::new_with_wal(dir)
            .map_err(|e| PksError::StorageError(format!("打开 WAL 失败: {}", e)))?;

        // 加载 schema（schemas/*.json）— save 时写入，此处对称读取
        let schemas_dir = dir.join("schemas");
        let eg = dashmap::DashMap::new();
        let mut table_names: Vec<String> = Vec::new();
        if schemas_dir.exists() {
            for entry in std::fs::read_dir(&schemas_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) == Some("json") {
                    let json = std::fs::read_to_string(&path)?;
                    let entity: crate::entity::EntityDef =
                        serde_json::from_str(&json).map_err(|e| {
                            PksError::StorageError(format!(
                                "反序列化 schema {} 失败: {}",
                                path.display(),
                                e
                            ))
                        })?;
                    let name = entity.table_name.clone();
                    table_names.push(name.clone());
                    eg.insert(name, entity);
                }
            }
        }
        // 注入 entity_graph（与 with_entity_graph 相同路径）
        *backend.entity_graph.get_mut() = Arc::new(eg);

        // 加载每个表的列存数据（<name>.pax）
        // 先收集 (name, entity) 对，避免在写 tables 时持有 entity_graph 读锁
        let eg_arc = backend.entity_graph.read().clone();
        let mut tables = backend.tables.write();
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
            let table = utils::load_table_from_file(&pax_path, &entity).map_err(|e| {
                PksError::StorageError(format!("加载 PAX 文件 {} 失败: {}", pax_path.display(), e))
            })?;
            tables.insert(name.clone(), table);
        }
        drop(tables);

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

impl Default for PaxBackend {
    fn default() -> Self {
        Self::new()
    }
}

// StorageBackend trait 实现已移至 backend_impl.rs
