//! 分片 seqlock 哈希索引 — 批量写操作

use super::hash::hash_key;
use super::hash_index::{Index, ReplaceResult};
use super::shard::NUM_SHARDS;

impl Index {
    /// 批量插入：按 shard 分组，每个 shard 只获取一次锁
    ///
    /// - `items`: (key, offset) 对
    /// - `key_verifier`: 给定偏移，从文件读取该偏移处的 key
    /// - 返回: Vec<(原始索引, ReplaceResult)>
    pub fn replace_batch<F>(
        &self,
        items: &[(&[u8], u64)],
        key_verifier: F,
    ) -> Vec<(usize, ReplaceResult)>
    where
        F: Fn(u64) -> Option<Vec<u8>> + Copy,
    {
        if items.is_empty() {
            return Vec::new();
        }
        let hashes: Vec<u64> = items.iter().map(|(key, _)| hash_key(key)).collect();
        let mut shard_groups: Vec<Vec<usize>> = vec![Vec::new(); NUM_SHARDS];
        for (i, h) in hashes.iter().enumerate() {
            shard_groups[self.shard_index(*h)].push(i);
        }
        let mut results = Vec::with_capacity(items.len());
        for (sid, indices) in shard_groups.iter().enumerate() {
            if indices.is_empty() {
                continue;
            }
            let shard_results =
                self.process_shard_batch(sid, indices, items, &hashes, key_verifier);
            results.extend(shard_results);
        }
        results
    }

    /// 处理单个分片的批量替换（含扩容重试）
    fn process_shard_batch<F>(
        &self,
        shard_id: usize,
        indices: &[usize],
        items: &[(&[u8], u64)],
        hashes: &[u64],
        key_verifier: F,
    ) -> Vec<(usize, ReplaceResult)>
    where
        F: Fn(u64) -> Option<Vec<u8>> + Copy,
    {
        let shard = &self.shards[shard_id];
        let mut need_retry = Vec::new();
        let mut shard_results = Vec::new();
        {
            let inner = shard.inner.read();
            for &i in indices {
                let (key, offset) = items[i];
                let h = hashes[i];
                match Self::replace_attempt(&inner, key, h, offset, &key_verifier) {
                    ReplaceResult::NeedGrow => need_retry.push(i),
                    other => shard_results.push((i, other)),
                }
            }
        }
        if !need_retry.is_empty() {
            let mut inner = shard.inner.write();
            Self::grow(&mut inner);
            let inner = shard.inner.read();
            for &i in &need_retry {
                let (key, offset) = items[i];
                let result = Self::replace_attempt(&inner, key, hashes[i], offset, &key_verifier);
                shard_results.push((i, result));
            }
        }
        shard_results
    }
}
