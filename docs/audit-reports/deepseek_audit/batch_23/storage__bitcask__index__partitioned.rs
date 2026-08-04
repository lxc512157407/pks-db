//! 分区索引 — shared-nothing 写入 + fan-out 读取
//!
//! 每个 region 拥有独立的 Index，写入时通过线程亲和性路由到当前线程的 index，
//! 实现写入零锁竞争。读取时 fan-out 搜索全部分区。
//!
//! 适用场景：内存模式高并发写入（IoT/日志），key 以追加为主。

use super::hash_index::{Index, ReplaceResult};

// ── 线程亲和性分片分配 ──────────────────────────────────────────────────

thread_local! {
    static THREAD_SHARD_ID: std::cell::Cell<usize> = std::cell::Cell::new(usize::MAX);
}

static THREAD_COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// 获取当前线程的固定 shard index（线程亲和性）
///
/// 与 `insert.rs` 中的 `thread_shard_index` 共享同一个 thread_local，
/// 确保同一线程的 journal 写入和 index 写入落在同一个分区。
#[inline]
pub(crate) fn thread_shard_index(num_shards: usize) -> usize {
    THREAD_SHARD_ID.with(|cell| {
        let v = cell.get();
        if v != usize::MAX && v < num_shards {
            return v;
        }
        let assigned = THREAD_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let shard = assigned % num_shards;
        cell.set(shard);
        shard
    })
}

// ── PartitionedIndex ────────────────────────────────────────────────────

/// 分区索引：N 个独立 Index，写入按线程亲和性路由，读取 fan-out。
///
/// - `num_shards == 1`：退化为普通 Index，零额外开销
/// - `num_shards > 1`：每个线程固定写一个分区，消除跨线程锁竞争
///
/// 读路径 fan-out 复杂度 O(num_shards)，每次为一次 seqlock 无锁读，
/// 8 分区下仍为亚微秒级。
pub(crate) struct PartitionedIndex {
    indexes: Vec<Index>,
}

impl std::fmt::Debug for PartitionedIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PartitionedIndex")
            .field("num_shards", &self.indexes.len())
            .finish()
    }
}

impl PartitionedIndex {
    /// 创建分区索引，`num_shards` 至少为 1
    pub fn new(num_shards: usize) -> Self {
        let n = num_shards.max(1);
        Self {
            indexes: (0..n).map(|_| Index::new()).collect(),
        }
    }

    /// 分区数
    #[inline]
    pub fn num_shards(&self) -> usize {
        self.indexes.len()
    }

    /// 获取当前线程的写入分区
    #[inline]
    fn write_shard(&self) -> &Index {
        let shard = if self.indexes.len() > 1 {
            thread_shard_index(self.indexes.len())
        } else {
            0
        };
        &self.indexes[shard]
    }

    // ── 写入路径（线程亲和性路由） ──────────────────────────────────────

    pub fn replace<F>(&self, key: &[u8], offset: u64, key_verifier: F) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        self.write_shard().replace(key, offset, key_verifier)
    }

    pub fn replace_batch<F>(
        &self,
        items: &[(&[u8], u64)],
        key_verifier: F,
    ) -> Vec<(usize, ReplaceResult)>
    where
        F: Fn(u64) -> Option<Vec<u8>> + Copy,
    {
        self.write_shard().replace_batch(items, key_verifier)
    }

    // ── 读取路径（fan-out 搜索全部分区） ────────────────────────────────

    pub fn get(&self, key: &[u8]) -> Option<u64> {
        for idx in &self.indexes {
            if let Some(off) = idx.get(key) {
                return Some(off);
            }
        }
        None
    }

    pub fn remove<F>(&self, key: &[u8], key_verifier: F) -> Option<u64>
    where
        F: Fn(u64) -> bool,
    {
        let mut result = None;
        for idx in &self.indexes {
            if let Some(off) = idx.remove(key, &key_verifier) {
                result = Some(off);
            }
        }
        result
    }

    pub fn for_each_entry<F>(&self, mut callback: F)
    where
        F: FnMut(&[u8], u64),
    {
        for idx in &self.indexes {
            idx.for_each_entry(&mut callback);
        }
    }

    pub fn collect_all_offsets(&self) -> Vec<u64> {
        let mut offsets = Vec::new();
        for idx in &self.indexes {
            offsets.extend(idx.collect_all_offsets());
        }
        offsets
    }

    pub fn clear(&self) {
        for idx in &self.indexes {
            idx.clear();
        }
    }

    pub fn key_shard_index(&self, key: &[u8]) -> usize {
        self.indexes[0].key_shard_index(key)
    }
}
