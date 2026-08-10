//! 分片 seqlock 哈希索引 — 公共类型与读操作
//!
//! 内存模型: 64 分片 × 初始 1024 槽 × 32 bytes/槽 = 2 MB
//! 负载因子 0.75 触发扩容。读路径: seqlock 无锁。

use super::hash::{hash_key_seeded, random_seed};
use super::shard::{INITIAL_CAPACITY, NUM_SHARDS, Shard, ShardInner};
use super::slot::*;

// ── 公共操作结果 ────────────────────────────────────────────────────────

/// 替换操作结果
#[derive(Debug, Clone)]
pub enum ReplaceResult {
    /// 新插入，无旧值
    Inserted,
    /// 替换了旧值，返回旧偏移
    Replaced(u64),
    /// 需要扩容后重试
    NeedGrow,
}

// ── Index ───────────────────────────────────────────────────────────────

/// 分片 seqlock 哈希索引
///
/// 改进自 emdb index.rs：
/// 1. 哈希函数使用 wyhash 双质数混合（避免 FxHash 的结构化碰撞）
/// 2. overflow map 支持退化回 OCCUPIED（emdb 永不退化）
/// 3. 线性探测 + tombstone 复用（与 emdb 一致）
/// 4. 读路径: seqlock 无锁（与 emdb 一致）
/// 5. 🔴-5: 每实例随机 seed 缓解哈希洪水 DoS
pub struct Index {
    pub(crate) shards: Vec<Shard>,
    /// 🔴-5: 每实例随机种子，混入 `hash_key_seeded`
    hash_seed: u64,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index")
            .field("shard_count", &self.shards.len())
            .finish()
    }
}

impl Default for Index {
    fn default() -> Self {
        Self::new()
    }
}

impl Index {
    /// 创建新的哈希索引，初始化 64 个分片，生成随机哈希种子
    pub fn new() -> Self {
        let hash_seed = random_seed();
        let shards: Vec<Shard> = (0..NUM_SHARDS)
            .map(|_| Shard {
                inner: parking_lot::RwLock::new(ShardInner::new(INITIAL_CAPACITY)),
            })
            .collect();
        Self { shards, hash_seed }
    }

    /// 🔴-5: 对 key 计算带种子的哈希值
    #[inline]
    pub fn hash(&self, key: &[u8]) -> u64 {
        hash_key_seeded(key, self.hash_seed)
    }

    /// 根据哈希值计算分片索引
    #[inline]
    pub(crate) fn shard_index(&self, hash: u64) -> usize {
        (hash as usize) & (NUM_SHARDS - 1)
    }

    /// 返回 key 所在的分片索引（供 insert_many 按分片分组用）
    #[inline]
    pub fn key_shard_index(&self, key: &[u8]) -> usize {
        let h = self.hash(key);
        self.shard_index(h)
    }

    /// 返回分片总数
    #[inline]
    pub fn num_shards(&self) -> usize {
        NUM_SHARDS
    }

    /// 查找 key 对应的文件偏移
    pub fn get(&self, key: &[u8]) -> Option<u64> {
        let h = self.hash(key);
        let shard = &self.shards[self.shard_index(h)];
        let inner = shard.inner.read();
        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let mut spin_count = 0u32;
            loop {
                if let Some(snap) = slot.read() {
                    match snap.state {
                        STATE_EMPTY => return None,
                        STATE_OCCUPIED if snap.hash == h => return Some(snap.offset),
                        STATE_OVERFLOW if snap.hash == h => {
                            if let Some(off) = Self::get_from_overflow(&inner, h, key) {
                                return Some(off);
                            }
                        }
                        _ => {}
                    }
                    break;
                }
                // IDX1 修复：seqlock 读取失败时添加退避；超过阈值后 park_timeout
                // 防止 writer 崩溃后 readers 永久空转。
                spin_count += 1;
                if spin_count < 16 {
                    std::hint::spin_loop();
                } else if spin_count < 1024 {
                    std::thread::yield_now();
                } else {
                    std::thread::park_timeout(std::time::Duration::from_micros(100));
                }
            }
        }
        None
    }

    /// 从 overflow 表中查找 key
    fn get_from_overflow(inner: &ShardInner, hash: u64, key: &[u8]) -> Option<u64> {
        if let Some(entries) = inner.overflow().get(&hash) {
            for (k, off) in entries.iter() {
                // 精确 key 匹配优先
                if k == key {
                    return Some(*off);
                }
                // H121: 扩容残留的合成 key（16 字节 = hash||offset）无法与真实 key 相等，
                // 但 offset 已是该条目的文件偏移，调用方稍后会通过 key_verifier 校验，
                // 这里直接返回 offset 以便读取路径继续走精确比对。
                if k.len() == 16 {
                    // BATCH13-🟡-10: `try_into().unwrap_or([0u8; 8])` 对 16 字节切片恒成功，
                    // unwrap_or 实际不会触发。但若未来 k 长度不足 8（此处已判断 k.len()==16），
                    // 会得到 0 填充的 hash/off，与真实 hash 不匹配，安全降级为 None。
                    let embedded_hash = u64::from_le_bytes(k[..8].try_into().unwrap_or([0u8; 8]));
                    let embedded_off = u64::from_le_bytes(k[8..16].try_into().unwrap_or([0u8; 8]));
                    if embedded_hash == hash && embedded_off == *off {
                        return Some(*off);
                    }
                }
            }
        }
        None
    }

    /// 线性扫描所有分片槽位，收集所有 OCCUPIED + OVERFLOW 的 offset
    ///
    /// 比 live_keys + per-key get() 快得多（顺序内存访问 vs 随机哈希查找）
    pub fn collect_all_offsets(&self) -> Vec<u64> {
        let mut offsets = Vec::new();
        for shard in &self.shards {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        offsets.push(snap.offset);
                    }
                }
            }
            let overflow = inner.overflow();
            for entries in overflow.values() {
                for (_, off) in entries {
                    offsets.push(*off);
                }
            }
        }
        offsets
    }

    /// 遍历所有存活条目（OCCUPIED + OVERFLOW），调用回调函数
    ///
    /// 与 collect_all_offsets / iter_entries / len 保持一致：
    /// 均遍历 slots 中的 OCCUPIED 条目 + overflow map 中的条目。
    /// slots 不存储 key（只存 hash+offset），故 OCCUPIED 条目传 &[]；
    /// overflow 存储真实 key，传实际 key 引用。
    pub fn for_each_entry<F>(&self, mut callback: F)
    where
        F: FnMut(&[u8], u64),
    {
        for shard in self.shards.iter() {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                let snap = 'read: loop {
                    if let Some(s) = slot.read() {
                        break 'read s;
                    }
                    // for_each_entry 遍历全表槽位，单槽 seqlock 读取同样需要 park 兜底
                    //（writer 崩溃时避免全表扫描永久空转）。
                    let mut spin_count = 0u32;
                    loop {
                        if let Some(s) = slot.read() {
                            break 'read s;
                        }
                        spin_count += 1;
                        if spin_count < 16 {
                            std::hint::spin_loop();
                        } else if spin_count < 1024 {
                            std::thread::yield_now();
                        } else {
                            std::thread::park_timeout(std::time::Duration::from_micros(100));
                        }
                    }
                };
                if snap.state == STATE_OCCUPIED {
                    // BATCH13-🟠-5: slots 不存储完整 key（只存 hash+offset），此处无法提供真实 key。
                    // 回调传 &[] 是设计行为：调用方（如 build_secondary_indexes）需通过 offset
                    // 从文件读取 key+value，再做二级索引插入。若需 key，应改用 iter_entries
                    // （返回 (hash, offset)）或从文件按 offset 反查。
                    callback(&[], snap.offset);
                }
            }
            // 遍历 overflow 条目，与 iter_entries/collect_all_offsets/len 一致
            for entries in inner.overflow().values() {
                for (k, off) in entries {
                    callback(k, *off);
                }
            }
        }
    }

    /// 遍历所有存活条目（用于 scan / compact）
    ///
    /// 注意：返回的是 (hash, offset)，engine 需要从文件读取 key
    pub fn iter_entries(&self) -> Vec<(u64, u64)> {
        let mut entries = Vec::new();
        for shard in &self.shards {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        entries.push((snap.hash, snap.offset));
                    }
                }
            }
            for (h, vec) in inner.overflow().iter() {
                for (_, off) in vec {
                    entries.push((*h, *off));
                }
            }
        }
        entries
    }

    /// 返回总记录数（近似值，不含 tombstone）
    pub fn len(&self) -> usize {
        let mut count = 0;
        for shard in &self.shards {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        count += 1;
                    }
                }
            }
            for entries in inner.overflow().values() {
                count += entries.len();
            }
        }
        count
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 清空索引
    pub fn clear(&self) {
        for shard in &self.shards {
            let mut inner = shard.inner.write();
            *inner = ShardInner::new(INITIAL_CAPACITY);
        }
    }
}
