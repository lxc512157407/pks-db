use crate::storage::bitcask::field_index::FieldIndexManager;
use crate::storage::bitcask::index::{hash_key, DirectIndex, PartitionedIndex};
use parking_lot::RwLock;
use std::collections::HashSet;
use std::sync::atomic::AtomicU64;

/// 分片数，与 Index 的 NUM_SHARDS 对齐，确保同一 key 的索引和 live_keys 落在同一分片
const LIVE_KEY_SHARDS: usize = 256;

/// Shared-nothing 分片 live_keys 集合
///
/// 替代原有的 `RwLock<HashSet<Vec<u8>>>` 全局锁。
/// 按 key 哈希分配到 256 个分片（与 LIVE_KEY_SHARDS 对齐），不同 key 的写入互不阻塞，
/// 消除多线程写入路径的全局串行点。
pub(crate) struct ShardedKeySet {
    shards: Vec<RwLock<HashSet<Vec<u8>>>>,
}

impl ShardedKeySet {
    pub(crate) fn new() -> Self {
        let shards = (0..LIVE_KEY_SHARDS)
            .map(|_| RwLock::new(HashSet::new()))
            .collect();
        Self { shards }
    }

    #[inline]
    fn shard_idx(key: &[u8]) -> usize {
        (hash_key(key) as usize) & (LIVE_KEY_SHARDS - 1)
    }

    /// 插入 key（只锁对应分片）
    #[inline]
    pub(crate) fn insert(&self, key: Vec<u8>) {
        let idx = Self::shard_idx(&key);
        self.shards[idx].write().insert(key);
    }

    /// 移除 key（只锁对应分片）
    #[inline]
    pub(crate) fn remove(&self, key: &[u8]) {
        let idx = Self::shard_idx(key);
        self.shards[idx].write().remove(key);
    }

    /// 检查 key 是否存在（只锁对应分片的读锁）
    #[inline]
    pub(crate) fn contains(&self, key: &[u8]) -> bool {
        let idx = Self::shard_idx(key);
        self.shards[idx].read().contains(key)
    }

    /// 收集所有 key（锁全部分片读锁，仅用于低频操作如扫描/清理）
    pub(crate) fn collect_all(&self) -> Vec<Vec<u8>> {
        let mut result = Vec::new();
        for shard in &self.shards {
            result.extend(shard.read().iter().cloned());
        }
        result
    }

    /// 清空所有分片
    pub(crate) fn clear(&self) {
        for shard in &self.shards {
            shard.write().clear();
        }
    }

    /// 返回 key 总数
    pub(crate) fn len(&self) -> usize {
        self.shards
            .iter()
            .map(|s| s.read().len())
            .sum()
    }

    /// 批量插入（按分片分组，每分片只加一次写锁）
    /// W8: 消费 owned keys，move 进 shard 避免 clone
    pub(crate) fn insert_batch(&self, mut keys: Vec<Vec<u8>>) {
        let mut groups: Vec<Vec<usize>> = (0..LIVE_KEY_SHARDS).map(|_| Vec::new()).collect();
        for (idx, key) in keys.iter().enumerate() {
            groups[Self::shard_idx(key)].push(idx);
        }
        for (i, group) in groups.iter().enumerate() {
            if !group.is_empty() {
                let mut shard = self.shards[i].write();
                for &idx in group {
                    // W8: mem::take 真正 move，零 clone
                    shard.insert(std::mem::take(&mut keys[idx]));
                }
            }
        }
    }
}

impl std::fmt::Debug for ShardedKeySet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShardedKeySet")
            .field("shards", &LIVE_KEY_SHARDS)
            .field("len", &self.len())
            .finish()
    }
}

impl Default for ShardedKeySet {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
#[allow(dead_code)]
pub(crate) struct NamespaceRuntime {
    pub(crate) id: u16,
    pub(crate) name: String,
    pub(crate) index: PartitionedIndex,
    pub(crate) live_keys: ShardedKeySet,
    pub(crate) record_count: AtomicU64,
    pub(crate) field_indexes: RwLock<FieldIndexManager>,
    pub(crate) indexed_fields: Vec<String>,
    pub(crate) direct_index: RwLock<Option<DirectIndex>>,
    /// 批量导入后 field_indexes 可能不完整，需降级为全扫描
    pub(crate) field_indexes_dirty: std::sync::atomic::AtomicBool,
}

impl NamespaceRuntime {
    /// H86: 公共初始化逻辑（消除 new/new_with_indexed_fields 重复）
    fn init(id: u16, name: String, indexed_fields: &[String], num_index_shards: usize) -> Self {
        Self {
            id,
            name,
            index: PartitionedIndex::new(num_index_shards),
            live_keys: ShardedKeySet::new(),
            record_count: AtomicU64::new(0),
            field_indexes: RwLock::new(FieldIndexManager::new(indexed_fields)),
            indexed_fields: indexed_fields.to_vec(),
            direct_index: RwLock::new(None),
            field_indexes_dirty: std::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn new(id: u16, name: String, num_index_shards: usize) -> Self {
        Self::init(id, name, &[], num_index_shards)
    }

    pub(crate) fn new_with_indexed_fields(
        id: u16,
        name: String,
        indexed_fields: &[String],
        num_index_shards: usize,
    ) -> Self {
        Self::init(id, name, indexed_fields, num_index_shards)
    }
}
