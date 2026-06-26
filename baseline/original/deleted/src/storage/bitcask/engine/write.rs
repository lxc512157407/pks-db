//! 写入操作模块
//! 包含：打开数据库、创建命名空间、插入数据等写入操作

use super::{EngineError, EngineResult, FidxMsg, NamespaceRuntime, PksEngine};
use super::super::index::ReplaceResult;
use std::path::Path;
use std::sync::Arc;

// ── 异步 field_index 工作线程 ──────────────────────────────────────────

impl PksEngine {
    /// 启动异步 field_index 工作线程
    pub(crate) fn start_fidx_worker(
        namespaces: Arc<parking_lot::RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    ) -> (
        std::sync::mpsc::SyncSender<(u16, FidxMsg)>,
        std::thread::JoinHandle<()>,
    ) {
        let (sender, receiver) = std::sync::mpsc::sync_channel::<(u16, FidxMsg)>(8192);
        let handle = std::thread::spawn(move || {
            let mut batch: Vec<(u16, FidxMsg)> = Vec::with_capacity(256);
            loop {
                match receiver.recv() {
                    Ok(msg) => {
                        batch.push(msg);
                    }
                    Err(_) => break,
                }
                while batch.len() < batch.capacity() {
                    match receiver.try_recv() {
                        Ok(msg) => batch.push(msg),
                        Err(_) => break,
                    }
                }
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
}

// ── 打开/创建引擎 ──────────────────────────────────────────────────────

impl PksEngine {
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
}

// ── 命名空间管理 ────────────────────────────────────────────────────────

impl PksEngine {
    /// 创建命名空间
    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }
        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel) as u16;
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[]);
        self.regions.append(&payload)?;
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
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields);
        self.regions.append(&payload)?;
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

    /// 列出所有命名空间名
    pub fn namespace_names(&self) -> Vec<String> {
        self.namespace_names.read().keys().cloned().collect()
    }
}

// ── 直接数组索引管理 ────────────────────────────────────────────────────

impl PksEngine {
    /// 为命名空间启用直接数组索引
    pub fn enable_direct_index(&self, ns_name: &str, capacity: usize) -> EngineResult<()> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di = DirectIndex::with_capacity(capacity);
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

    /// 获取命名空间运行时 Arc
    #[inline]
    pub(crate) fn get_ns_runtime_arc(&self, name: &str) -> Option<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_names.read().get(name).copied()?;
        self.namespaces.read().get(&ns_id).cloned()
    }
}

// ── 插入操作 ────────────────────────────────────────────────────────────

impl PksEngine {
    /// 插入键值对，返回 record_ptr
    pub fn insert(&self, ns_name: &str, key: &[u8], value: &[u8]) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let payload = if self.vlog.should_separate(value.len()) {
            let vref = self.vlog.append(value)?;
            format::encode_vlog_insert_payload(
                ns.id, key, vref.segment_id, vref.offset, vref.value_len, 0,
            )
        } else {
            format::encode_insert_payload(ns.id, key, value, 0, false)
        };
        let offset = self.regions.append(&payload)?;
        let engine_ptr = self as *const Self;
        let ns_id = ns.id;
        let result = ns.index.replace(key, offset, move |old_offset| {
            unsafe { (*engine_ptr).key_at_offset(old_offset, ns_id) }
        });
        match result {
            ReplaceResult::Inserted => {
                ns.live_keys.write().insert(key.to_vec());
                ns.record_count.fetch_add(1, Ordering::AcqRel);
                ns.field_indexes.write().insert_record(value, offset);
            }
            ReplaceResult::Replaced(old_offset) => {
                ns.live_keys.write().insert(key.to_vec());
                let mut fidx = ns.field_indexes.write();
                fidx.remove_by_ptr(old_offset);
                fidx.insert_record(value, offset);
            }
            ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
        }
        Ok(offset)
    }

    /// 批量插入 — 优化版
    pub fn insert_many(&self, ns_name: &str, pairs: &[(Vec<u8>, Vec<u8>)]) -> EngineResult<Vec<u64>> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;
        let index_items: Vec<(&[u8], u64)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_slice(), batch.offsets[i]))
            .collect();
        let engine_ptr = self as *const Self;
        let results = ns.index.replace_batch(&index_items, move |old_offset| unsafe {
            (*engine_ptr).key_at_offset(old_offset, ns_id)
        });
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
        if !new_key_indices.is_empty() {
            let mut keys_guard = ns.live_keys.write();
            for &i in &new_key_indices {
                keys_guard.insert(pairs[i].0.clone());
            }
            ns.record_count.fetch_add(new_key_indices.len() as u64, Ordering::AcqRel);
        }
        for (old_offset, pair_idx, new_offset) in &fidx_replaces {
            let _ = self.fidx_sender.send((
                ns_id,
                FidxMsg::Replace(*old_offset, pairs[*pair_idx].1.clone(), *new_offset),
            ));
        }
        for (pair_idx, offset) in &fidx_inserts {
            let _ = self.fidx_sender.send((ns_id, FidxMsg::Insert(pairs[*pair_idx].1.clone(), *offset)));
        }
        Ok(batch.offsets.clone())
    }

    /// 批量插入 — 延迟索引版
    pub fn insert_many_raw(&self, ns_name: &str, pairs: &[(Vec<u8>, Vec<u8>)]) -> EngineResult<u64> {
        if pairs.is_empty() {
            return Ok(0);
        }
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;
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
        if count > 0 {
            ns.record_count.fetch_add(count, Ordering::AcqRel);
        }
        Ok(count)
    }

    /// 批量构建二级索引
    pub fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut count: u64 = 0;
        let mut fidx = ns.field_indexes.write();
        let mut keys_guard = ns.live_keys.write();
        ns.index.for_each_entry(|_key, offset| {
            if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
                fidx.insert_record(&value, offset);
                keys_guard.insert(key);
                count += 1;
            }
        });
        Ok(count)
    }
}
