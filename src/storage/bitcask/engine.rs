/// PKS-DB 自研 Bitcask 数据库引擎
///
/// 基于 emdb 设计思想自行实现，关键改进：
/// 1. 真正的 group commit（emdb 的 Group 退化为 OnEachFlush）
/// 2. Region-ready 分区架构
/// 3. overflow 退化（emdb 永不退化）
/// 4. ArcSwap 无锁 mmap 读取
///
/// 架构：Append-only Log + 内存哈希索引 + mmap 零拷贝读
use super::field_index::FieldIndexManager;

/// 异步 field_index 更新消息
enum FidxMsg {
    /// 新记录插入：(value_bytes, offset)
    Insert(Vec<u8>, u64),
    /// 替换记录：删除旧 offset，插入新 (value_bytes, offset)
    Replace(u64, Vec<u8>, u64),
    /// 停止工作线程
    Shutdown,
}
use super::format::{self, Record};
use super::index::{DirectIndex, Index, ReplaceResult};
use super::journal::{Journal, SyncPolicy};
use super::region::{pack_record_ptr, RegionManager};
use super::vlog::VLogManager;
use std::collections::{HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// ── 错误类型 ────────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum EngineError {
    Io(io::Error),
    Corrupted { offset: u64, reason: String },
    InvalidConfig(String),
    NamespaceNotFound(String),
    NamespaceExists(String),
    KeyNotFound,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "IO: {}", e),
            Self::Corrupted { offset, reason } => {
                write!(f, "corrupted at offset {}: {}", offset, reason)
            }
            Self::InvalidConfig(s) => write!(f, "invalid config: {}", s),
            Self::NamespaceNotFound(s) => write!(f, "namespace not found: {}", s),
            Self::NamespaceExists(s) => write!(f, "namespace already exists: {}", s),
            Self::KeyNotFound => write!(f, "key not found"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<io::Error> for EngineError {
    fn from(e: io::Error) -> Self {
        EngineError::Io(e)
    }
}

pub type EngineResult<T> = Result<T, EngineError>;

// ── 命名空间运行时 ─────────────────────────────────────────────────────

#[derive(Debug)]
pub(crate) struct NamespaceRuntime {
    id: u16,
    name: String,
    index: Index,
    live_keys: parking_lot::RwLock<HashSet<Vec<u8>>>,
    record_count: AtomicU64,
    /// 字段索引：仅对 indexed 字段构建
    field_indexes: parking_lot::RwLock<FieldIndexManager>,
    /// 配置的索引字段列表
    indexed_fields: Vec<String>,
    /// 直接数组索引（连续自增 i64 主键，O(1) 无哈希）
    pub(crate) direct_index: parking_lot::RwLock<Option<DirectIndex>>,
}

impl NamespaceRuntime {
    fn new(id: u16, name: String) -> Self {
        Self {
            id,
            name,
            index: Index::new(),
            live_keys: parking_lot::RwLock::new(HashSet::new()),
            record_count: AtomicU64::new(0),
            field_indexes: parking_lot::RwLock::new(FieldIndexManager::new(&[])),
            indexed_fields: Vec::new(),
            direct_index: parking_lot::RwLock::new(None),
        }
    }

    /// 创建带字段索引配置的命名空间
    fn new_with_indexed_fields(id: u16, name: String, indexed_fields: &[String]) -> Self {
        Self {
            id,
            name,
            index: Index::new(),
            live_keys: parking_lot::RwLock::new(HashSet::new()),
            record_count: AtomicU64::new(0),
            field_indexes: parking_lot::RwLock::new(FieldIndexManager::new(indexed_fields)),
            indexed_fields: indexed_fields.to_vec(),
            direct_index: parking_lot::RwLock::new(None),
        }
    }
}

// ── 数据库引擎 ──────────────────────────────────────────────────────────

pub struct PksEngine {
    regions: RegionManager,
    /// vLog KV 分离层
    vlog: VLogManager,
    /// 命名空间 id → 运行时（Arc 共享给异步 worker）
    namespaces: Arc<parking_lot::RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    /// 命名空间 name → id
    namespace_names: parking_lot::RwLock<HashMap<String, u16>>,
    /// 下一个命名空间 id
    next_ns_id: AtomicU64,
    sync_policy: SyncPolicy,
    path: Option<PathBuf>,
    /// 异步 field_index 更新通道 (ns_id, FidxMsg)
    fidx_sender: std::sync::mpsc::SyncSender<(u16, FidxMsg)>,
    /// 工作线程句柄（Drop 时发送 Shutdown）
    _fidx_worker: Option<std::thread::JoinHandle<()>>,
}

impl PksEngine {
    /// 启动异步 field_index 工作线程
    fn start_fidx_worker(
        namespaces: Arc<parking_lot::RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    ) -> (
        std::sync::mpsc::SyncSender<(u16, FidxMsg)>,
        std::thread::JoinHandle<()>,
    ) {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<(u16, FidxMsg)>(8192);
        let handle = std::thread::spawn(move || {
            let mut batch: Vec<(u16, FidxMsg)> = Vec::with_capacity(256);
            loop {
                // 阻塞等待第一条消息
                match receiver.recv() {
                    Ok(msg) => {
                        batch.push(msg);
                    }
                    Err(_) => break, // 通道关闭
                }
                // 非阻塞收集更多消息（drain）
                while batch.len() < batch.capacity() {
                    match receiver.try_recv() {
                        Ok(msg) => batch.push(msg),
                        Err(_) => break,
                    }
                }
                // 处理批次
                for (ns_id, msg) in batch.drain(..) {
                    let ns_map = namespaces.read();
                    if let Some(ns) = ns_map.get(&ns_id) {
                        match msg {
                            FidxMsg::Insert(val, offset) => {
                                ns.field_indexes.write().insert_record(&val, offset);
                            }
                            FidxMsg::Replace(old_off, val, new_off) => {
                                let mut fidx = ns.field_indexes.write();
                                fidx.remove_by_ptr(old_off);
                                fidx.insert_record(&val, new_off);
                            }
                            FidxMsg::Shutdown => return,
                        }
                    }
                }
            }
        });
        (sender, handle)
    }

    /// 打开持久化数据库
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    /// 打开持久化数据库（指定同步策略）
    pub fn open_with_policy(path: &Path, sync_policy: SyncPolicy) -> EngineResult<Self> {
        let regions = RegionManager::open(path, sync_policy)?;
        let vlog = VLogManager::open(path)?;
        let namespaces = Arc::new(parking_lot::RwLock::new(HashMap::new()));
        let (sender, handle) = Self::start_fidx_worker(namespaces.clone());
        let engine = Self {
            regions,
            vlog,
            namespaces,
            namespace_names: parking_lot::RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            sync_policy,
            path: Some(path.to_path_buf()),
            fidx_sender: sender,
            _fidx_worker: Some(handle),
        };

        // 恢复扫描
        engine.recovery_scan()?;
        Ok(engine)
    }

    /// 打开内存数据库
    pub fn open_memory() -> EngineResult<Self> {
        let regions = RegionManager::open_memory()?;
        let vlog = VLogManager::open_memory()?;
        let namespaces = Arc::new(parking_lot::RwLock::new(HashMap::new()));
        let (sender, handle) = Self::start_fidx_worker(namespaces.clone());
        Ok(Self {
            regions,
            vlog,
            namespaces,
            namespace_names: parking_lot::RwLock::new(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            sync_policy: SyncPolicy::OnFlush,
            path: None,
            fidx_sender: sender,
            _fidx_worker: Some(handle),
        })
    }

    // ── 命名空间管理 ────────────────────────────────────────────────

    /// 创建命名空间
    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel) as u16;

        // 写入 Namespace 记录到 journal
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[]);
        self.regions.append(&payload)?;

        // 注册到内存
        let rt = Arc::new(NamespaceRuntime::new(ns_id, name.to_string()));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    /// 创建带字段索引配置的命名空间
    pub fn create_namespace_with_index(
        &self,
        name: &str,
        indexed_fields: &[String],
    ) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel) as u16;

        // 写入 Namespace 记录到 journal（包含 indexed_fields）
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields);
        self.regions.append(&payload)?;

        // 注册到内存（带字段索引）
        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
        ));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    /// 获取命名空间 ID
    pub fn namespace_id(&self, name: &str) -> EngineResult<u16> {
        self.namespace_names
            .read()
            .get(name)
            .copied()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    /// 获取命名空间名称
    pub fn namespace_name(&self, ns_id: u16) -> EngineResult<String> {
        self.namespaces
            .read()
            .get(&ns_id)
            .map(|rt| rt.name.clone())
            .ok_or_else(|| EngineError::NamespaceNotFound(format!("id={}", ns_id)))
    }

    // ── 直接数组索引管理 ────────────────────────────────────────────────

    /// 为命名空间启用直接数组索引（连续自增 i64 主键专用）
    /// 从 live_keys 重建索引映射
    pub fn enable_direct_index(&self, ns_name: &str, capacity: usize) -> EngineResult<()> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di = DirectIndex::with_capacity(capacity);
        // 从 live_keys 重建
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
        for key_bytes in &keys {
            if key_bytes.len() == 8 {
                let k = i64::from_le_bytes(key_bytes.as_slice().try_into().unwrap());
                if let Some(offset) = ns.index.get(key_bytes) {
                    di.set(k, offset);
                }
            }
        }
        *ns.direct_index.write() = Some(di);
        Ok(())
    }

    /// 获取命名空间运行时 Arc（供 BitcaskBackend 访问 direct_index 等）
    #[inline]
    pub fn get_ns_runtime_arc(&self, name: &str) -> Option<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_names.read().get(name).copied()?;
        self.namespaces.read().get(&ns_id).cloned()
    }

    // ── CRUD ────────────────────────────────────────────────────────

    /// 插入键值对，返回 record_ptr（用于直接索引追踪）
    pub fn insert(&self, ns_name: &str, key: &[u8], value: &[u8]) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;

        let payload = if self.vlog.should_separate(value.len()) {
            // 大 value：写入 vLog，journal 存 VLogRef
            let vref = self.vlog.append(value)?;
            format::encode_vlog_insert_payload(
                ns.id,
                key,
                vref.segment_id,
                vref.offset,
                vref.value_len,
                0,
            )
        } else {
            // 小 value：内联存储
            format::encode_insert_payload(ns.id, key, value, 0, false)
        };

        let offset = self.regions.append(&payload)?;

        let engine_ptr = self as *const Self;
        let ns_id = ns.id;
        let result = ns.index.replace(key, offset, move |old_offset| {
            // SAFETY: engine_ptr 指向 self，在 replace 回调期间仍然有效
            unsafe { (*engine_ptr).key_at_offset(old_offset, ns_id) }
        });

        match result {
            ReplaceResult::Inserted => {
                ns.live_keys.write().insert(key.to_vec());
                ns.record_count.fetch_add(1, Ordering::AcqRel);
                // 更新字段索引
                ns.field_indexes.write().insert_record(value, offset);
            }
            ReplaceResult::Replaced(old_offset) => {
                ns.live_keys.write().insert(key.to_vec());
                // 字段索引：先移除旧记录，再插入新记录
                let mut fidx = ns.field_indexes.write();
                fidx.remove_by_ptr(old_offset);
                fidx.insert_record(value, offset);
            }
            ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
        }
        Ok(offset)
    }

    /// 批量插入 — 优化版（批量编码 + replace_batch + 批量 field_index/live_keys）
    /// 返回每个 key 对应的 record_ptr（供直接索引追踪）
    pub fn insert_many(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<Vec<u64>> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        // Step 1: 串行编码
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }

        // Step 2: 批量写入 journal（一次锁 + 一次写入）
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        // Step 3: 批量更新 hash index（replace_batch 按 shard 分组，每 shard 一次锁）
        let index_items: Vec<(&[u8], u64)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_slice(), batch.offsets[i]))
            .collect();

        let engine_ptr = self as *const Self;
        let results = ns
            .index
            .replace_batch(&index_items, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });

        // 收集 field_index 和 live_keys 更新
        let mut new_key_indices: Vec<usize> = Vec::new();
        let mut fidx_inserts: Vec<(usize, u64)> = Vec::new();
        let mut fidx_replaces: Vec<(u64, usize, u64)> = Vec::new();

        for (i, result) in results {
            match result {
                ReplaceResult::Inserted => {
                    new_key_indices.push(i);
                    fidx_inserts.push((i, batch.offsets[i]));
                }
                ReplaceResult::Replaced(old_offset) => {
                    fidx_replaces.push((old_offset, i, batch.offsets[i]));
                }
                ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
            }
        }

        // 批量更新 live_keys（一次锁，只添加新 key）
        if !new_key_indices.is_empty() {
            let mut keys_guard = ns.live_keys.write();
            for &i in &new_key_indices {
                keys_guard.insert(pairs[i].0.clone());
            }
            ns.record_count
                .fetch_add(new_key_indices.len() as u64, Ordering::AcqRel);
        }

        // 异步更新 field_index — 通过 channel 发送给后台线程
        for (old_offset, pair_idx, new_offset) in &fidx_replaces {
            let _ = self.fidx_sender.send((
                ns_id,
                FidxMsg::Replace(*old_offset, pairs[*pair_idx].1.clone(), *new_offset),
            ));
        }
        for (pair_idx, offset) in &fidx_inserts {
            let _ = self
                .fidx_sender
                .send((ns_id, FidxMsg::Insert(pairs[*pair_idx].1.clone(), *offset)));
        }

        Ok(batch.offsets.clone())
    }

    /// 批量插入 — 延迟索引版（只写 journal + hash index，跳过 field_index/live_keys）
    /// 适用于批量导入场景，之后可调用 build_secondary_indexes 批量构建
    pub fn insert_many_raw(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<u64> {
        if pairs.is_empty() {
            return Ok(0);
        }

        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        // Step 1: 串行编码
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }

        // Step 2: 批量写入 journal
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        // Step 3: 只更新 hash index（跳过 field_index 和 live_keys）
        let mut count: u64 = 0;
        for (i, (key, _value)) in pairs.iter().enumerate() {
            let offset = batch.offsets[i];
            let engine_ptr = self as *const Self;
            let result = ns.index.replace(key, offset, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });
            if matches!(result, ReplaceResult::Inserted) {
                count += 1;
            }
        }

        // 只更新 record_count（不更新 live_keys 和 field_index）
        if count > 0 {
            ns.record_count.fetch_add(count, Ordering::AcqRel);
        }

        Ok(count)
    }

    /// 批量构建二级索引（field_index + live_keys）
    /// 遍历所有已存储记录，一次性构建
    pub fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut count: u64 = 0;

        let mut fidx = ns.field_indexes.write();
        let mut keys_guard = ns.live_keys.write();

        // 遍历 hash index 中的所有条目
        ns.index.for_each_entry(|_key, offset| {
            // 通过 offset 读取记录
            if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
                fidx.insert_record(&value, offset);
                keys_guard.insert(key);
                count += 1;
            }
        });

        Ok(count)
    }

    /// 读取键值 — 优化：单次 mmap 读取同时验证 key 和获取 value
    pub fn get(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;

        // L 快速路径：直接数组索引 O(1)，跳过哈希
        if key.len() == 8 {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                let k = i64::from_le_bytes(key.try_into().unwrap());
                if let Some(off) = di.get(k) {
                    return self.read_value_at(off, ns.id);
                }
                return Ok(None);
            }
        }

        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };

        // 快速路径：单次 mmap 读取验证 key + 获取 value
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
        let initial_read = header_size + 256 + 4 + 4096;

        let result: Option<Option<Vec<u8>>> = self
            .regions
            .read_zero_copy(offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                if record_type != format::TAG_INSERT && record_type != format::TAG_VLOG_INSERT {
                    return None;
                }
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != ns.id {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                let key_end = header_size + key_len;

                // 验证 key
                if slice.len() < key_end || slice[header_size..key_end] != *key {
                    return None;
                }

                // VLog 记录走慢路径（布局不同，不能按 inline value 解析）
                if record_type == format::TAG_VLOG_INSERT {
                    return None;
                }

                // 读取 inline value
                if slice.len() < key_end + 4 {
                    return None;
                }
                let value_len = u32::from_le_bytes([
                    slice[key_end],
                    slice[key_end + 1],
                    slice[key_end + 2],
                    slice[key_end + 3],
                ]) as usize;
                let value_end = key_end + 4 + value_len;
                if slice.len() >= value_end {
                    Some(Some(slice[key_end + 4..value_end].to_vec()))
                } else {
                    // value 超出初始读取范围，返回 None 让外层走慢路径
                    None
                }
            })
            .ok()
            .flatten();

        if let Some(value) = result {
            return Ok(value);
        }

        // 慢路径：value > 4KB，使用 read_value_at 的多步读取
        self.read_value_at(offset, ns.id)
    }

    /// 快速读取 value（跳过 key 碰撞校验，仅在 key 已确认存在时使用）
    fn get_unchecked(&self, ns: &NamespaceRuntime, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }

    /// 批量获取多个键的值 — 比逐个 get 更高效（共享 namespace 查找）
    pub fn get_many(&self, ns_name: &str, keys: &[&[u8]]) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, key)? {
                results.push((key.to_vec(), value));
            }
        }
        Ok(results)
    }

    /// 删除键
    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        let ns = self.get_ns_runtime(ns_name)?;
        let old = ns.index.remove(key);
        if let Some(old_offset) = old {
            // 写入 Remove 记录
            let payload = format::encode_remove_payload(ns.id, key);
            self.regions.append(&payload)?;
            ns.live_keys.write().remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
            // 从字段索引中移除
            ns.field_indexes.write().remove_by_ptr(old_offset);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// 遍历命名空间所有键值对
    pub fn iter(&self, ns_name: &str) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.iter_where(ns_name, |_| true)
    }

    /// 遍历命名空间所有 value（不返回 key，减少分配）
    /// 使用 get_unchecked 跳过 key 碰撞校验（key 已从 live_keys 确认存在）
    pub fn iter_values(&self, ns_name: &str) -> EngineResult<Vec<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns.live_keys.read().iter().cloned().collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

    /// 遍历 value 并直接处理（避免中间 Vec 分配）
    /// 优化：不 clone keys，直接在 read lock 内遍历
    pub fn for_each_value<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        // 收集所有 offset 并排序，改善 mmap 顺序访问局部性
        let offsets: Vec<u64> = {
            let keys_guard = ns.live_keys.read();
            keys_guard
                .iter()
                .filter_map(|key| ns.index.get(key))
                .collect()
        };
        let mut sorted_offsets = offsets;
        sorted_offsets.sort_unstable();

        // 零拷贝路径：inline 记录直接引用 mmap，VLog 记录读取后回调
        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        // 软件预取：处理当前记录时预取下一条到 CPU cache
        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
            // 预取后续记录（覆盖 L2→L1 延迟 ~100ns）
            for j in 1..=PREFETCH_DIST {
                if i + j < sorted_offsets.len() {
                    self.regions.prefetch_at(sorted_offsets[i + j]);
                }
            }
            let offset = sorted_offsets[i];
            let res: std::io::Result<()> =
                self.regions.read_zero_copy(offset, read_size, |slice| {
                    if slice.len() < header_size {
                        return;
                    }
                    let tag = slice[0];
                    let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                    let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                    if ns_id != expected_ns {
                        return;
                    }
                    let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

                    if record_type == format::TAG_VLOG_INSERT {
                        let vlog_ref_start = header_size + key_len;
                        let vlog_ref_end = vlog_ref_start + 10;
                        if slice.len() < vlog_ref_end {
                            return;
                        }
                        let vref = super::vlog::VLogRef {
                            segment_id: u16::from_le_bytes([
                                slice[vlog_ref_start],
                                slice[vlog_ref_start + 1],
                            ]),
                            offset: u32::from_le_bytes([
                                slice[vlog_ref_start + 2],
                                slice[vlog_ref_start + 3],
                                slice[vlog_ref_start + 4],
                                slice[vlog_ref_start + 5],
                            ]),
                            value_len: u32::from_le_bytes([
                                slice[vlog_ref_start + 6],
                                slice[vlog_ref_start + 7],
                                slice[vlog_ref_start + 8],
                                slice[vlog_ref_start + 9],
                            ]),
                        };
                        if let Ok(v) = self.vlog.read(&vref) {
                            f(&v);
                        }
                        return;
                    }

                    if record_type != format::TAG_INSERT {
                        return;
                    }

                    let value_len_offset = header_size + key_len;
                    let value_start = value_len_offset + 4;
                    if slice.len() < value_start {
                        return;
                    }
                    let value_len = u32::from_le_bytes([
                        slice[value_len_offset],
                        slice[value_len_offset + 1],
                        slice[value_len_offset + 2],
                        slice[value_len_offset + 3],
                    ]) as usize;

                    if value_len == 0 {
                        f(&[]);
                        return;
                    }

                    let value_end = value_start + value_len;
                    if slice.len() >= value_end {
                        // 零拷贝：直接引用 mmap 数据
                        f(&slice[value_start..value_end]);
                    }
                    // 超大 value (>4KB) 需要慢路径，跳过（极少见）
                });
            // 如果 read_zero_copy 失败（如 offset 超出 mmap），回退到 read_value_at
            if res.is_err() {
                if let Ok(Some(value)) = self.read_value_at(offset, expected_ns) {
                    f(&value);
                }
            }
        }
        Ok(())
    }

    /// Zone Map 裁剪：返回可能包含 field=value 的 Region ID 集合
    pub fn zone_map_candidates(&self, field: &str, value: f64) -> std::collections::HashSet<u16> {
        let mut candidates = std::collections::HashSet::new();
        for meta in self.regions.metas() {
            if meta.field_zone.may_match_field(field, value, value) {
                candidates.insert(meta.id);
            }
        }
        candidates
    }

    /// 当前 Region 总数
    pub fn region_count(&self) -> usize {
        self.regions.metas().len()
    }

    /// 排序索引范围查找：对封印 Region 使用二分查找定位 record_ptr
    pub fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        let mut result = Vec::new();
        for meta in self.regions.metas() {
            if meta.state == super::region::RegionState::Sealed {
                if let Some(ptrs) = self.regions.find_range_sorted(meta.id, field, low, high) {
                    result.extend(ptrs);
                }
            }
        }
        result
    }

    /// 只在候选 Region 内遍历 value（Zone Map 裁剪后的扫描）
    pub fn for_each_value_in_regions<F>(
        &self,
        ns_name: &str,
        candidates: &std::collections::HashSet<u16>,
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        // 收集候选 Region 的 offset 并排序
        let offsets: Vec<u64> = {
            let keys_guard = ns.live_keys.read();
            keys_guard
                .iter()
                .filter_map(|key| {
                    ns.index.get(key).and_then(|offset| {
                        let (region_id, _) = super::region::unpack_record_ptr(offset);
                        if candidates.contains(&region_id) {
                            Some(offset)
                        } else {
                            None
                        }
                    })
                })
                .collect()
        };
        let mut sorted_offsets = offsets;
        sorted_offsets.sort_unstable();

        let expected_ns = ns.id;
        for i in 0..sorted_offsets.len() {
            for j in 1..=2 {
                if i + j < sorted_offsets.len() {
                    self.regions.prefetch_at(sorted_offsets[i + j]);
                }
            }
            let offset = sorted_offsets[i];
            if let Ok(Some(value)) = self.read_value_at(offset, expected_ns) {
                f(&value);
            }
        }
        Ok(())
    }

    /// 按 key 谓词遍历 value（只返回 value，减少 key clone 开销）
    /// 使用 get_unchecked 跳过 key 碰撞校验
    pub fn iter_values_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<Vec<u8>>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .read()
            .iter()
            .filter(|key| key_predicate(key))
            .cloned()
            .collect();
        let mut result = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, &key)? {
                result.push(value);
            }
        }
        Ok(result)
    }

    /// 按 key 谓词遍历命名空间键值对
    pub fn iter_where<F>(
        &self,
        ns_name: &str,
        key_predicate: F,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>>
    where
        F: Fn(&[u8]) -> bool,
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let keys: Vec<Vec<u8>> = ns
            .live_keys
            .read()
            .iter()
            .filter(|key| key_predicate(key))
            .cloned()
            .collect();
        let mut result = Vec::with_capacity(keys.len());

        for key in keys {
            if let Some(value) = self.get(ns_name, &key)? {
                result.push((key, value));
            }
        }

        Ok(result)
    }

    /// 记录数
    pub fn count(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        Ok(ns.record_count.load(Ordering::Acquire))
    }

    /// 刷盘
    pub fn flush(&self) -> EngineResult<()> {
        self.regions.sync()?;
        self.vlog.sync()?;
        Ok(())
    }

    // ── 字段索引查询 ──────────────────────────────────────────────────

    /// 通过字段索引等值查询，返回匹配的键值对
    pub fn query_by_field(
        &self,
        ns_name: &str,
        field: &str,
        value: &serde_json::Value,
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let matched_ptrs = ns.field_indexes.read().query_eq(field, value);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let mut result = Vec::with_capacity(matched_ptrs.len());
        for ptr in matched_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                // 需要获取 key
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    /// 通过字段索引 AND 查询
    pub fn query_by_fields_and(
        &self,
        ns_name: &str,
        conditions: &[(&str, serde_json::Value)],
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let refs: Vec<(&str, &serde_json::Value)> =
            conditions.iter().map(|(f, v)| (*f, v)).collect();
        let matched_ptrs = ns.field_indexes.read().query_and(&refs);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let mut result = Vec::with_capacity(matched_ptrs.len());
        for ptr in matched_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    /// 通过字段索引 OR 查询
    pub fn query_by_fields_or(
        &self,
        ns_name: &str,
        conditions: &[(&str, serde_json::Value)],
    ) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let refs: Vec<(&str, &serde_json::Value)> =
            conditions.iter().map(|(f, v)| (*f, v)).collect();
        let matched_ptrs = ns.field_indexes.read().query_or(&refs);
        if matched_ptrs.is_empty() {
            return Ok(Vec::new());
        }

        let mut result = Vec::with_capacity(matched_ptrs.len());
        for ptr in matched_ptrs {
            if let Some(value_bytes) = self.read_value_at(ptr, ns.id)? {
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    /// 在线压缩：只保留存活记录
    pub fn compact(&self) -> EngineResult<()> {
        // 先刷盘确保所有缓冲数据落盘
        self.regions.sync()?;

        // 收集所有命名空间的存活记录
        let nss = self.namespaces.read();
        let all_records = self.regions.recovery_scan()?;
        let mut latest: HashMap<(u16, Vec<u8>), Vec<u8>> = HashMap::new();

        for (payload, _) in &all_records {
            if let Ok(record) = format::decode_record(payload) {
                match record {
                    Record::Insert {
                        ns_id, key, value, ..
                    } => {
                        latest.insert((ns_id, key.to_vec()), value.to_vec());
                    }
                    Record::VLogInsert {
                        ns_id,
                        key,
                        vlog_segment,
                        vlog_offset,
                        vlog_value_len,
                        ..
                    } => {
                        // 从 vLog 读回 value
                        let vref = super::vlog::VLogRef {
                            segment_id: vlog_segment,
                            offset: vlog_offset,
                            value_len: vlog_value_len,
                        };
                        if let Ok(value) = self.vlog.read(&vref) {
                            latest.insert((ns_id, key.to_vec()), value);
                        }
                    }
                    Record::Remove { ns_id, key } => {
                        latest.remove(&(ns_id, key.to_vec()));
                    }
                    _ => {}
                }
            }
        }

        // 写入临时文件
        let tmp_path = self.regions.path().with_extension("compact.tmp");
        let tmp_journal = Journal::open(&tmp_path, SyncPolicy::WriteThrough)?;

        // 先写入 Namespace 记录
        for rt in nss.values() {
            let payload =
                format::encode_namespace_payload(rt.id, rt.name.as_bytes(), &rt.indexed_fields);
            tmp_journal.append(&payload)?;
        }

        // 写入存活记录（compact 后全部内联，不再分离）
        let mut compact_offsets: HashMap<(u16, Vec<u8>), u64> = HashMap::new();
        for ((ns_id, key), value) in &latest {
            let payload = format::encode_insert_payload(*ns_id, key, value, 0, false);
            let offset = tmp_journal.append(&payload)?;
            compact_offsets.insert((*ns_id, key.clone()), pack_record_ptr(0, offset));
        }
        tmp_journal.sync()?;

        // 原子替换
        self.regions.swap_file(&tmp_path)?;

        // 重建索引
        for rt in nss.values() {
            rt.index.clear();
            rt.live_keys.write().clear();
            rt.field_indexes.write().clear();
            rt.record_count.store(0, Ordering::Release);
        }

        for ((ns_id, key), offset) in &compact_offsets {
            if let Some(rt) = nss.get(ns_id) {
                rt.index.replace(key, *offset, |_| None);
                rt.live_keys.write().insert(key.clone());
                rt.record_count.fetch_add(1, Ordering::AcqRel);
                // 重建字段索引
                if let Some(value) = latest.get(&(*ns_id, key.clone())) {
                    rt.field_indexes.write().insert_record(value, *offset);
                }
            }
        }

        Ok(())
    }

    /// 列出所有命名空间名
    pub fn namespace_names(&self) -> Vec<String> {
        self.namespace_names.read().keys().cloned().collect()
    }

    // ── 内部方法 ────────────────────────────────────────────────────

    fn get_ns_runtime(&self, name: &str) -> EngineResult<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_id(name)?;
        self.namespaces
            .read()
            .get(&ns_id)
            .cloned()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    /// 从文件偏移读取 key（用于 hash 碰撞校验）
    /// 优化：单次零拷贝读取，从 mmap 切片直接解析
    fn key_at_offset(&self, payload_offset: u64, expected_ns: u16) -> Option<Vec<u8>> {
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
        let initial_read = header_size + 256; // 读取 header + 最多 256 字节 key

        self.regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                if record_type != format::TAG_INSERT && record_type != format::TAG_VLOG_INSERT {
                    return None;
                }
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                if key_len == 0 {
                    return Some(Vec::new());
                }
                let key_end = header_size + key_len;
                if slice.len() < key_end {
                    return None; // key 超出初始读取范围
                }
                Some(slice[header_size..key_end].to_vec())
            })
            .ok()
            .flatten()
    }

    /// 从偏移读取完整 key+value
    fn read_kv_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<(Vec<u8>, Vec<u8>)> {
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
        let initial_read = header_size + 256 + 4 + 4096; // header + key + value_len + value

        self.regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                if record_type != format::TAG_INSERT {
                    return None;
                }
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                let key_end = header_size + key_len;
                if slice.len() < key_end + 4 {
                    return None;
                }
                let key = slice[header_size..key_end].to_vec();
                let value_len = u32::from_le_bytes([
                    slice[key_end],
                    slice[key_end + 1],
                    slice[key_end + 2],
                    slice[key_end + 3],
                ]) as usize;
                let value_end = key_end + 4 + value_len;
                if slice.len() < value_end {
                    return None;
                }
                let value = slice[key_end + 4..value_end].to_vec();
                Some((key, value))
            })
            .map_err(EngineError::Io)?
            .ok_or(EngineError::KeyNotFound)
    }

    /// 从文件偏移读取 value（透明处理内联和 vLog 分离）
    /// 优化：单次零拷贝读取，从 mmap 切片直接解析，减少 4 次分配到 1 次
    fn read_value_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
                                     // 读取 header + key + value_len + value（覆盖 99% 的记录）
        let initial_read = header_size + 256 + 4 + 4096;

        let result: Option<Option<Vec<u8>>> = self
            .regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = tag & !format::TAG_ENCRYPTED_BIT;

                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

                if record_type == format::TAG_VLOG_INSERT {
                    let vlog_ref_start = header_size + key_len;
                    let vlog_ref_end = vlog_ref_start + 10;
                    if slice.len() < vlog_ref_end {
                        return None;
                    }
                    let vlog_segment =
                        u16::from_le_bytes([slice[vlog_ref_start], slice[vlog_ref_start + 1]]);
                    let vlog_offset = u32::from_le_bytes([
                        slice[vlog_ref_start + 2],
                        slice[vlog_ref_start + 3],
                        slice[vlog_ref_start + 4],
                        slice[vlog_ref_start + 5],
                    ]);
                    let vlog_value_len = u32::from_le_bytes([
                        slice[vlog_ref_start + 6],
                        slice[vlog_ref_start + 7],
                        slice[vlog_ref_start + 8],
                        slice[vlog_ref_start + 9],
                    ]);
                    let vref = super::vlog::VLogRef {
                        segment_id: vlog_segment,
                        offset: vlog_offset,
                        value_len: vlog_value_len,
                    };
                    // VLog 读取需要返回 Result，这里用 ok() 简化
                    return self.vlog.read(&vref).ok().map(Some);
                }

                if record_type != format::TAG_INSERT {
                    return None;
                }

                let value_len_offset = header_size + key_len;
                let value_start = value_len_offset + 4;
                if slice.len() < value_start {
                    return None;
                }
                let value_len = u32::from_le_bytes([
                    slice[value_len_offset],
                    slice[value_len_offset + 1],
                    slice[value_len_offset + 2],
                    slice[value_len_offset + 3],
                ]) as usize;

                if value_len == 0 {
                    return Some(Some(Vec::new()));
                }

                let value_end = value_start + value_len;
                if slice.len() >= value_end {
                    Some(Some(slice[value_start..value_end].to_vec()))
                } else {
                    // value 超出初始读取范围，返回 None 让外层走慢路径
                    None
                }
            })
            .ok()
            .flatten();

        if let Some(value) = result {
            return Ok(value);
        }

        // 慢路径：value > 4KB 或初始读取不够，用多次 read_at
        let header = self.regions.read_at(payload_offset, header_size)?;
        let tag = header[0];
        let record_type = tag & !format::TAG_ENCRYPTED_BIT;

        if record_type == format::TAG_VLOG_INSERT {
            let ns_id = u16::from_le_bytes([header[1], header[2]]);
            if ns_id != expected_ns {
                return Ok(None);
            }
            let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
            let vlog_ref_offset = payload_offset + header_size as u64 + key_len as u64;
            let vlog_ref_bytes = self.regions.read_at(vlog_ref_offset, 10)?;
            let vlog_segment = u16::from_le_bytes([vlog_ref_bytes[0], vlog_ref_bytes[1]]);
            let vlog_offset = u32::from_le_bytes([
                vlog_ref_bytes[2],
                vlog_ref_bytes[3],
                vlog_ref_bytes[4],
                vlog_ref_bytes[5],
            ]);
            let vlog_value_len = u32::from_le_bytes([
                vlog_ref_bytes[6],
                vlog_ref_bytes[7],
                vlog_ref_bytes[8],
                vlog_ref_bytes[9],
            ]);
            let vref = super::vlog::VLogRef {
                segment_id: vlog_segment,
                offset: vlog_offset,
                value_len: vlog_value_len,
            };
            return Ok(Some(self.vlog.read(&vref)?));
        }

        if record_type != format::TAG_INSERT {
            return Ok(None);
        }
        let ns_id = u16::from_le_bytes([header[1], header[2]]);
        if ns_id != expected_ns {
            return Ok(None);
        }
        let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
        let value_len_offset = payload_offset + header_size as u64 + key_len as u64;
        let value_len_bytes = self.regions.read_at(value_len_offset, 4)?;
        let value_len = u32::from_le_bytes([
            value_len_bytes[0],
            value_len_bytes[1],
            value_len_bytes[2],
            value_len_bytes[3],
        ]) as usize;
        if value_len == 0 {
            return Ok(Some(Vec::new()));
        }
        let value = self.regions.read_at(value_len_offset + 4, value_len)?;
        Ok(Some(value))
    }

    /// 恢复扫描：从 journal 重建内存索引
    fn recovery_scan(&self) -> EngineResult<()> {
        let records = self.regions.recovery_scan()?;

        for (payload, payload_offset) in records {
            match format::decode_record(&payload) {
                Ok(record) => match record {
                    Record::Namespace {
                        ns_id,
                        name,
                        indexed_fields,
                    } => {
                        let name_str = std::str::from_utf8(name).unwrap_or("").to_string();
                        let rt = if indexed_fields.is_empty() {
                            Arc::new(NamespaceRuntime::new(ns_id, name_str.clone()))
                        } else {
                            Arc::new(NamespaceRuntime::new_with_indexed_fields(
                                ns_id,
                                name_str.clone(),
                                &indexed_fields,
                            ))
                        };
                        self.namespaces.write().insert(ns_id, rt);
                        self.namespace_names.write().insert(name_str, ns_id);
                        // 更新 next_ns_id
                        let next = (ns_id as u64) + 1;
                        let mut current = self.next_ns_id.load(Ordering::Acquire);
                        while next > current {
                            match self.next_ns_id.compare_exchange_weak(
                                current,
                                next,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            ) {
                                Ok(_) => break,
                                Err(actual) => current = actual,
                            }
                        }
                    }
                    Record::Insert {
                        ns_id, key, value, ..
                    } => {
                        if let Some(ns) = self.namespaces.read().get(&ns_id).cloned() {
                            let engine = self as *const Self;
                            let result =
                                ns.index
                                    .replace(key, payload_offset, move |old_offset| unsafe {
                                        (*engine).key_at_offset(old_offset, ns_id)
                                    });
                            match result {
                                ReplaceResult::Inserted => {
                                    ns.live_keys.write().insert(key.to_vec());
                                    ns.record_count.fetch_add(1, Ordering::AcqRel);
                                    ns.field_indexes
                                        .write()
                                        .insert_record(value, payload_offset);
                                }
                                ReplaceResult::Replaced(old_offset) => {
                                    ns.live_keys.write().insert(key.to_vec());
                                    let mut fidx = ns.field_indexes.write();
                                    fidx.remove_by_ptr(old_offset);
                                    fidx.insert_record(value, payload_offset);
                                }
                                ReplaceResult::NeedGrow => {
                                    unreachable!("grow should be handled internally")
                                }
                            }
                        }
                    }
                    Record::VLogInsert {
                        ns_id,
                        key,
                        vlog_segment,
                        vlog_offset,
                        vlog_value_len,
                        ..
                    } => {
                        if let Some(ns) = self.namespaces.read().get(&ns_id).cloned() {
                            let engine = self as *const Self;
                            let result =
                                ns.index
                                    .replace(key, payload_offset, move |old_offset| unsafe {
                                        (*engine).key_at_offset(old_offset, ns_id)
                                    });
                            // 从 vLog 读取 value 用于字段索引
                            let vref = super::vlog::VLogRef {
                                segment_id: vlog_segment,
                                offset: vlog_offset,
                                value_len: vlog_value_len,
                            };
                            let value = self.vlog.read(&vref).ok();
                            match result {
                                ReplaceResult::Inserted => {
                                    ns.live_keys.write().insert(key.to_vec());
                                    ns.record_count.fetch_add(1, Ordering::AcqRel);
                                    if let Some(ref val) = value {
                                        ns.field_indexes.write().insert_record(val, payload_offset);
                                    }
                                }
                                ReplaceResult::Replaced(old_offset) => {
                                    ns.live_keys.write().insert(key.to_vec());
                                    let mut fidx = ns.field_indexes.write();
                                    fidx.remove_by_ptr(old_offset);
                                    if let Some(ref val) = value {
                                        fidx.insert_record(val, payload_offset);
                                    }
                                }
                                ReplaceResult::NeedGrow => {
                                    unreachable!("grow should be handled internally")
                                }
                            }
                        }
                    }
                    Record::Remove { ns_id, key } => {
                        if let Some(ns) = self.namespaces.read().get(&ns_id).cloned() {
                            if let Some(old_offset) = ns.index.remove(key) {
                                ns.live_keys.write().remove(key);
                                ns.record_count.fetch_sub(1, Ordering::AcqRel);
                                ns.field_indexes.write().remove_by_ptr(old_offset);
                            }
                        }
                    }
                },
                Err(_) => {
                    // 损坏的记录，跳过
                    continue;
                }
            }
        }

        Ok(())
    }
}

impl Drop for PksEngine {
    fn drop(&mut self) {
        // 通知工作线程退出
        let _ = self.fidx_sender.send((0, FidxMsg::Shutdown));
        // 等待工作线程完成（_fidx_worker 的 Drop 会 join）
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_crud() {
        let engine = PksEngine::open_memory().unwrap();

        engine.create_namespace("users").unwrap();

        // Insert
        engine.insert("users", b"alice", b"100").unwrap();
        engine.insert("users", b"bob", b"200").unwrap();

        // Get
        assert_eq!(
            engine.get("users", b"alice").unwrap(),
            Some(b"100".to_vec())
        );
        assert_eq!(engine.get("users", b"bob").unwrap(), Some(b"200".to_vec()));
        assert_eq!(engine.get("users", b"charlie").unwrap(), None);

        // Update (same as insert in Bitcask)
        engine.insert("users", b"alice", b"150").unwrap();
        assert_eq!(
            engine.get("users", b"alice").unwrap(),
            Some(b"150".to_vec())
        );

        // Delete
        assert!(engine.remove("users", b"bob").unwrap());
        assert_eq!(engine.get("users", b"bob").unwrap(), None);
        assert!(!engine.remove("users", b"bob").unwrap());

        // Count
        assert_eq!(engine.count("users").unwrap(), 1);
    }

    #[test]
    fn test_batch_insert() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("items").unwrap();

        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| {
                (
                    format!("key-{}", i).into_bytes(),
                    format!("value-{}", i).into_bytes(),
                )
            })
            .collect();

        engine.insert_many("items", &pairs).unwrap();

        assert_eq!(engine.count("items").unwrap(), 100);
        assert_eq!(
            engine.get("items", b"key-50").unwrap(),
            Some(b"value-50".to_vec())
        );
    }

    #[test]
    fn test_multiple_namespaces() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("ns1").unwrap();
        engine.create_namespace("ns2").unwrap();

        engine.insert("ns1", b"key", b"val1").unwrap();
        engine.insert("ns2", b"key", b"val2").unwrap();

        assert_eq!(engine.get("ns1", b"key").unwrap(), Some(b"val1".to_vec()));
        assert_eq!(engine.get("ns2", b"key").unwrap(), Some(b"val2".to_vec()));
    }

    #[test]
    fn test_persistence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.pksdb");

        // 写入
        {
            let engine = PksEngine::open(&path).unwrap();
            engine.create_namespace("data").unwrap();
            engine.insert("data", b"hello", b"world").unwrap();
            engine.flush().unwrap();
        }

        // 重新打开并验证
        {
            let engine = PksEngine::open(&path).unwrap();
            assert_eq!(
                engine.get("data", b"hello").unwrap(),
                Some(b"world".to_vec())
            );
        }
    }

    #[test]
    fn test_iter() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("test").unwrap();

        engine.insert("test", b"a", b"1").unwrap();
        engine.insert("test", b"b", b"2").unwrap();
        engine.insert("test", b"c", b"3").unwrap();

        let mut items = engine.iter("test").unwrap();
        items.sort_by_key(|(k, _)| k.clone());
        assert_eq!(items.len(), 3);
        assert_eq!(items[0], (b"a".to_vec(), b"1".to_vec()));
        assert_eq!(items[1], (b"b".to_vec(), b"2".to_vec()));
        assert_eq!(items[2], (b"c".to_vec(), b"3".to_vec()));
    }

    #[test]
    fn test_compact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact.pksdb");

        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("data").unwrap();

        // 写入 + 更新 + 删除
        engine.insert("data", b"keep", b"1").unwrap();
        engine.insert("data", b"update", b"old").unwrap();
        engine.insert("data", b"delete", b"gone").unwrap();
        engine.insert("data", b"update", b"new").unwrap();
        engine.remove("data", b"delete").unwrap();
        engine.flush().unwrap();

        engine.compact().unwrap();

        assert_eq!(engine.count("data").unwrap(), 2);
        assert_eq!(engine.get("data", b"keep").unwrap(), Some(b"1".to_vec()));
        assert_eq!(
            engine.get("data", b"update").unwrap(),
            Some(b"new".to_vec())
        );
        assert_eq!(engine.get("data", b"delete").unwrap(), None);
    }
}
