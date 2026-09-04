//! 分区索引 — shared-nothing 写入 + fan-out 读取
//!
//! 每个 region 拥有独立的 Index，写入时通过线程亲和性路由到当前线程的 index，
//! 实现写入零锁竞争。读取时 fan-out 搜索全部分区。
//!
//! 适用场景：内存模式高并发写入（IoT/日志），key 以追加为主。

use super::hash_index::{Index, ReplaceResult};

// ── 线程亲和性分片分配 ──────────────────────────────────────────────────

thread_local! {
    static THREAD_SHARD_ID: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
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

/// 分区索引：N 个独立 Index，写入按 **key 哈希** 路由，读取 fan-out。
///
/// - `num_shards == 1`：退化为普通 Index，零额外开销
/// - `num_shards > 1`：同一 key 恒落同一分区，保证 replace/覆盖语义正确；
///   不同 key 分散到不同分区，仍能降低单分区锁竞争。
///
/// **历史教训**：此前写入按「线程亲和性」路由（每线程固定一个分区），
/// 导致同一 key 被不同线程写入不同分区 → collect_all_offsets 读到多个
/// offset 副本（concurrent_update_same_row 20 线程更新同一行产生 21 行）。
/// 改为 key 哈希路由后，同一 key 恒落同一分区，replace 正确覆盖。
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
    #[allow(dead_code)] // 观测/调试入口（测试与运维探针用）
    pub fn num_shards(&self) -> usize {
        self.indexes.len()
    }

    /// 按 **key 哈希** 选定写入分区（同一 key 恒落同一分区，保证覆盖语义）。
    ///
    /// 复用 indexes[0] 的哈希函数：`hash(key) % num_shards`。
    /// 单分区时短路返回 0。
    ///
    /// BATCH13-🔴-2: `self.indexes` 为空时 `&self.indexes[0]` 会 panic。
    /// `PartitionedIndex::new()` 已保证 `indexes.len() >= 1`（`num_shards.max(1)`），
    /// 且全仓库仅 `namespace.rs` 通过 `new()` 构造，无直接 `PartitionedIndex { indexes: vec![] }`。
    /// 此处保留防御性断言，防止未来有人直接构造空索引。
    #[inline]
    fn shard_for_key(&self, key: &[u8]) -> &Index {
        if self.indexes.len() <= 1 {
            assert!(
                !self.indexes.is_empty(),
                "PartitionedIndex::indexes must not be empty"
            );
            return &self.indexes[0];
        }
        let h = self.indexes[0].hash(key);
        // hash_index 的 shard_index 取 % NUM_SHARDS（内部子分片），
        // 此处需 PartitionedIndex 层的分区选择：用完整 hash % 顶层分区数。
        let shard = (h as usize) % self.indexes.len();
        &self.indexes[shard]
    }

    // ── 写入路径（key 哈希路由） ──────────────────────────────────────

    pub fn replace<F>(&self, key: &[u8], offset: u64, key_verifier: F) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        self.shard_for_key(key).replace(key, offset, key_verifier)
    }

    pub fn replace_batch<F>(
        &self,
        items: &[(&[u8], u64)],
        key_verifier: F,
    ) -> Vec<(usize, ReplaceResult)>
    where
        F: Fn(u64) -> Option<Vec<u8>> + Copy,
    {
        if self.indexes.len() <= 1 {
            assert!(
                !self.indexes.is_empty(),
                "PartitionedIndex::indexes must not be empty"
            );
            return self.indexes[0].replace_batch(items, key_verifier);
        }
        // 按目标分区分组，逐分区批量替换（保持 replace_batch 的批量优势）。
        // BATCH13-🟡-13: groups HashMap 在 for 循环结束后立即 drop，内存回收及时。
        // 但若 items 极大（如 insert_many 100万行），HashMap 本身可能占用数 MB，
        // 且 entry().or_default() 对首次出现的 shard 分配 Vec 会有多次 realloc。
        // 可优化：预先按 shard 数分桶（如数组+Vec），避免 HashMap 开销。
        let mut groups: std::collections::HashMap<usize, Vec<usize>> =
            std::collections::HashMap::with_capacity(self.indexes.len());
        for (i, (key, _)) in items.iter().enumerate() {
            let h = self.indexes[0].hash(key);
            let shard = (h as usize) % self.indexes.len();
            groups.entry(shard).or_default().push(i);
        }
        // results[k] 对应 items[k] 的结果（与 items 顺序对齐）
        let mut results: Vec<(usize, ReplaceResult)> = Vec::with_capacity(items.len());
        results.resize(items.len(), (0, ReplaceResult::NeedGrow));
        for (shard, global_indices) in groups {
            // 构造该分区的子批次
            let batch_items: Vec<(&[u8], u64)> =
                global_indices.iter().map(|&gi| items[gi]).collect();
            // shard_local_results 的索引是相对 batch_items 的
            let shard_local_results = self.indexes[shard].replace_batch(&batch_items, key_verifier);
            for (local_idx, res) in shard_local_results {
                let global_idx = global_indices[local_idx];
                results[global_idx] = (global_idx, res);
            }
        }
        results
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

    /// key → 内部子分片索引（转发给首分区；观测/调试入口）
    #[allow(dead_code)]
    pub fn key_shard_index(&self, key: &[u8]) -> usize {
        self.indexes[0].key_shard_index(key)
    }
}
