//! 分片 seqlock 哈希索引 — 批量写操作

use std::sync::atomic::Ordering;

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
        let hashes: Vec<u64> = items.iter().map(|(key, _)| self.hash(key)).collect();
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

    /// 处理单个分片的批量替换（含预扩容 + 循环重试）
    ///
    /// H90 修复：原实现在读锁下连续插入不扩容，表填到 ~100% 后线性探测
    /// 从 O(1) 退化为 O(n)，导致 batch insert 在 >5 万 key 时指数级恶化。
    /// 单条路径每次 NeedGrow 立即扩容（负载降 50%），所以始终 O(1)。
    ///
    /// 修复策略：参照业界批量加载标准做法（LevelDB WriteBatch / PostgreSQL
    /// COPY 预分配），在读锁插入前先检查容量是否足够，不足则升级写锁
    /// 循环 grow 直到 75% 负载因子下能容纳全部待插入项。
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
        let batch_len = indices.len();

        // 预扩容：基于真实负载因子，确保插入后负载 < 60%
        //
        // H90 原逻辑用 `batch_len > capacity/4` 判断，完全不感知实际占用数。
        // 当表实际负载已达 90% 但 batch_len < capacity/4 时，不触发扩容，
        // 导致 500 万行压测中探测链随负载升高从 O(1) 退化为 O(n)，吞吐降 2.8 倍。
        //
        // 修复：用 occupied 原子计数算真实负载因子，(current + batch_len) / capacity > 0.6 则 grow。
        loop {
            let need_grow = {
                let inner = shard.inner.read();
                let current = inner.occupied.load(Ordering::Relaxed);
                (current + batch_len) * 10 > inner.capacity * 6
            };
            if !need_grow {
                break;
            }
            let mut inner = shard.inner.write();
            // 双重检查：可能其他线程已扩容
            let current = inner.occupied.load(Ordering::Relaxed);
            if (current + batch_len) * 10 > inner.capacity * 6 {
                Self::grow(&mut inner);
            }
        }

        // 在足够大的表上插入，负载因子 < 75%，探测 O(1)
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
        // 兜底：极少数 hash 碰撞极端情况仍可能 NeedGrow，循环 grow 重试
        // 注意：持有写锁时不能获取读锁（parking_lot 不支持递归），用 Deref 当读用
        if !need_retry.is_empty() {
            let mut inner = shard.inner.write();
            // 循环 grow 直到 need_retry 中不再有 NeedGrow
            loop {
                let still_need_grow = need_retry.iter().any(|&i| {
                    matches!(
                        Self::replace_attempt(
                            &inner,
                            items[i].0,
                            hashes[i],
                            items[i].1,
                            &key_verifier
                        ),
                        ReplaceResult::NeedGrow
                    )
                });
                if still_need_grow {
                    Self::grow(&mut inner);
                } else {
                    break;
                }
            }
            // 最终写入（写锁 guard 通过 Deref 当读锁用）
            for &i in &need_retry {
                let (key, offset) = items[i];
                let result = Self::replace_attempt(&inner, key, hashes[i], offset, &key_verifier);
                shard_results.push((i, result));
            }
        }
        shard_results
    }
}
