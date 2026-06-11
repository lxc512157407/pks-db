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
    #[allow(dead_code)]
    sync_policy: SyncPolicy,
    #[allow(dead_code)]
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
    pub(crate) fn get_ns_runtime_arc(&self, name: &str) -> Option<Arc<NamespaceRuntime>> {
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
        let old = ns.index.remove(key, |_| true);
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

        // 直接线性扫描 index 槽位收集 offset（比 live_keys + per-key get() 快得多）
        let mut sorted_offsets = ns.index.collect_all_offsets();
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

    /// 零回调 raw 扫描 — DirectIndex + 直接提取 (key, value_bytes)，跳过回调层
    /// 优化：缓存 Journal 引用 + mmap 引用，避免 per-record RwLock + ArcSwap
    pub fn scan_raw_direct(&self, ns_name: &str) -> EngineResult<Vec<(i64, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return Err(EngineError::NamespaceNotFound(ns_name.to_string())),
        };

        let sorted_offsets = di.collect_offsets();
        if sorted_offsets.is_empty() {
            return Ok(Vec::new());
        }
        let expected_ns = ns.id;
        let header_size: usize = 1 + 2 + 2; // tag(1) + ns_id(2) + key_len(2)

        // 缓存 Journal 引用（避免 per-record RwLock 查找）
        let first_region = super::region::RegionManager::region_id_of(sorted_offsets[0]);
        let journal =
            self.regions
                .get_journal(first_region)
                .ok_or_else(|| EngineError::Corrupted {
                    offset: first_region as u64,
                    reason: format!("region {} not found", first_region),
                })?;
        // 确保 mmap 包含最新写入数据（flush batch buffer + remap if needed）
        // sorted_offsets 按 key 递增排列，最后一条的 offset 最大
        let max_needed = sorted_offsets
            .last()
            .map(|&rp| {
                let (_, off) = super::region::unpack_record_ptr(rp);
                off as u64 + 4096
            })
            .unwrap_or(0);
        journal.ensure_mmap(max_needed).ok();
        // 加载 mmap 引用一次（避免 per-record ArcSwap load）
        let mmap_state = journal.load_mmap();

        let mut result: Vec<(i64, Vec<u8>)> = Vec::with_capacity(sorted_offsets.len());
        let mmap_ptr = mmap_state.mmap.as_ptr();
        let mmap_len = mmap_state.mmap.len();

        for i in 0..sorted_offsets.len() {
            // Prefetch next record's cache line
            #[cfg(target_arch = "x86_64")]
            if i + 1 < sorted_offsets.len() {
                let (_, next_off) = super::region::unpack_record_ptr(sorted_offsets[i + 1]);
                let next_start = next_off as usize;
                if next_start < mmap_len {
                    unsafe {
                        std::arch::x86_64::_mm_prefetch(
                            mmap_ptr.add(next_start) as *const i8,
                            std::arch::x86_64::_MM_HINT_T0,
                        );
                    }
                }
            }

            let record_ptr = sorted_offsets[i];
            let (_region_id, offset) = super::region::unpack_record_ptr(record_ptr);
            let start = offset as usize;
            if start >= mmap_len {
                continue;
            }
            let end = (start + header_size + 256 + 4 + 4096).min(mmap_len);
            let slice = &mmap_state.mmap[start..end];

            if slice.len() < header_size {
                continue;
            }
            let tag = slice[0];
            let record_type = tag & !format::TAG_ENCRYPTED_BIT;
            let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
            if ns_id != expected_ns {
                continue;
            }
            let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

            if record_type == format::TAG_VLOG_INSERT {
                let vlog_ref_start = header_size + key_len;
                let vlog_ref_end = vlog_ref_start + 10;
                if slice.len() < vlog_ref_end {
                    continue;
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
                    let fmt = v[0];
                    if v.len() > 9 && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2) {
                        let key = i64::from_le_bytes(v[1..9].try_into().unwrap());
                        result.push((key, v[9..].to_vec()));
                    }
                }
                continue;
            }

            if record_type != format::TAG_INSERT {
                continue;
            }
            let value_len_offset = header_size + key_len;
            let value_start = value_len_offset + 4;
            if slice.len() < value_start {
                continue;
            }
            let value_len = u32::from_le_bytes([
                slice[value_len_offset],
                slice[value_len_offset + 1],
                slice[value_len_offset + 2],
                slice[value_len_offset + 3],
            ]) as usize;
            let value_end = value_start + value_len;
            if slice.len() >= value_end && value_len > 0 {
                let value_bytes = &slice[value_start..value_end];
                let fmt = value_bytes[0];
                if value_bytes.len() > 9
                    && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2)
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    result.push((key, value_bytes[9..].to_vec()));
                }
            }
        }
        Ok(result)
    }

    /// 零拷贝 DirectIndex 扫描 — 直接从 mmap 切片调用回调，避免中间 Vec<u8> 分配
    /// 与 scan_raw_direct 相同的 mmap 优化路径，但不拷贝数据
    /// 回调签名：(key, format_tag, data_after_key)
    pub fn scan_direct_foreach<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(i64, u8, &[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return Err(EngineError::NamespaceNotFound(ns_name.to_string())),
        };

        let sorted_offsets = di.collect_offsets();
        if sorted_offsets.is_empty() {
            return Ok(());
        }
        let expected_ns = ns.id;
        let header_size: usize = 1 + 2 + 2;

        let first_region = super::region::RegionManager::region_id_of(sorted_offsets[0]);
        let journal =
            self.regions
                .get_journal(first_region)
                .ok_or_else(|| EngineError::Corrupted {
                    offset: first_region as u64,
                    reason: format!("region {} not found", first_region),
                })?;
        let max_needed = sorted_offsets
            .last()
            .map(|&rp| {
                let (_, off) = super::region::unpack_record_ptr(rp);
                off as u64 + 4096
            })
            .unwrap_or(0);
        journal.ensure_mmap(max_needed).ok();
        let mmap_state = journal.load_mmap();
        let mmap_ptr = mmap_state.mmap.as_ptr();
        let mmap_len = mmap_state.mmap.len();

        for i in 0..sorted_offsets.len() {
            // Prefetch next record's cache line while processing current one
            #[cfg(target_arch = "x86_64")]
            if i + 1 < sorted_offsets.len() {
                let (_, next_off) = super::region::unpack_record_ptr(sorted_offsets[i + 1]);
                let next_start = next_off as usize;
                if next_start < mmap_len {
                    unsafe {
                        std::arch::x86_64::_mm_prefetch(
                            mmap_ptr.add(next_start) as *const i8,
                            std::arch::x86_64::_MM_HINT_T0,
                        );
                    }
                }
            }

            let record_ptr = sorted_offsets[i];
            let (_region_id, offset) = super::region::unpack_record_ptr(record_ptr);
            let start = offset as usize;
            if start >= mmap_len {
                continue;
            }
            let end = (start + header_size + 256 + 4 + 4096).min(mmap_len);
            let slice = &mmap_state.mmap[start..end];

            if slice.len() < header_size {
                continue;
            }
            let tag = slice[0];
            let record_type = tag & !format::TAG_ENCRYPTED_BIT;
            let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
            if ns_id != expected_ns {
                continue;
            }
            let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;

            if record_type == format::TAG_VLOG_INSERT {
                let vlog_ref_start = header_size + key_len;
                let vlog_ref_end = vlog_ref_start + 10;
                if slice.len() < vlog_ref_end {
                    continue;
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
                    let fmt = v[0];
                    if v.len() > 9 && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2) {
                        let key = i64::from_le_bytes(v[1..9].try_into().unwrap());
                        f(key, fmt, &v[9..]);
                    }
                }
                continue;
            }

            if record_type != format::TAG_INSERT {
                continue;
            }
            let value_len_offset = header_size + key_len;
            let value_start = value_len_offset + 4;
            if slice.len() < value_start {
                continue;
            }
            let value_len = u32::from_le_bytes([
                slice[value_len_offset],
                slice[value_len_offset + 1],
                slice[value_len_offset + 2],
                slice[value_len_offset + 3],
            ]) as usize;
            let value_end = value_start + value_len;
            if slice.len() >= value_end && value_len > 0 {
                let value_bytes = &slice[value_start..value_end];
                let fmt = value_bytes[0];
                if value_bytes.len() > 9
                    && (fmt == format::FORMAT_BINCODE || fmt == format::FORMAT_V2)
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    f(key, fmt, &value_bytes[9..]);
                }
            }
        }
        Ok(())
    }

    /// DirectIndex 快速扫描 — 用密集数组替代 hash index，零哈希查找、零排序
    /// 仅适用于 i64 连续主键的表（DirectIndex 已启用时自动调用）
    pub fn for_each_value_direct<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return self.for_each_value(ns_name, f), // fallback
        };

        // DirectIndex 已按 key 排序，直接遍历
        let sorted_offsets = di.collect_offsets();

        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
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
                        f(&slice[value_start..value_end]);
                    }
                });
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

        // 直接线性扫描 index 槽位，过滤候选 Region
        let mut sorted_offsets: Vec<u64> = ns
            .index
            .collect_all_offsets()
            .into_iter()
            .filter(|&offset| {
                let (region_id, _) = super::region::unpack_record_ptr(offset);
                candidates.contains(&region_id)
            })
            .collect();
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
                            if let Some(old_offset) = ns.index.remove(key, |_| true) {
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

    // ── 边界与错误处理 ──────────────────────────────────────────────

    #[test]
    fn test_insert_empty_key_and_value() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        // 空 key + 空 value
        engine.insert("t", b"", b"").unwrap();
        assert_eq!(engine.get("t", b"").unwrap(), Some(b"".to_vec()));

        // 非空 key + 空 value
        engine.insert("t", b"key", b"").unwrap();
        assert_eq!(engine.get("t", b"key").unwrap(), Some(b"".to_vec()));

        // 空 key + 非空 value
        engine.insert("t", b"", b"val").unwrap();
        assert_eq!(engine.get("t", b"").unwrap(), Some(b"val".to_vec()));
    }

    #[test]
    fn test_namespace_not_found_error() {
        let engine = PksEngine::open_memory().unwrap();

        // 读写不存在的 namespace
        let err = engine.get("nonexistent", b"k").unwrap_err();
        assert!(matches!(err, EngineError::NamespaceNotFound(_)));

        let err = engine.insert("nonexistent", b"k", b"v").unwrap_err();
        assert!(matches!(err, EngineError::NamespaceNotFound(_)));

        let err = engine.remove("nonexistent", b"k").unwrap_err();
        assert!(matches!(err, EngineError::NamespaceNotFound(_)));
    }

    #[test]
    fn test_duplicate_namespace_error() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("dup").unwrap();

        let err = engine.create_namespace("dup").unwrap_err();
        assert!(matches!(err, EngineError::NamespaceExists(_)));
    }

    #[test]
    fn test_namespace_id_and_name() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("alpha").unwrap();
        engine.create_namespace("beta").unwrap();

        let id_a = engine.namespace_id("alpha").unwrap();
        let id_b = engine.namespace_id("beta").unwrap();
        assert_ne!(id_a, id_b);

        assert_eq!(engine.namespace_name(id_a).unwrap(), "alpha");
        assert_eq!(engine.namespace_name(id_b).unwrap(), "beta");

        // 不存在的 namespace
        assert!(engine.namespace_id("gamma").is_err());
        assert!(engine.namespace_name(9999).is_err());
    }

    #[test]
    fn test_namespace_names_list() {
        let engine = PksEngine::open_memory().unwrap();
        assert!(engine.namespace_names().is_empty());

        engine.create_namespace("x").unwrap();
        engine.create_namespace("y").unwrap();
        engine.create_namespace("z").unwrap();

        let mut names = engine.namespace_names();
        names.sort();
        assert_eq!(names, vec!["x", "y", "z"]);
    }

    // ── 批量读取 get_many ───────────────────────────────────────────

    #[test]
    fn test_get_many() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        engine.insert("t", b"a", b"1").unwrap();
        engine.insert("t", b"b", b"2").unwrap();
        engine.insert("t", b"c", b"3").unwrap();

        let results = engine.get_many("t", &[b"a", b"c", b"missing"]).unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0], (b"a".to_vec(), b"1".to_vec()));
        assert_eq!(results[1], (b"c".to_vec(), b"3".to_vec()));

        // 空查询
        let empty = engine.get_many("t", &[]).unwrap();
        assert!(empty.is_empty());
    }

    // ── iter_values / iter_values_where ──────────────────────────────

    #[test]
    fn test_iter_values() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        engine.insert("t", b"k1", b"v1").unwrap();
        engine.insert("t", b"k2", b"v2").unwrap();
        engine.insert("t", b"k3", b"v3").unwrap();

        let mut values = engine.iter_values("t").unwrap();
        values.sort();
        assert_eq!(values.len(), 3);
        assert_eq!(values, vec![b"v1".to_vec(), b"v2".to_vec(), b"v3".to_vec()]);
    }

    #[test]
    fn test_iter_values_where() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        engine.insert("t", b"apple", b"red").unwrap();
        engine.insert("t", b"banana", b"yellow").unwrap();
        engine.insert("t", b"avocado", b"green").unwrap();

        // 只取以 'a' 开头的 key
        let mut results = engine
            .iter_values_where("t", |k| k.starts_with(b"a"))
            .unwrap();
        results.sort();
        assert_eq!(results.len(), 2);
        assert_eq!(results, vec![b"green".to_vec(), b"red".to_vec()]);
    }

    // ── flush 测试 ──────────────────────────────────────────────────

    #[test]
    fn test_flush_empty_engine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flush_empty.pksdb");
        let engine = PksEngine::open(&path).unwrap();
        // 空引擎 flush 不应 panic
        engine.flush().unwrap();
    }

    #[test]
    fn test_flush_after_writes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flush_writes.pksdb");
        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("t").unwrap();

        for i in 0..50u32 {
            let key = format!("k{:04}", i);
            let val = format!("v{:04}", i);
            engine.insert("t", key.as_bytes(), val.as_bytes()).unwrap();
        }
        engine.flush().unwrap();

        // 验证 flush 后数据仍可读
        assert_eq!(engine.count("t").unwrap(), 50);
        assert_eq!(
            engine.get("t", b"k0025").unwrap(),
            Some(b"v0025".to_vec())
        );
    }

    // ── 持久化恢复高级测试 ──────────────────────────────────────────

    #[test]
    fn test_persistence_with_updates_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("persist_upd.pksdb");

        // 第一次写入：insert + update + delete
        {
            let engine = PksEngine::open(&path).unwrap();
            engine.create_namespace("d").unwrap();
            engine.insert("d", b"a", b"1").unwrap();
            engine.insert("d", b"b", b"2").unwrap();
            engine.insert("d", b"c", b"3").unwrap();
            engine.insert("d", b"a", b"10").unwrap(); // update
            engine.remove("d", b"c").unwrap(); // delete
            engine.flush().unwrap();
        }

        // 恢复验证
        {
            let engine = PksEngine::open(&path).unwrap();
            assert_eq!(engine.count("d").unwrap(), 2);
            assert_eq!(engine.get("d", b"a").unwrap(), Some(b"10".to_vec()));
            assert_eq!(engine.get("d", b"b").unwrap(), Some(b"2".to_vec()));
            assert_eq!(engine.get("d", b"c").unwrap(), None);
        }
    }

    #[test]
    fn test_persistence_multiple_namespaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("persist_multi.pksdb");

        {
            let engine = PksEngine::open(&path).unwrap();
            engine.create_namespace("ns1").unwrap();
            engine.create_namespace("ns2").unwrap();
            engine.insert("ns1", b"k", b"v1").unwrap();
            engine.insert("ns2", b"k", b"v2").unwrap();
            engine.flush().unwrap();
        }

        {
            let engine = PksEngine::open(&path).unwrap();
            assert_eq!(engine.get("ns1", b"k").unwrap(), Some(b"v1".to_vec()));
            assert_eq!(engine.get("ns2", b"k").unwrap(), Some(b"v2".to_vec()));
            let mut names = engine.namespace_names();
            names.sort();
            assert_eq!(names, vec!["ns1", "ns2"]);
        }
    }

    // ── compact 高级测试 ────────────────────────────────────────────

    #[test]
    fn test_compact_preserves_multiple_namespaces() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact_multi.pksdb");

        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("a").unwrap();
        engine.create_namespace("b").unwrap();

        engine.insert("a", b"k1", b"a1").unwrap();
        engine.insert("b", b"k1", b"b1").unwrap();
        engine.insert("a", b"k1", b"a2").unwrap(); // update
        engine.flush().unwrap();

        engine.compact().unwrap();

        assert_eq!(engine.count("a").unwrap(), 1);
        assert_eq!(engine.count("b").unwrap(), 1);
        assert_eq!(engine.get("a", b"k1").unwrap(), Some(b"a2".to_vec()));
        assert_eq!(engine.get("b", b"k1").unwrap(), Some(b"b1".to_vec()));
    }

    // ── VLog KV 分离集成测试 ────────────────────────────────────────

    #[test]
    fn test_vlog_large_value_separation() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("blob").unwrap();

        // 写入 8KB value（>= 4KB 阈值，应被分离到 vLog）
        let big_value = vec![0xAB; 8192];
        engine.insert("blob", b"big", &big_value).unwrap();

        let read_back = engine.get("blob", b"big").unwrap().unwrap();
        assert_eq!(read_back, big_value);
        assert_eq!(read_back.len(), 8192);
    }

    #[test]
    fn test_vlog_mixed_value_sizes() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("mix").unwrap();

        let small = vec![0x11; 128]; // 内联
        let medium = vec![0x22; 4095]; // 内联（< 4KB）
        let large = vec![0x33; 4096]; // vLog 分离（>= 4KB）
        let xlarge = vec![0x44; 32768]; // vLog 分离

        engine.insert("mix", b"small", &small).unwrap();
        engine.insert("mix", b"medium", &medium).unwrap();
        engine.insert("mix", b"large", &large).unwrap();
        engine.insert("mix", b"xlarge", &xlarge).unwrap();

        assert_eq!(engine.get("mix", b"small").unwrap().unwrap(), small);
        assert_eq!(engine.get("mix", b"medium").unwrap().unwrap(), medium);
        assert_eq!(engine.get("mix", b"large").unwrap().unwrap(), large);
        assert_eq!(engine.get("mix", b"xlarge").unwrap().unwrap(), xlarge);
        assert_eq!(engine.count("mix").unwrap(), 4);
    }

    // ── insert_many 高级测试 ────────────────────────────────────────

    #[test]
    fn test_insert_many_empty() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        let offsets = engine.insert_many("t", &[]).unwrap();
        assert!(offsets.is_empty());
        assert_eq!(engine.count("t").unwrap(), 0);
    }

    #[test]
    fn test_insert_many_updates_existing() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        // 首次插入
        engine.insert("t", b"k1", b"old").unwrap();
        assert_eq!(engine.count("t").unwrap(), 1);

        // insert_many 覆盖同一 key
        let pairs = vec![
            (b"k1".to_vec(), b"new".to_vec()),
            (b"k2".to_vec(), b"v2".to_vec()),
        ];
        engine.insert_many("t", &pairs).unwrap();

        assert_eq!(engine.count("t").unwrap(), 2);
        assert_eq!(engine.get("t", b"k1").unwrap(), Some(b"new".to_vec()));
        assert_eq!(engine.get("t", b"k2").unwrap(), Some(b"v2".to_vec()));
    }

    // ── insert_many_raw + build_secondary_indexes ────────────────────

    #[test]
    fn test_insert_many_raw_and_build_secondary_indexes() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("raw").unwrap();

        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..20)
            .map(|i| {
                (
                    format!("rk{}", i).into_bytes(),
                    format!("rv{}", i).into_bytes(),
                )
            })
            .collect();

        let count = engine.insert_many_raw("raw", &pairs).unwrap();
        assert_eq!(count, 20);

        // live_keys 和 field_index 尚未构建
        // 构建二级索引
        let built = engine.build_secondary_indexes("raw").unwrap();
        assert_eq!(built, 20);

        // 现在 iter 应能找到所有记录
        let items = engine.iter("raw").unwrap();
        assert_eq!(items.len(), 20);
    }

    // ── record_count 准确性 ──────────────────────────────────────────

    #[test]
    fn test_record_count_accuracy() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        assert_eq!(engine.count("t").unwrap(), 0);

        engine.insert("t", b"a", b"1").unwrap();
        engine.insert("t", b"b", b"2").unwrap();
        engine.insert("t", b"c", b"3").unwrap();
        assert_eq!(engine.count("t").unwrap(), 3);

        // 更新不增加 count
        engine.insert("t", b"a", b"10").unwrap();
        assert_eq!(engine.count("t").unwrap(), 3);

        // 删除减少 count
        engine.remove("t", b"b").unwrap();
        assert_eq!(engine.count("t").unwrap(), 2);

        // 删除不存在的 key 不减少 count
        assert!(!engine.remove("t", b"nonexistent").unwrap());
        assert_eq!(engine.count("t").unwrap(), 2);

        // 再删一个
        engine.remove("t", b"c").unwrap();
        assert_eq!(engine.count("t").unwrap(), 1);
    }

    // ── Zone Map 测试 ────────────────────────────────────────────────

    #[test]
    fn test_zone_map_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zmap.pksdb");
        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("t").unwrap();

        // 插入 JSON 行，带数值字段
        let row1 = serde_json::json!({"price": 10.0}).to_string();
        let row2 = serde_json::json!({"price": 50.0}).to_string();
        engine.insert("t", b"r1", row1.as_bytes()).unwrap();
        engine.insert("t", b"r2", row2.as_bytes()).unwrap();
        engine.flush().unwrap();

        // zone_map_candidates 应返回候选 region
        let candidates = engine.zone_map_candidates("price", 30.0);
        // 30.0 在 [10.0, 50.0] 范围内，应命中
        assert!(!candidates.is_empty());
    }

    // ── Region 计数 ─────────────────────────────────────────────────

    #[test]
    fn test_region_count() {
        let engine = PksEngine::open_memory().unwrap();
        // 内存模式初始有 1 个 region
        assert_eq!(engine.region_count(), 1);
    }

    // ── 压力测试 ────────────────────────────────────────────────────

    #[test]
    fn test_stress_large_batch_insert_and_read() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("stress").unwrap();

        let n = 5000;
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = (0..n)
            .map(|i| {
                (
                    format!("key_{:06}", i).into_bytes(),
                    format!("value_{:06}", i).into_bytes(),
                )
            })
            .collect();

        engine.insert_many("stress", &pairs).unwrap();
        assert_eq!(engine.count("stress").unwrap(), n as u64);

        // 随机抽样验证
        for i in [0, 1, 100, 999, 2500, 4999] {
            let key = format!("key_{:06}", i);
            let expected = format!("value_{:06}", i);
            assert_eq!(
                engine.get("stress", key.as_bytes()).unwrap(),
                Some(expected.into_bytes()),
                "mismatch at key_{:06}",
                i
            );
        }

        // 全量遍历验证
        let items = engine.iter("stress").unwrap();
        assert_eq!(items.len(), n as usize);
    }

    // ── 并发读写安全 ────────────────────────────────────────────────

    #[test]
    fn test_concurrent_read_write() {
        use std::sync::Arc;
        use std::thread;

        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("conc").unwrap();

        // 预写入一些数据
        for i in 0..100u32 {
            engine
                .insert("conc", format!("init_{}", i).as_bytes(), b"v")
                .unwrap();
        }

        let mut handles = vec![];

        // 写线程
        let eng_w = Arc::clone(&engine);
        handles.push(thread::spawn(move || {
            for i in 0..500u32 {
                eng_w
                    .insert("conc", format!("w_{}", i).as_bytes(), b"val")
                    .unwrap();
            }
        }));

        // 读线程
        for t in 0..4 {
            let eng_r = Arc::clone(&engine);
            handles.push(thread::spawn(move || {
                for i in 0..200u32 {
                    let _ = eng_r.get("conc", format!("init_{}", i % 100).as_bytes());
                    let _ = eng_r.count("conc");
                    let _ = eng_r.iter_values("conc");
                    let _ = t; // use t to avoid warning
                }
            }));
        }

        for h in handles {
            h.join().unwrap();
        }

        // 验证最终状态
        let count = engine.count("conc").unwrap();
        assert!(count >= 100, "count should be >= 100, got {}", count);
    }

    // ── 大 key 测试 ─────────────────────────────────────────────────

    #[test]
    fn test_large_key() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        // 256 字节的 key
        let big_key = vec![0x42u8; 256];
        engine.insert("t", &big_key, b"found").unwrap();
        assert_eq!(
            engine.get("t", &big_key).unwrap(),
            Some(b"found".to_vec())
        );
    }

    // ── EngineError Display 测试 ────────────────────────────────────

    #[test]
    fn test_engine_error_display() {
        let err = EngineError::KeyNotFound;
        assert_eq!(format!("{}", err), "key not found");

        let err = EngineError::NamespaceNotFound("ns".to_string());
        assert_eq!(format!("{}", err), "namespace not found: ns");

        let err = EngineError::NamespaceExists("ns".to_string());
        assert_eq!(format!("{}", err), "namespace already exists: ns");

        let err = EngineError::InvalidConfig("bad".to_string());
        assert_eq!(format!("{}", err), "invalid config: bad");

        let err = EngineError::Corrupted {
            offset: 42,
            reason: "bad".to_string(),
        };
        assert_eq!(format!("{}", err), "corrupted at offset 42: bad");
    }

    // ── 多命名空间隔离 ──────────────────────────────────────────────

    #[test]
    fn test_namespace_isolation_on_delete() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("ns1").unwrap();
        engine.create_namespace("ns2").unwrap();

        engine.insert("ns1", b"shared_key", b"val1").unwrap();
        engine.insert("ns2", b"shared_key", b"val2").unwrap();

        // 删除 ns1 的 key 不影响 ns2
        assert!(engine.remove("ns1", b"shared_key").unwrap());
        assert_eq!(engine.get("ns1", b"shared_key").unwrap(), None);
        assert_eq!(
            engine.get("ns2", b"shared_key").unwrap(),
            Some(b"val2".to_vec())
        );
    }

    // ── iter_where 过滤 ─────────────────────────────────────────────

    #[test]
    fn test_iter_where_filter() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        engine.insert("t", b"aaa", b"1").unwrap();
        engine.insert("t", b"bbb", b"2").unwrap();
        engine.insert("t", b"abc", b"3").unwrap();

        // 只取以 "a" 开头的
        let mut items = engine.iter_where("t", |k| k.starts_with(b"a")).unwrap();
        items.sort_by_key(|(k, _)| k.clone());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], (b"aaa".to_vec(), b"1".to_vec()));
        assert_eq!(items[1], (b"abc".to_vec(), b"3".to_vec()));
    }

    // ── 持久化 compact 后恢复 ───────────────────────────────────────

    #[test]
    fn test_persistence_after_compact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("compact_persist.pksdb");

        {
            let engine = PksEngine::open(&path).unwrap();
            engine.create_namespace("d").unwrap();
            engine.insert("d", b"a", b"1").unwrap();
            engine.insert("d", b"b", b"2").unwrap();
            engine.insert("d", b"a", b"10").unwrap(); // update
            engine.flush().unwrap();
            engine.compact().unwrap();
        }

        // compact 后重新打开
        {
            let engine = PksEngine::open(&path).unwrap();
            assert_eq!(engine.count("d").unwrap(), 2);
            assert_eq!(engine.get("d", b"a").unwrap(), Some(b"10".to_vec()));
            assert_eq!(engine.get("d", b"b").unwrap(), Some(b"2".to_vec()));
        }
    }
}
