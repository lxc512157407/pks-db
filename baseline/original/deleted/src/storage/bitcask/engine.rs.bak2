/// PKS-DB 鑷爺 Bitcask 鏁版嵁搴撳紩鎿?///
/// 鍩轰簬 emdb 璁捐鎬濇兂鑷瀹炵幇锛屽叧閿敼杩涳細
/// 1. 鐪熸鐨?group commit锛坋mdb 鐨?Group 閫€鍖栦负 OnEachFlush锛?/// 2. Region-ready 鍒嗗尯鏋舵瀯
/// 3. overflow 閫€鍖栵紙emdb 姘镐笉閫€鍖栵級
/// 4. ArcSwap 鏃犻攣 mmap 璇诲彇
///
/// 鏋舵瀯锛欰ppend-only Log + 鍐呭瓨鍝堝笇绱㈠紩 + mmap 闆舵嫹璐濊
use super::field_index::FieldIndexManager;

/// 寮傛 field_index 鏇存柊娑堟伅
enum FidxMsg {
    /// 鏂拌褰曟彃鍏ワ細(value_bytes, offset)
    Insert(Vec<u8>, u64),
    /// 鏇挎崲璁板綍锛氬垹闄ゆ棫 offset锛屾彃鍏ユ柊 (value_bytes, offset)
    Replace(u64, Vec<u8>, u64),
    /// 鍋滄宸ヤ綔绾跨▼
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

// 鈹€鈹€ 閿欒绫诲瀷 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

// 鈹€鈹€ 鍛藉悕绌洪棿杩愯鏃?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

#[derive(Debug)]
pub(crate) struct NamespaceRuntime {
    id: u16,
    name: String,
    index: Index,
    live_keys: parking_lot::RwLock<HashSet<Vec<u8>>>,
    record_count: AtomicU64,
    /// 瀛楁绱㈠紩锛氫粎瀵?indexed 瀛楁鏋勫缓
    field_indexes: parking_lot::RwLock<FieldIndexManager>,
    /// 閰嶇疆鐨勭储寮曞瓧娈靛垪琛?    indexed_fields: Vec<String>,
    /// 鐩存帴鏁扮粍绱㈠紩锛堣繛缁嚜澧?i64 涓婚敭锛孫(1) 鏃犲搱甯岋級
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

    /// 鍒涘缓甯﹀瓧娈电储寮曢厤缃殑鍛藉悕绌洪棿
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

// 鈹€鈹€ 鏁版嵁搴撳紩鎿?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

pub struct PksEngine {
    regions: RegionManager,
    /// vLog KV 鍒嗙灞?    vlog: VLogManager,
    /// 鍛藉悕绌洪棿 id 鈫?杩愯鏃讹紙Arc 鍏变韩缁欏紓姝?worker锛?    namespaces: Arc<parking_lot::RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    /// 鍛藉悕绌洪棿 name 鈫?id
    namespace_names: parking_lot::RwLock<HashMap<String, u16>>,
    /// 涓嬩竴涓懡鍚嶇┖闂?id
    next_ns_id: AtomicU64,
    #[allow(dead_code)]
    sync_policy: SyncPolicy,
    #[allow(dead_code)]
    path: Option<PathBuf>,
    /// 寮傛 field_index 鏇存柊閫氶亾 (ns_id, FidxMsg)
    fidx_sender: std::sync::mpsc::SyncSender<(u16, FidxMsg)>,
    /// 宸ヤ綔绾跨▼鍙ユ焺锛圖rop 鏃跺彂閫?Shutdown锛?    _fidx_worker: Option<std::thread::JoinHandle<()>>,
}

impl PksEngine {
    /// 鍚姩寮傛 field_index 宸ヤ綔绾跨▼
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
                // 闃诲绛夊緟绗竴鏉℃秷鎭?                match receiver.recv() {
                    Ok(msg) => {
                        batch.push(msg);
                    }
                    Err(_) => break, // 閫氶亾鍏抽棴
                }
                // 闈為樆濉炴敹闆嗘洿澶氭秷鎭紙drain锛?                while batch.len() < batch.capacity() {
                    match receiver.try_recv() {
                        Ok(msg) => batch.push(msg),
                        Err(_) => break,
                    }
                }
                // 澶勭悊鎵规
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

    /// 鎵撳紑鎸佷箙鍖栨暟鎹簱
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    /// 鎵撳紑鎸佷箙鍖栨暟鎹簱锛堟寚瀹氬悓姝ョ瓥鐣ワ級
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

        // 鎭㈠鎵弿
        engine.recovery_scan()?;
        Ok(engine)
    }

    /// 鎵撳紑鍐呭瓨鏁版嵁搴?    pub fn open_memory() -> EngineResult<Self> {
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

    // 鈹€鈹€ 鍛藉悕绌洪棿绠＄悊 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 鍒涘缓鍛藉悕绌洪棿
    pub fn create_namespace(&self, name: &str) -> EngineResult<()> {
        {
            let names = self.namespace_names.read();
            if names.contains_key(name) {
                return Err(EngineError::NamespaceExists(name.to_string()));
            }
        }

        let ns_id = self.next_ns_id.fetch_add(1, Ordering::AcqRel) as u16;

        // 鍐欏叆 Namespace 璁板綍鍒?journal
        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), &[]);
        self.regions.append(&payload)?;

        // 娉ㄥ唽鍒板唴瀛?        let rt = Arc::new(NamespaceRuntime::new(ns_id, name.to_string()));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    /// 鍒涘缓甯﹀瓧娈电储寮曢厤缃殑鍛藉悕绌洪棿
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

        // 鍐欏叆 Namespace 璁板綍鍒?journal锛堝寘鍚?indexed_fields锛?        let payload = format::encode_namespace_payload(ns_id, name.as_bytes(), indexed_fields);
        self.regions.append(&payload)?;

        // 娉ㄥ唽鍒板唴瀛橈紙甯﹀瓧娈电储寮曪級
        let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
            ns_id,
            name.to_string(),
            indexed_fields,
        ));
        self.namespaces.write().insert(ns_id, rt);
        self.namespace_names.write().insert(name.to_string(), ns_id);

        Ok(())
    }

    /// 鑾峰彇鍛藉悕绌洪棿 ID
    pub fn namespace_id(&self, name: &str) -> EngineResult<u16> {
        self.namespace_names
            .read()
            .get(name)
            .copied()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    /// 鑾峰彇鍛藉悕绌洪棿鍚嶇О
    pub fn namespace_name(&self, ns_id: u16) -> EngineResult<String> {
        self.namespaces
            .read()
            .get(&ns_id)
            .map(|rt| rt.name.clone())
            .ok_or_else(|| EngineError::NamespaceNotFound(format!("id={}", ns_id)))
    }

    // 鈹€鈹€ 鐩存帴鏁扮粍绱㈠紩绠＄悊 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 涓哄懡鍚嶇┖闂村惎鐢ㄧ洿鎺ユ暟缁勭储寮曪紙杩炵画鑷 i64 涓婚敭涓撶敤锛?    /// 浠?live_keys 閲嶅缓绱㈠紩鏄犲皠
    pub fn enable_direct_index(&self, ns_name: &str, capacity: usize) -> EngineResult<()> {
        let ns = self.get_ns_runtime(ns_name)?;
        let di = DirectIndex::with_capacity(capacity);
        // 浠?live_keys 閲嶅缓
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

    /// 鑾峰彇鍛藉悕绌洪棿杩愯鏃?Arc锛堜緵 BitcaskBackend 璁块棶 direct_index 绛夛級
    #[inline]
    pub(crate) fn get_ns_runtime_arc(&self, name: &str) -> Option<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_names.read().get(name).copied()?;
        self.namespaces.read().get(&ns_id).cloned()
    }

    // 鈹€鈹€ CRUD 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 鎻掑叆閿€煎锛岃繑鍥?record_ptr锛堢敤浜庣洿鎺ョ储寮曡拷韪級
    pub fn insert(&self, ns_name: &str, key: &[u8], value: &[u8]) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;

        let payload = if self.vlog.should_separate(value.len()) {
            // 澶?value锛氬啓鍏?vLog锛宩ournal 瀛?VLogRef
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
            // 灏?value锛氬唴鑱斿瓨鍌?            format::encode_insert_payload(ns.id, key, value, 0, false)
        };

        let offset = self.regions.append(&payload)?;

        let engine_ptr = self as *const Self;
        let ns_id = ns.id;
        let result = ns.index.replace(key, offset, move |old_offset| {
            // SAFETY: engine_ptr 鎸囧悜 self锛屽湪 replace 鍥炶皟鏈熼棿浠嶇劧鏈夋晥
            unsafe { (*engine_ptr).key_at_offset(old_offset, ns_id) }
        });

        match result {
            ReplaceResult::Inserted => {
                ns.live_keys.write().insert(key.to_vec());
                ns.record_count.fetch_add(1, Ordering::AcqRel);
                // 鏇存柊瀛楁绱㈠紩
                ns.field_indexes.write().insert_record(value, offset);
            }
            ReplaceResult::Replaced(old_offset) => {
                ns.live_keys.write().insert(key.to_vec());
                // 瀛楁绱㈠紩锛氬厛绉婚櫎鏃ц褰曪紝鍐嶆彃鍏ユ柊璁板綍
                let mut fidx = ns.field_indexes.write();
                fidx.remove_by_ptr(old_offset);
                fidx.insert_record(value, offset);
            }
            ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
        }
        Ok(offset)
    }

    /// 鎵归噺鎻掑叆 鈥?浼樺寲鐗堬紙鎵归噺缂栫爜 + replace_batch + 鎵归噺 field_index/live_keys锛?    /// 杩斿洖姣忎釜 key 瀵瑰簲鐨?record_ptr锛堜緵鐩存帴绱㈠紩杩借釜锛?    pub fn insert_many(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<Vec<u64>> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        // Step 1: 涓茶缂栫爜
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }

        // Step 2: 鎵归噺鍐欏叆 journal锛堜竴娆￠攣 + 涓€娆″啓鍏ワ級
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        // Step 3: 鎵归噺鏇存柊 hash index锛坮eplace_batch 鎸?shard 鍒嗙粍锛屾瘡 shard 涓€娆￠攣锛?        let index_items: Vec<(&[u8], u64)> = pairs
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

        // 鏀堕泦 field_index 鍜?live_keys 鏇存柊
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

        // 鎵归噺鏇存柊 live_keys锛堜竴娆￠攣锛屽彧娣诲姞鏂?key锛?        if !new_key_indices.is_empty() {
            let mut keys_guard = ns.live_keys.write();
            for &i in &new_key_indices {
                keys_guard.insert(pairs[i].0.clone());
            }
            ns.record_count
                .fetch_add(new_key_indices.len() as u64, Ordering::AcqRel);
        }

        // 寮傛鏇存柊 field_index 鈥?閫氳繃 channel 鍙戦€佺粰鍚庡彴绾跨▼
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

    /// 鎵归噺鎻掑叆 鈥?寤惰繜绱㈠紩鐗堬紙鍙啓 journal + hash index锛岃烦杩?field_index/live_keys锛?    /// 閫傜敤浜庢壒閲忓鍏ュ満鏅紝涔嬪悗鍙皟鐢?build_secondary_indexes 鎵归噺鏋勫缓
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

        // Step 1: 涓茶缂栫爜
        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false));
        }

        // Step 2: 鎵归噺鍐欏叆 journal
        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        // Step 3: 鍙洿鏂?hash index锛堣烦杩?field_index 鍜?live_keys锛?        let mut count: u64 = 0;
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

        // 鍙洿鏂?record_count锛堜笉鏇存柊 live_keys 鍜?field_index锛?        if count > 0 {
            ns.record_count.fetch_add(count, Ordering::AcqRel);
        }

        Ok(count)
    }

    /// 鎵归噺鏋勫缓浜岀骇绱㈠紩锛坒ield_index + live_keys锛?    /// 閬嶅巻鎵€鏈夊凡瀛樺偍璁板綍锛屼竴娆℃€ф瀯寤?    pub fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut count: u64 = 0;

        let mut fidx = ns.field_indexes.write();
        let mut keys_guard = ns.live_keys.write();

        // 閬嶅巻 hash index 涓殑鎵€鏈夋潯鐩?        ns.index.for_each_entry(|_key, offset| {
            // 閫氳繃 offset 璇诲彇璁板綍
            if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
                fidx.insert_record(&value, offset);
                keys_guard.insert(key);
                count += 1;
            }
        });

        Ok(count)
    }

    /// 璇诲彇閿€?鈥?浼樺寲锛氬崟娆?mmap 璇诲彇鍚屾椂楠岃瘉 key 鍜岃幏鍙?value
    pub fn get(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;

        // L 蹇€熻矾寰勶細鐩存帴鏁扮粍绱㈠紩 O(1)锛岃烦杩囧搱甯?        if key.len() == 8 {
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

        // 蹇€熻矾寰勶細鍗曟 mmap 璇诲彇楠岃瘉 key + 鑾峰彇 value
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

                // 楠岃瘉 key
                if slice.len() < key_end || slice[header_size..key_end] != *key {
                    return None;
                }

                // VLog 璁板綍璧版參璺緞锛堝竷灞€涓嶅悓锛屼笉鑳芥寜 inline value 瑙ｆ瀽锛?                if record_type == format::TAG_VLOG_INSERT {
                    return None;
                }

                // 璇诲彇 inline value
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
                    // value 瓒呭嚭鍒濆璇诲彇鑼冨洿锛岃繑鍥?None 璁╁灞傝蛋鎱㈣矾寰?                    None
                }
            })
            .ok()
            .flatten();

        if let Some(value) = result {
            return Ok(value);
        }

        // 鎱㈣矾寰勶細value > 4KB锛屼娇鐢?read_value_at 鐨勫姝ヨ鍙?        self.read_value_at(offset, ns.id)
    }

    /// 蹇€熻鍙?value锛堣烦杩?key 纰版挒鏍￠獙锛屼粎鍦?key 宸茬‘璁ゅ瓨鍦ㄦ椂浣跨敤锛?    fn get_unchecked(&self, ns: &NamespaceRuntime, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }

    /// 鎵归噺鑾峰彇澶氫釜閿殑鍊?鈥?姣旈€愪釜 get 鏇撮珮鏁堬紙鍏变韩 namespace 鏌ユ壘锛?    pub fn get_many(&self, ns_name: &str, keys: &[&[u8]]) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        let ns = self.get_ns_runtime(ns_name)?;
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_unchecked(&ns, key)? {
                results.push((key.to_vec(), value));
            }
        }
        Ok(results)
    }

    /// 鍒犻櫎閿?    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        let ns = self.get_ns_runtime(ns_name)?;
        let old = ns.index.remove(key);
        if let Some(old_offset) = old {
            // 鍐欏叆 Remove 璁板綍
            let payload = format::encode_remove_payload(ns.id, key);
            self.regions.append(&payload)?;
            ns.live_keys.write().remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
            // 浠庡瓧娈电储寮曚腑绉婚櫎
            ns.field_indexes.write().remove_by_ptr(old_offset);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// 閬嶅巻鍛藉悕绌洪棿鎵€鏈夐敭鍊煎
    pub fn iter(&self, ns_name: &str) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        self.iter_where(ns_name, |_| true)
    }

    /// 閬嶅巻鍛藉悕绌洪棿鎵€鏈?value锛堜笉杩斿洖 key锛屽噺灏戝垎閰嶏級
    /// 浣跨敤 get_unchecked 璺宠繃 key 纰版挒鏍￠獙锛坘ey 宸蹭粠 live_keys 纭瀛樺湪锛?    pub fn iter_values(&self, ns_name: &str) -> EngineResult<Vec<Vec<u8>>> {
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

    /// 閬嶅巻 value 骞剁洿鎺ュ鐞嗭紙閬垮厤涓棿 Vec 鍒嗛厤锛?    /// 浼樺寲锛氫笉 clone keys锛岀洿鎺ュ湪 read lock 鍐呴亶鍘?    pub fn for_each_value<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        // 鐩存帴绾挎€ф壂鎻?index 妲戒綅鏀堕泦 offset锛堟瘮 live_keys + per-key get() 蹇緱澶氾級
        let mut sorted_offsets = ns.index.collect_all_offsets();
        sorted_offsets.sort_unstable();

        // 闆舵嫹璐濊矾寰勶細inline 璁板綍鐩存帴寮曠敤 mmap锛孷Log 璁板綍璇诲彇鍚庡洖璋?        let expected_ns = ns.id;
        let header_size = 1 + 2 + 2;
        let read_size = header_size + 256 + 4 + 4096;

        // 杞欢棰勫彇锛氬鐞嗗綋鍓嶈褰曟椂棰勫彇涓嬩竴鏉″埌 CPU cache
        const PREFETCH_DIST: usize = 2;
        for i in 0..sorted_offsets.len() {
            // 棰勫彇鍚庣画璁板綍锛堣鐩?L2鈫扡1 寤惰繜 ~100ns锛?            for j in 1..=PREFETCH_DIST {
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
                        // 闆舵嫹璐濓細鐩存帴寮曠敤 mmap 鏁版嵁
                        f(&slice[value_start..value_end]);
                    }
                    // 瓒呭ぇ value (>4KB) 闇€瑕佹參璺緞锛岃烦杩囷紙鏋佸皯瑙侊級
                });
            // 濡傛灉 read_zero_copy 澶辫触锛堝 offset 瓒呭嚭 mmap锛夛紝鍥為€€鍒?read_value_at
            if res.is_err() {
                if let Ok(Some(value)) = self.read_value_at(offset, expected_ns) {
                    f(&value);
                }
            }
        }
        Ok(())
    }

    /// 闆跺洖璋?raw 鎵弿 鈥?DirectIndex + 鐩存帴鎻愬彇 (key, value_bytes)锛岃烦杩囧洖璋冨眰
    /// 浼樺寲锛氱紦瀛?Journal 寮曠敤 + mmap 寮曠敤锛岄伩鍏?per-record RwLock + ArcSwap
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

        // 缂撳瓨 Journal 寮曠敤锛堥伩鍏?per-record RwLock 鏌ユ壘锛?        let first_region = super::region::RegionManager::region_id_of(sorted_offsets[0]);
        let journal =
            self.regions
                .get_journal(first_region)
                .ok_or_else(|| EngineError::Corrupted {
                    offset: first_region as u64,
                    reason: format!("region {} not found", first_region),
                })?;
        // 纭繚 mmap 鍖呭惈鏈€鏂板啓鍏ユ暟鎹紙flush batch buffer + remap if needed锛?        // sorted_offsets 鎸?key 閫掑鎺掑垪锛屾渶鍚庝竴鏉＄殑 offset 鏈€澶?        let max_needed = sorted_offsets
            .last()
            .map(|&rp| {
                let (_, off) = super::region::unpack_record_ptr(rp);
                off as u64 + 4096
            })
            .unwrap_or(0);
        journal.ensure_mmap(max_needed).ok();
        // 鍔犺浇 mmap 寮曠敤涓€娆★紙閬垮厤 per-record ArcSwap load锛?        let mmap_state = journal.load_mmap();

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

    /// 闆舵嫹璐?DirectIndex 鎵弿 鈥?鐩存帴浠?mmap 鍒囩墖璋冪敤鍥炶皟锛岄伩鍏嶄腑闂?Vec<u8> 鍒嗛厤
    /// 涓?scan_raw_direct 鐩稿悓鐨?mmap 浼樺寲璺緞锛屼絾涓嶆嫹璐濇暟鎹?    /// 鍥炶皟绛惧悕锛?key, format_tag, data_after_key)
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

    /// DirectIndex 蹇€熸壂鎻?鈥?鐢ㄥ瘑闆嗘暟缁勬浛浠?hash index锛岄浂鍝堝笇鏌ユ壘銆侀浂鎺掑簭
    /// 浠呴€傜敤浜?i64 杩炵画涓婚敭鐨勮〃锛圖irectIndex 宸插惎鐢ㄦ椂鑷姩璋冪敤锛?    pub fn for_each_value_direct<F>(&self, ns_name: &str, mut f: F) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;
        let di_guard = ns.direct_index.read();
        let di = match di_guard.as_ref() {
            Some(di) => di,
            None => return self.for_each_value(ns_name, f), // fallback
        };

        // DirectIndex 宸叉寜 key 鎺掑簭锛岀洿鎺ラ亶鍘?        let sorted_offsets = di.collect_offsets();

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

    /// Zone Map 瑁佸壀锛氳繑鍥炲彲鑳藉寘鍚?field=value 鐨?Region ID 闆嗗悎
    pub fn zone_map_candidates(&self, field: &str, value: f64) -> std::collections::HashSet<u16> {
        let mut candidates = std::collections::HashSet::new();
        for meta in self.regions.metas() {
            if meta.field_zone.may_match_field(field, value, value) {
                candidates.insert(meta.id);
            }
        }
        candidates
    }

    /// 褰撳墠 Region 鎬绘暟
    pub fn region_count(&self) -> usize {
        self.regions.metas().len()
    }

    /// 鎺掑簭绱㈠紩鑼冨洿鏌ユ壘锛氬灏佸嵃 Region 浣跨敤浜屽垎鏌ユ壘瀹氫綅 record_ptr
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

    /// 鍙湪鍊欓€?Region 鍐呴亶鍘?value锛圸one Map 瑁佸壀鍚庣殑鎵弿锛?    pub fn for_each_value_in_regions<F>(
        &self,
        ns_name: &str,
        candidates: &std::collections::HashSet<u16>,
        mut f: F,
    ) -> EngineResult<()>
    where
        F: FnMut(&[u8]),
    {
        let ns = self.get_ns_runtime(ns_name)?;

        // 鐩存帴绾挎€ф壂鎻?index 妲戒綅锛岃繃婊ゅ€欓€?Region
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

    /// 鎸?key 璋撹瘝閬嶅巻 value锛堝彧杩斿洖 value锛屽噺灏?key clone 寮€閿€锛?    /// 浣跨敤 get_unchecked 璺宠繃 key 纰版挒鏍￠獙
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

    /// 鎸?key 璋撹瘝閬嶅巻鍛藉悕绌洪棿閿€煎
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

    /// 璁板綍鏁?    pub fn count(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        Ok(ns.record_count.load(Ordering::Acquire))
    }

    /// 鍒风洏
    pub fn flush(&self) -> EngineResult<()> {
        self.regions.sync()?;
        self.vlog.sync()?;
        Ok(())
    }

    // 鈹€鈹€ 瀛楁绱㈠紩鏌ヨ 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 閫氳繃瀛楁绱㈠紩绛夊€兼煡璇紝杩斿洖鍖归厤鐨勯敭鍊煎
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
                // 闇€瑕佽幏鍙?key
                if let Some(key) = self.key_at_offset(ptr, ns.id) {
                    result.push((key, value_bytes));
                }
            }
        }
        Ok(result)
    }

    /// 閫氳繃瀛楁绱㈠紩 AND 鏌ヨ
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

    /// 閫氳繃瀛楁绱㈠紩 OR 鏌ヨ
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

    /// 鍦ㄧ嚎鍘嬬缉锛氬彧淇濈暀瀛樻椿璁板綍
    pub fn compact(&self) -> EngineResult<()> {
        // 鍏堝埛鐩樼‘淇濇墍鏈夌紦鍐叉暟鎹惤鐩?        self.regions.sync()?;

        // 鏀堕泦鎵€鏈夊懡鍚嶇┖闂寸殑瀛樻椿璁板綍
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
                        // 浠?vLog 璇诲洖 value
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

        // 鍐欏叆涓存椂鏂囦欢
        let tmp_path = self.regions.path().with_extension("compact.tmp");
        let tmp_journal = Journal::open(&tmp_path, SyncPolicy::WriteThrough)?;

        // 鍏堝啓鍏?Namespace 璁板綍
        for rt in nss.values() {
            let payload =
                format::encode_namespace_payload(rt.id, rt.name.as_bytes(), &rt.indexed_fields);
            tmp_journal.append(&payload)?;
        }

        // 鍐欏叆瀛樻椿璁板綍锛坈ompact 鍚庡叏閮ㄥ唴鑱旓紝涓嶅啀鍒嗙锛?        let mut compact_offsets: HashMap<(u16, Vec<u8>), u64> = HashMap::new();
        for ((ns_id, key), value) in &latest {
            let payload = format::encode_insert_payload(*ns_id, key, value, 0, false);
            let offset = tmp_journal.append(&payload)?;
            compact_offsets.insert((*ns_id, key.clone()), pack_record_ptr(0, offset));
        }
        tmp_journal.sync()?;

        // 鍘熷瓙鏇挎崲
        self.regions.swap_file(&tmp_path)?;

        // 閲嶅缓绱㈠紩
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
                // 閲嶅缓瀛楁绱㈠紩
                if let Some(value) = latest.get(&(*ns_id, key.clone())) {
                    rt.field_indexes.write().insert_record(value, *offset);
                }
            }
        }

        Ok(())
    }

    /// 鍒楀嚭鎵€鏈夊懡鍚嶇┖闂村悕
    pub fn namespace_names(&self) -> Vec<String> {
        self.namespace_names.read().keys().cloned().collect()
    }

    // 鈹€鈹€ 鍐呴儴鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    fn get_ns_runtime(&self, name: &str) -> EngineResult<Arc<NamespaceRuntime>> {
        let ns_id = self.namespace_id(name)?;
        self.namespaces
            .read()
            .get(&ns_id)
            .cloned()
            .ok_or_else(|| EngineError::NamespaceNotFound(name.to_string()))
    }

    /// 浠庢枃浠跺亸绉昏鍙?key锛堢敤浜?hash 纰版挒鏍￠獙锛?    /// 浼樺寲锛氬崟娆￠浂鎷疯礉璇诲彇锛屼粠 mmap 鍒囩墖鐩存帴瑙ｆ瀽
    fn key_at_offset(&self, payload_offset: u64, expected_ns: u16) -> Option<Vec<u8>> {
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
        let initial_read = header_size + 256; // 璇诲彇 header + 鏈€澶?256 瀛楄妭 key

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
                    return None; // key 瓒呭嚭鍒濆璇诲彇鑼冨洿
                }
                Some(slice[header_size..key_end].to_vec())
            })
            .ok()
            .flatten()
    }

    /// 浠庡亸绉昏鍙栧畬鏁?key+value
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

    /// 浠庢枃浠跺亸绉昏鍙?value锛堥€忔槑澶勭悊鍐呰仈鍜?vLog 鍒嗙锛?    /// 浼樺寲锛氬崟娆￠浂鎷疯礉璇诲彇锛屼粠 mmap 鍒囩墖鐩存帴瑙ｆ瀽锛屽噺灏?4 娆″垎閰嶅埌 1 娆?    fn read_value_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header_size = 1 + 2 + 2; // tag + ns_id + key_len
                                     // 璇诲彇 header + key + value_len + value锛堣鐩?99% 鐨勮褰曪級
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
                    // VLog 璇诲彇闇€瑕佽繑鍥?Result锛岃繖閲岀敤 ok() 绠€鍖?                    return self.vlog.read(&vref).ok().map(Some);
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
                    // value 瓒呭嚭鍒濆璇诲彇鑼冨洿锛岃繑鍥?None 璁╁灞傝蛋鎱㈣矾寰?                    None
                }
            })
            .ok()
            .flatten();

        if let Some(value) = result {
            return Ok(value);
        }

        // 鎱㈣矾寰勶細value > 4KB 鎴栧垵濮嬭鍙栦笉澶燂紝鐢ㄥ娆?read_at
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

    /// 鎭㈠鎵弿锛氫粠 journal 閲嶅缓鍐呭瓨绱㈠紩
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
                        // 鏇存柊 next_ns_id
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
                            // 浠?vLog 璇诲彇 value 鐢ㄤ簬瀛楁绱㈠紩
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
                    // 鎹熷潖鐨勮褰曪紝璺宠繃
                    continue;
                }
            }
        }

        Ok(())
    }
}

impl Drop for PksEngine {
    fn drop(&mut self) {
        // 閫氱煡宸ヤ綔绾跨▼閫€鍑?        let _ = self.fidx_sender.send((0, FidxMsg::Shutdown));
        // 绛夊緟宸ヤ綔绾跨▼瀹屾垚锛坃fidx_worker 鐨?Drop 浼?join锛?    }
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

        // 鍐欏叆
        {
            let engine = PksEngine::open(&path).unwrap();
            engine.create_namespace("data").unwrap();
            engine.insert("data", b"hello", b"world").unwrap();
            engine.flush().unwrap();
        }

        // 閲嶆柊鎵撳紑骞堕獙璇?        {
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

        // 鍐欏叆 + 鏇存柊 + 鍒犻櫎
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

    // 鈹€鈹€ 杈圭晫涓庨敊璇鐞?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_insert_empty_key_and_value() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        // 绌?key + 绌?value
        engine.insert("t", b"", b"").unwrap();
        assert_eq!(engine.get("t", b"").unwrap(), Some(b"".to_vec()));

        // 闈炵┖ key + 绌?value
        engine.insert("t", b"key", b"").unwrap();
        assert_eq!(engine.get("t", b"key").unwrap(), Some(b"".to_vec()));

        // 绌?key + 闈炵┖ value
        engine.insert("t", b"", b"val").unwrap();
        assert_eq!(engine.get("t", b"").unwrap(), Some(b"val".to_vec()));
    }

    #[test]
    fn test_namespace_not_found_error() {
        let engine = PksEngine::open_memory().unwrap();

        // 璇诲啓涓嶅瓨鍦ㄧ殑 namespace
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

        // 涓嶅瓨鍦ㄧ殑 namespace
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

    // 鈹€鈹€ 鎵归噺璇诲彇 get_many 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // 绌烘煡璇?        let empty = engine.get_many("t", &[]).unwrap();
        assert!(empty.is_empty());
    }

    // 鈹€鈹€ iter_values / iter_values_where 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // 鍙彇浠?'a' 寮€澶寸殑 key
        let mut results = engine
            .iter_values_where("t", |k| k.starts_with(b"a"))
            .unwrap();
        results.sort();
        assert_eq!(results.len(), 2);
        assert_eq!(results, vec![b"green".to_vec(), b"red".to_vec()]);
    }

    // 鈹€鈹€ flush 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_flush_empty_engine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("flush_empty.pksdb");
        let engine = PksEngine::open(&path).unwrap();
        // 绌哄紩鎿?flush 涓嶅簲 panic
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

        // 楠岃瘉 flush 鍚庢暟鎹粛鍙
        assert_eq!(engine.count("t").unwrap(), 50);
        assert_eq!(
            engine.get("t", b"k0025").unwrap(),
            Some(b"v0025".to_vec())
        );
    }

    // 鈹€鈹€ 鎸佷箙鍖栨仮澶嶉珮绾ф祴璇?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_persistence_with_updates_and_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("persist_upd.pksdb");

        // 绗竴娆″啓鍏ワ細insert + update + delete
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

        // 鎭㈠楠岃瘉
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

    // 鈹€鈹€ compact 楂樼骇娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ VLog KV 鍒嗙闆嗘垚娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_vlog_large_value_separation() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("blob").unwrap();

        // 鍐欏叆 8KB value锛?= 4KB 闃堝€硷紝搴旇鍒嗙鍒?vLog锛?        let big_value = vec![0xAB; 8192];
        engine.insert("blob", b"big", &big_value).unwrap();

        let read_back = engine.get("blob", b"big").unwrap().unwrap();
        assert_eq!(read_back, big_value);
        assert_eq!(read_back.len(), 8192);
    }

    #[test]
    fn test_vlog_mixed_value_sizes() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("mix").unwrap();

        let small = vec![0x11; 128]; // 鍐呰仈
        let medium = vec![0x22; 4095]; // 鍐呰仈锛? 4KB锛?        let large = vec![0x33; 4096]; // vLog 鍒嗙锛?= 4KB锛?        let xlarge = vec![0x44; 32768]; // vLog 鍒嗙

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

    // 鈹€鈹€ insert_many 楂樼骇娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // 棣栨鎻掑叆
        engine.insert("t", b"k1", b"old").unwrap();
        assert_eq!(engine.count("t").unwrap(), 1);

        // insert_many 瑕嗙洊鍚屼竴 key
        let pairs = vec![
            (b"k1".to_vec(), b"new".to_vec()),
            (b"k2".to_vec(), b"v2".to_vec()),
        ];
        engine.insert_many("t", &pairs).unwrap();

        assert_eq!(engine.count("t").unwrap(), 2);
        assert_eq!(engine.get("t", b"k1").unwrap(), Some(b"new".to_vec()));
        assert_eq!(engine.get("t", b"k2").unwrap(), Some(b"v2".to_vec()));
    }

    // 鈹€鈹€ insert_many_raw + build_secondary_indexes 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // live_keys 鍜?field_index 灏氭湭鏋勫缓
        // 鏋勫缓浜岀骇绱㈠紩
        let built = engine.build_secondary_indexes("raw").unwrap();
        assert_eq!(built, 20);

        // 鐜板湪 iter 搴旇兘鎵惧埌鎵€鏈夎褰?        let items = engine.iter("raw").unwrap();
        assert_eq!(items.len(), 20);
    }

    // 鈹€鈹€ record_count 鍑嗙‘鎬?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_record_count_accuracy() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        assert_eq!(engine.count("t").unwrap(), 0);

        engine.insert("t", b"a", b"1").unwrap();
        engine.insert("t", b"b", b"2").unwrap();
        engine.insert("t", b"c", b"3").unwrap();
        assert_eq!(engine.count("t").unwrap(), 3);

        // 鏇存柊涓嶅鍔?count
        engine.insert("t", b"a", b"10").unwrap();
        assert_eq!(engine.count("t").unwrap(), 3);

        // 鍒犻櫎鍑忓皯 count
        engine.remove("t", b"b").unwrap();
        assert_eq!(engine.count("t").unwrap(), 2);

        // 鍒犻櫎涓嶅瓨鍦ㄧ殑 key 涓嶅噺灏?count
        assert!(!engine.remove("t", b"nonexistent").unwrap());
        assert_eq!(engine.count("t").unwrap(), 2);

        // 鍐嶅垹涓€涓?        engine.remove("t", b"c").unwrap();
        assert_eq!(engine.count("t").unwrap(), 1);
    }

    // 鈹€鈹€ Zone Map 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_zone_map_candidates() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zmap.pksdb");
        let engine = PksEngine::open(&path).unwrap();
        engine.create_namespace("t").unwrap();

        // 鎻掑叆 JSON 琛岋紝甯︽暟鍊煎瓧娈?        let row1 = serde_json::json!({"price": 10.0}).to_string();
        let row2 = serde_json::json!({"price": 50.0}).to_string();
        engine.insert("t", b"r1", row1.as_bytes()).unwrap();
        engine.insert("t", b"r2", row2.as_bytes()).unwrap();
        engine.flush().unwrap();

        // zone_map_candidates 搴旇繑鍥炲€欓€?region
        let candidates = engine.zone_map_candidates("price", 30.0);
        // 30.0 鍦?[10.0, 50.0] 鑼冨洿鍐咃紝搴斿懡涓?        assert!(!candidates.is_empty());
    }

    // 鈹€鈹€ Region 璁℃暟 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_region_count() {
        let engine = PksEngine::open_memory().unwrap();
        // 鍐呭瓨妯″紡鍒濆鏈?1 涓?region
        assert_eq!(engine.region_count(), 1);
    }

    // 鈹€鈹€ 鍘嬪姏娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // 闅忔満鎶芥牱楠岃瘉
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

        // 鍏ㄩ噺閬嶅巻楠岃瘉
        let items = engine.iter("stress").unwrap();
        assert_eq!(items.len(), n as usize);
    }

    // 鈹€鈹€ 骞跺彂璇诲啓瀹夊叏 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_concurrent_read_write() {
        use std::sync::Arc;
        use std::thread;

        let engine = Arc::new(PksEngine::open_memory().unwrap());
        engine.create_namespace("conc").unwrap();

        // 棰勫啓鍏ヤ竴浜涙暟鎹?        for i in 0..100u32 {
            engine
                .insert("conc", format!("init_{}", i).as_bytes(), b"v")
                .unwrap();
        }

        let mut handles = vec![];

        // 鍐欑嚎绋?        let eng_w = Arc::clone(&engine);
        handles.push(thread::spawn(move || {
            for i in 0..500u32 {
                eng_w
                    .insert("conc", format!("w_{}", i).as_bytes(), b"val")
                    .unwrap();
            }
        }));

        // 璇荤嚎绋?        for t in 0..4 {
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

        // 楠岃瘉鏈€缁堢姸鎬?        let count = engine.count("conc").unwrap();
        assert!(count >= 100, "count should be >= 100, got {}", count);
    }

    // 鈹€鈹€ 澶?key 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_large_key() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        // 256 瀛楄妭鐨?key
        let big_key = vec![0x42u8; 256];
        engine.insert("t", &big_key, b"found").unwrap();
        assert_eq!(
            engine.get("t", &big_key).unwrap(),
            Some(b"found".to_vec())
        );
    }

    // 鈹€鈹€ EngineError Display 娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

    // 鈹€鈹€ 澶氬懡鍚嶇┖闂撮殧绂?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_namespace_isolation_on_delete() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("ns1").unwrap();
        engine.create_namespace("ns2").unwrap();

        engine.insert("ns1", b"shared_key", b"val1").unwrap();
        engine.insert("ns2", b"shared_key", b"val2").unwrap();

        // 鍒犻櫎 ns1 鐨?key 涓嶅奖鍝?ns2
        assert!(engine.remove("ns1", b"shared_key").unwrap());
        assert_eq!(engine.get("ns1", b"shared_key").unwrap(), None);
        assert_eq!(
            engine.get("ns2", b"shared_key").unwrap(),
            Some(b"val2".to_vec())
        );
    }

    // 鈹€鈹€ iter_where 杩囨护 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_iter_where_filter() {
        let engine = PksEngine::open_memory().unwrap();
        engine.create_namespace("t").unwrap();

        engine.insert("t", b"aaa", b"1").unwrap();
        engine.insert("t", b"bbb", b"2").unwrap();
        engine.insert("t", b"abc", b"3").unwrap();

        // 鍙彇浠?"a" 寮€澶寸殑
        let mut items = engine.iter_where("t", |k| k.starts_with(b"a")).unwrap();
        items.sort_by_key(|(k, _)| k.clone());
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], (b"aaa".to_vec(), b"1".to_vec()));
        assert_eq!(items[1], (b"abc".to_vec(), b"3".to_vec()));
    }

    // 鈹€鈹€ 鎸佷箙鍖?compact 鍚庢仮澶?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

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

        // compact 鍚庨噸鏂版墦寮€
        {
            let engine = PksEngine::open(&path).unwrap();
            assert_eq!(engine.count("d").unwrap(), 2);
            assert_eq!(engine.get("d", b"a").unwrap(), Some(b"10".to_vec()));
            assert_eq!(engine.get("d", b"b").unwrap(), Some(b"2".to_vec()));
        }
    }
}
