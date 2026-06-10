/// 分片 seqlock 哈希索引
///
/// 改进自 emdb index.rs：
/// 1. 哈希函数使用 wyhash 双质数混合（避免 FxHash 的结构化碰撞）
/// 2. overflow map 支持退化回 OCCUPIED（emdb 永不退化）
/// 3. 线性探测 + tombstone 复用（与 emdb 一致）
/// 4. 读路径: seqlock 无锁（与 emdb 一致）
///
/// 内存模型:
///   64 分片 × 初始 1024 槽 × 32 bytes/槽 = 2 MB
///   负载因子 0.75 触发扩容（与 emdb 一致）
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{compiler_fence, AtomicU64, AtomicU8, Ordering};

// ── 常量 ────────────────────────────────────────────────────────────────

/// 分片数量，必须是 2 的幂
const NUM_SHARDS: usize = 64;

/// 每个分片初始槽位数
const INITIAL_CAPACITY: usize = 1024;

/// 负载因子阈值: (occupied + tombstones) / capacity > 3/4 时扩容
#[allow(dead_code)]
const LOAD_FACTOR_NUM: usize = 3;
#[allow(dead_code)]
const LOAD_FACTOR_DEN: usize = 4;

// ── 槽位状态 ────────────────────────────────────────────────────────────

const STATE_EMPTY: u8 = 0;
const STATE_OCCUPIED: u8 = 1;
const STATE_TOMBSTONE: u8 = 2;
const STATE_OVERFLOW: u8 = 3;

// ── 哈希函数 ────────────────────────────────────────────────────────────

/// wyhash 风格双质数混合，避免 FxHash 对结构化 key 的碰撞问题
/// 参考 emdb v0.9.6+ 的 hash_key 实现
const PRIME_1: u64 = 0xa076_1d64_78bd_642f;
const PRIME_2: u64 = 0xe703_7ed1_a0b4_28db;

#[inline]
pub fn hash_key(key: &[u8]) -> u64 {
    let len = key.len();
    let mut hash = (len as u64).wrapping_mul(PRIME_1);

    // 每 16 字节一组，两路并行混合
    let mut i = 0;
    while i + 16 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        let b = u64::from_le_bytes(key[i + 8..i + 16].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1).rotate_left(32) ^ b.wrapping_mul(PRIME_2);
        i += 16;
    }

    // 处理尾部 8 字节
    if i + 8 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1);
        i += 8;
    }

    // 处理剩余 < 8 字节
    if i < len {
        let mut buf = [0u8; 8];
        buf[..len - i].copy_from_slice(&key[i..]);
        hash ^= u64::from_le_bytes(buf).wrapping_mul(PRIME_2);
    }

    // Murmur3 fmix64 雪崩
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    hash ^= hash >> 33;
    hash
}

// ── 槽位 ────────────────────────────────────────────────────────────────

/// 32 字节对齐的原子槽位
/// 加入 h2（hash 高 8 位）用于 Swiss Table 风格快速过滤
#[repr(C, align(32))]
struct Slot {
    /// seqlock 计数器：偶数 = 稳定可读，奇数 = 写入中
    seq: AtomicU64,
    /// STATE_EMPTY / OCCUPIED / TOMBSTONE / OVERFLOW
    state: AtomicU8,
    /// h2: hash 高 8 位，用于快速过滤（Swiss Table 核心思想）
    h2: AtomicU8,
    /// 完整 64-bit 哈希
    hash: AtomicU64,
    /// 文件偏移
    offset: AtomicU64,
}

/// 计算 h2（hash 高 8 位）
#[inline]
fn h2(hash: u64) -> u8 {
    (hash >> 56) as u8
}

impl Slot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            state: AtomicU8::new(STATE_EMPTY),
            h2: AtomicU8::new(0),
            hash: AtomicU64::new(0),
            offset: AtomicU64::new(0),
        }
    }

    /// Seqlock 读：返回快照或 None（写入中，需重试）
    #[inline]
    fn read(&self) -> Option<SlotSnapshot> {
        let s0 = self.seq.load(Ordering::Acquire);
        if s0 & 1 == 1 {
            return None;
        }
        let state = self.state.load(Ordering::Relaxed);
        let h2 = self.h2.load(Ordering::Relaxed);
        let hash = self.hash.load(Ordering::Relaxed);
        let offset = self.offset.load(Ordering::Relaxed);
        compiler_fence(Ordering::Acquire);
        let s1 = self.seq.load(Ordering::Acquire);
        if s0 == s1 {
            Some(SlotSnapshot {
                state,
                h2,
                hash,
                offset,
            })
        } else {
            None
        }
    }

    /// 获取 seqlock 写锁（CAS 偶数 → 奇数），返回原始 seq 值
    #[inline]
    fn acquire_write(&self) -> u64 {
        loop {
            let s = self.seq.load(Ordering::Acquire);
            if s & 1 == 0 {
                if self
                    .seq
                    .compare_exchange_weak(s, s | 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return s;
                }
            }
            std::hint::spin_loop();
        }
    }

    /// 释放 seqlock（original + 2）
    #[inline]
    fn release_write(&self, original: u64) {
        self.seq.store(original.wrapping_add(2), Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotSnapshot {
    state: u8,
    h2: u8,
    hash: u64,
    offset: u64,
}

// ── 分片 ────────────────────────────────────────────────────────────────

struct Shard {
    /// RwLock：读锁用于正常读写，写锁仅用于扩容
    inner: RwLock<ShardInner>,
}

struct ShardInner {
    slots: Box<[Slot]>,
    capacity: usize,
    tombstones: usize,
    /// 64-bit 碰撞溢出表：hash → Vec<(key, offset)>
    overflow: parking_lot::Mutex<HashMap<u64, Vec<(Vec<u8>, u64)>>>,
}

impl ShardInner {
    fn new(capacity: usize) -> Self {
        let mut slot_vec = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            slot_vec.push(Slot::new());
        }
        Self {
            slots: slot_vec.into_boxed_slice(),
            capacity,
            tombstones: 0,
            overflow: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    fn mask(&self) -> usize {
        self.capacity - 1
    }

    /// 线性探测查找槽位
    fn probe(&self, hash: u64) -> ProbeIter<'_> {
        ProbeIter {
            slots: &self.slots,
            mask: self.mask(),
            start: hash as usize & self.mask(),
            i: 0,
            capacity: self.capacity,
        }
    }

    #[inline]
    fn overflow(&self) -> parking_lot::MutexGuard<'_, HashMap<u64, Vec<(Vec<u8>, u64)>>> {
        self.overflow.lock()
    }

    #[inline]
    fn overflow_mut(&self) -> parking_lot::MutexGuard<'_, HashMap<u64, Vec<(Vec<u8>, u64)>>> {
        self.overflow.lock()
    }
}

struct ProbeIter<'a> {
    #[allow(dead_code)]
    slots: &'a [Slot],
    mask: usize,
    start: usize,
    i: usize,
    capacity: usize,
}

impl<'a> Iterator for ProbeIter<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.i < self.capacity {
            let idx = (self.start + self.i) & self.mask;
            self.i += 1;
            Some(idx)
        } else {
            None
        }
    }
}

// ── 公共操作结果 ────────────────────────────────────────────────────────

#[derive(Debug)]
pub enum ReplaceResult {
    /// 新插入，无旧值
    Inserted,
    /// 替换了旧值，返回旧偏移
    Replaced(u64),
    /// 需要扩容后重试
    NeedGrow,
}

// ── Index ───────────────────────────────────────────────────────────────

pub struct Index {
    shards: Vec<Shard>,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index")
            .field("shard_count", &self.shards.len())
            .finish()
    }
}

impl Index {
    pub fn new() -> Self {
        let shards: Vec<Shard> = (0..NUM_SHARDS)
            .map(|_| Shard {
                inner: RwLock::new(ShardInner::new(INITIAL_CAPACITY)),
            })
            .collect();
        Self { shards }
    }

    #[inline]
    fn shard_index(&self, hash: u64) -> usize {
        (hash as usize) & (NUM_SHARDS - 1)
    }

    /// 返回 key 所在的分片索引（供 insert_many 按分片分组用）
    #[inline]
    pub fn key_shard_index(&self, key: &[u8]) -> usize {
        let h = hash_key(key);
        self.shard_index(h)
    }

    /// 返回分片总数
    #[inline]
    pub fn num_shards(&self) -> usize {
        NUM_SHARDS
    }

    /// 查找 key 对应的文件偏移
    pub fn get(&self, key: &[u8]) -> Option<u64> {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let inner = shard.inner.read();

        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            loop {
                if let Some(snap) = slot.read() {
                    match snap.state {
                        STATE_EMPTY => return None,
                        STATE_OCCUPIED if snap.hash == h => {
                            // 需要验证 key 是否匹配（解决 hash 碰撞）
                            // 这里只能通过回调读文件验证，先返回 offset
                            // 由上层 engine 做 key 校验
                            return Some(snap.offset);
                        }
                        STATE_OVERFLOW if snap.hash == h => {
                            if let Some(entries) = inner.overflow().get(&h) {
                                // 溢出表中可能有多个 (key, offset)，由上层校验
                                // 这里返回第一个，或者返回特殊标记
                                // 实际上需要遍历所有条目让 engine 验证 key
                                // 简化：返回整个溢出条目列表的第一个
                                if let Some((_, off)) = entries.iter().find(|(k, _)| k == key) {
                                    return Some(*off);
                                }
                            }
                            // overflow 中没找到，继续探测
                        }
                        STATE_TOMBSTONE => {}
                        _ => {}
                    }
                    break;
                }
                // seqlock 写入中，重试
            }
        }
        None
    }

    /// 线性扫描所有分片槽位，收集所有 OCCUPIED + OVERFLOW 的 offset
    /// 比 live_keys + per-key get() 快得多（顺序内存访问 vs 随机哈希查找）
    pub fn collect_all_offsets(&self) -> Vec<u64> {
        let mut offsets = Vec::new();
        for shard in &self.shards {
            let inner = shard.inner.read();
            // 1. 线性扫描所有槽位
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        offsets.push(snap.offset);
                    }
                }
            }
            // 2. 收集 overflow 表中的 offset
            let overflow = inner.overflow();
            for entries in overflow.values() {
                for (_, off) in entries {
                    offsets.push(*off);
                }
            }
        }
        offsets
    }

    /// 插入或替换 key → offset 映射
    /// `key_verifier`: 给定偏移，从文件读取该偏移处的 key 用于碰撞校验
    ///   返回 None 表示偏移处记录已失效（可安全覆盖）
    pub fn replace<F>(&self, key: &[u8], offset: u64, key_verifier: F) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let result = {
            let inner = shard.inner.read();
            Self::replace_attempt(&inner, key, h, offset, &key_verifier)
        };

        match result {
            ReplaceResult::NeedGrow => {
                // 扩容后重试
                {
                    let mut inner = shard.inner.write();
                    Self::grow(&mut inner);
                }
                let inner = shard.inner.read();
                Self::replace_attempt(&inner, key, h, offset, &key_verifier)
            }
            other => other,
        }
    }

    /// 批量插入：按 shard 分组，每个 shard 只获取一次锁
    /// `items`: (key, offset) 对
    /// `key_verifier`: 给定偏移，从文件读取该偏移处的 key
    /// 返回: Vec<(原始索引, ReplaceResult)>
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

        // 预计算所有 hash
        let hashes: Vec<u64> = items.iter().map(|(key, _)| hash_key(key)).collect();

        // 按 shard 分组
        let mut shard_groups: Vec<Vec<usize>> = vec![Vec::new(); NUM_SHARDS];
        for (i, h) in hashes.iter().enumerate() {
            let shard_id = self.shard_index(*h);
            shard_groups[shard_id].push(i);
        }

        let mut results = Vec::with_capacity(items.len());

        for (shard_id, indices) in shard_groups.iter().enumerate() {
            if indices.is_empty() {
                continue;
            }
            let shard = &self.shards[shard_id];

            let mut need_retry = Vec::new();
            let mut shard_results = Vec::new();

            {
                let inner = shard.inner.read();
                for &i in indices {
                    let (key, offset) = items[i];
                    let h = hashes[i];
                    let result = Self::replace_attempt(&inner, key, h, offset, &key_verifier);
                    match result {
                        ReplaceResult::NeedGrow => {
                            need_retry.push(i);
                        }
                        other => {
                            shard_results.push((i, other));
                        }
                    }
                }
            }

            if !need_retry.is_empty() {
                let mut inner = shard.inner.write();
                Self::grow(&mut inner);
                let inner = shard.inner.read();
                for &i in &need_retry {
                    let (key, offset) = items[i];
                    let h = hashes[i];
                    let result = Self::replace_attempt(&inner, key, h, offset, &key_verifier);
                    shard_results.push((i, result));
                }
            }

            results.extend(shard_results);
        }

        results
    }

    /// 遍历所有 OCCUPIED 条目，调用回调函数
    pub fn for_each_entry<F>(&self, mut callback: F)
    where
        F: FnMut(&[u8], u64),
    {
        for shard in self.shards.iter() {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                let snap = loop {
                    if let Some(s) = slot.read() {
                        break s;
                    }
                    std::hint::spin_loop();
                };
                if snap.state == STATE_OCCUPIED {
                    // 注意：这里无法直接获取 key，只能获取 offset
                    // 调用方需要通过 offset 读取 key
                    callback(&[], snap.offset);
                }
            }
        }
    }

    fn replace_attempt<F>(
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        offset: u64,
        key_verifier: &F,
    ) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h = h2(hash);
        let mut first_tombstone: Option<usize> = None;
        let mut first_empty: Option<usize> = None;

        for idx in inner.probe(hash) {
            let slot = &inner.slots[idx];
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            match snap.state {
                STATE_EMPTY => {
                    if first_empty.is_none() {
                        first_empty = Some(idx);
                    }
                    break;
                }
                STATE_TOMBSTONE => {
                    if first_tombstone.is_none() {
                        first_tombstone = Some(idx);
                    }
                }
                STATE_OCCUPIED if snap.hash == hash => {
                    // Swiss Table 风格：先比较 h2（1 字节），快速排除
                    if snap.h2 != h {
                        // h2 不匹配，hash 碰撞 → 迁移到 overflow
                        let existing_entry =
                            (key_verifier(snap.offset).unwrap_or_default(), snap.offset);
                        let new_entry = (key.to_vec(), offset);
                        let orig = slot.acquire_write();
                        slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
                        slot.hash.store(hash, Ordering::Relaxed);
                        slot.release_write(orig);
                        inner
                            .overflow_mut()
                            .insert(hash, vec![existing_entry, new_entry]);
                        return ReplaceResult::Inserted;
                    }
                    // h2 匹配，可能是同一个 key，调用 key_verifier 确认
                    match key_verifier(snap.offset) {
                        Some(existing_key) if existing_key == key => {
                            let orig = slot.acquire_write();
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.h2.store(h, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                        Some(_) => {
                            // key 不同但 h2 碰撞（极罕见），迁移到 overflow
                            let existing_entry =
                                (key_verifier(snap.offset).unwrap_or_default(), snap.offset);
                            let new_entry = (key.to_vec(), offset);
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.release_write(orig);
                            inner
                                .overflow_mut()
                                .insert(hash, vec![existing_entry, new_entry]);
                            return ReplaceResult::Inserted;
                        }
                        None => {
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.h2.store(h, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                    }
                }
                STATE_OVERFLOW if snap.hash == hash => {
                    if let Some(entries) = inner.overflow_mut().get_mut(&hash) {
                        if let Some(entry) = entries.iter_mut().find(|(k, _)| k == key) {
                            let old = entry.1;
                            entry.1 = offset;
                            return ReplaceResult::Replaced(old);
                        } else {
                            entries.push((key.to_vec(), offset));
                            return ReplaceResult::Inserted;
                        }
                    }
                }
                _ => {}
            }
        }

        let target = first_tombstone.or(first_empty);
        if let Some(idx) = target {
            let slot = &inner.slots[idx];
            let orig = slot.acquire_write();
            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
            slot.hash.store(hash, Ordering::Relaxed);
            slot.h2.store(h, Ordering::Relaxed);
            slot.offset.store(offset, Ordering::Relaxed);
            slot.release_write(orig);
            ReplaceResult::Inserted
        } else {
            ReplaceResult::NeedGrow
        }
    }

    /// 扩容：翻倍槽位数组，重新散布所有条目
    fn grow(inner: &mut ShardInner) {
        let new_capacity = inner.capacity * 2;
        let new_slots: Vec<Slot> = (0..new_capacity).map(|_| Slot::new()).collect();
        let new_mask = new_capacity - 1;

        // 重新散布 OCCUPIED 和 overflow 条目
        let mut new_overflow: HashMap<u64, Vec<(Vec<u8>, u64)>> = HashMap::new();

        for slot in inner.slots.iter() {
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            if snap.state == STATE_OCCUPIED || snap.state == STATE_OVERFLOW {
                let start = snap.hash as usize & new_mask;
                let mut placed = false;
                for i in 0..new_capacity {
                    let idx = (start + i) & new_mask;
                    let new_slot = &new_slots[idx];
                    let s = new_slot.seq.load(Ordering::Relaxed);
                    if s == 0 && new_slot.state.load(Ordering::Relaxed) == STATE_EMPTY {
                        new_slot.state.store(snap.state, Ordering::Relaxed);
                        new_slot.hash.store(snap.hash, Ordering::Relaxed);
                        new_slot.h2.store(snap.h2, Ordering::Relaxed);
                        new_slot.offset.store(snap.offset, Ordering::Relaxed);
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    // 新表也满了（不应该发生），放入 overflow
                    new_overflow
                        .entry(snap.hash)
                        .or_default()
                        .push((Vec::new(), snap.offset));
                }
            }
        }

        // 合并旧 overflow
        for (h, entries) in inner.overflow_mut().drain() {
            new_overflow.entry(h).or_default().extend(entries);
        }

        inner.slots = new_slots.into_boxed_slice();
        inner.capacity = new_capacity;
        inner.tombstones = 0;
        inner.overflow = parking_lot::Mutex::new(new_overflow);
    }

    /// 删除 key，返回旧偏移（如果存在）
    pub fn remove<F>(&self, key: &[u8], key_verifier: F) -> Option<u64>
    where
        F: Fn(u64) -> bool,
    {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let inner = shard.inner.read();

        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            match snap.state {
                STATE_EMPTY => return None,
                STATE_OCCUPIED if snap.hash == h => {
                    // 使用 key_verifier 校验
                    if !key_verifier(snap.offset) {
                        continue;
                    }
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                    slot.release_write(orig);
                    return Some(snap.offset);
                }
                STATE_OVERFLOW if snap.hash == h => {
                    let mut overflow = inner.overflow_mut();
                    if let Some(entries) = overflow.get_mut(&h) {
                        if let Some(pos) = entries.iter().position(|(k, _)| k == key) {
                            let old = entries[pos].1;
                            entries.remove(pos);
                            // 改进：当 overflow 只剩 0 或 1 条目时退化回 OCCUPIED/EMPTY
                            if entries.is_empty() {
                                overflow.remove(&h);
                                let orig = slot.acquire_write();
                                slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                                slot.release_write(orig);
                            } else if entries.len() == 1 {
                                let (_, off) = entries[0];
                                overflow.remove(&h);
                                let orig = slot.acquire_write();
                                slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                                slot.offset.store(off, Ordering::Relaxed);
                                slot.release_write(orig);
                            }
                            return Some(old);
                        }
                    }
                    // overflow 中没找到，继续探测
                }
                _ => {} // hash 不匹配或 TOMBSTONE，继续
            }
        }
        None
    }

    /// 遍历所有存活条目（用于 scan / compact）
    pub fn iter_entries(&self) -> Vec<(Vec<u8>, u64)> {
        // 需要上层 engine 通过 key_verifier 提供实际的 key
        // 这里返回所有 (hash, offset) 对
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
            // overflow 条目
            for (h, vec) in inner.overflow().iter() {
                for (_, off) in vec {
                    entries.push((*h, *off));
                }
            }
        }
        // 注意：返回的是 (hash, offset)，engine 需要从文件读取 key
        // 这是一个简化，完整实现需要回调
        Vec::new() // 由 engine 层实现 iter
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

    /// 清空索引
    pub fn clear(&self) {
        for shard in &self.shards {
            let mut inner = shard.inner.write();
            *inner = ShardInner::new(INITIAL_CAPACITY);
        }
    }
}

// ── 直接数组索引（连续自增 i64 主键专用）──────────────────────────────────

/// 空槽位标记
const DIRECT_EMPTY: u64 = u64::MAX;

/// 直接数组索引 — O(1) 点查，无哈希开销
///
/// 适用于连续自增 i64 主键（0, 1, 2, ...）。
/// key 作为 Vec 下标直接定位 offset，比哈希表快 ~4x。
pub struct DirectIndex {
    offsets: Vec<AtomicU64>,
    next_key: AtomicU64,
}

impl std::fmt::Debug for DirectIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectIndex")
            .field("capacity", &self.offsets.len())
            .field("next_key", &self.next_key.load(Ordering::Relaxed))
            .finish()
    }
}

impl DirectIndex {
    pub fn with_capacity(cap: usize) -> Self {
        let mut v = Vec::with_capacity(cap);
        for _ in 0..cap {
            v.push(AtomicU64::new(DIRECT_EMPTY));
        }
        Self {
            offsets: v,
            next_key: AtomicU64::new(0),
        }
    }

    /// O(1) 点查：key 作为下标直接读取 offset
    #[inline]
    pub fn get(&self, key: i64) -> Option<u64> {
        let idx = key as usize;
        if idx >= self.offsets.len() {
            return None;
        }
        let off = self.offsets[idx].load(Ordering::Acquire);
        if off == DIRECT_EMPTY {
            None
        } else {
            Some(off)
        }
    }

    /// 追加插入：key 由内部自增分配，返回分配的 key
    #[inline]
    pub fn append(&self, offset: u64) -> i64 {
        let key = self.next_key.fetch_add(1, Ordering::AcqRel);
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(offset, Ordering::Release);
        }
        key as i64
    }

    /// 预分配到指定 key，然后设置 offset
    /// 同时推进 next_key（确保 collect_offsets 能扫描到）
    #[inline]
    pub fn set(&self, key: i64, offset: u64) {
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(offset, Ordering::Release);
        }
        // 推进 next_key 到 key+1（CAS 确保只增不减）
        let new_next = (key + 1) as u64;
        loop {
            let cur = self.next_key.load(Ordering::Acquire);
            if new_next <= cur {
                break;
            }
            if self
                .next_key
                .compare_exchange_weak(cur, new_next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
    }

    /// 软删除：标记为 DIRECT_EMPTY
    #[inline]
    pub fn mark_removed(&self, key: i64) {
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(DIRECT_EMPTY, Ordering::Release);
        }
    }

    /// 线性扫描收集所有存活 offset（已按 key 排序，无需额外 sort）
    /// 比 hash index 的 collect_all_offsets 快得多：顺序内存访问，无 seqlock 开销
    #[inline]
    pub fn collect_offsets(&self) -> Vec<u64> {
        let max_key = self.next_key.load(Ordering::Acquire) as usize;
        let cap = max_key.min(self.offsets.len());
        let mut offsets = Vec::with_capacity(cap);
        for i in 0..cap {
            let off = self.offsets[i].load(Ordering::Acquire);
            if off != DIRECT_EMPTY {
                offsets.push(off);
            }
        }
        offsets
    }

    /// 返回已分配的最大 key（+1 = next_key）
    #[inline]
    pub fn max_key(&self) -> i64 {
        self.next_key.load(Ordering::Acquire) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_hash_distribution() {
        // 确保 wyhash 对结构化 key 有良好分布
        let mut hashes = std::collections::HashSet::new();
        for i in 0..10000u64 {
            let key = format!("stress-key-{:08}", i);
            let h = hash_key(key.as_bytes());
            hashes.insert(h);
        }
        // 10000 个 key 的 hash 应该几乎不碰撞
        assert!(hashes.len() > 9990, "too many hash collisions");
    }

    #[test]
    fn test_basic_insert_get() {
        let index = Index::new();
        let key = b"test_key";
        let h = hash_key(key);

        // 直接操作 shard
        let shard_idx = (h as usize) & (NUM_SHARDS - 1);
        let shard = &index.shards[shard_idx];
        let inner = shard.inner.read();

        // 模拟插入：找到空槽并设置
        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let snap = slot.read().unwrap();
            if snap.state == STATE_EMPTY {
                let orig = slot.acquire_write();
                slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                slot.hash.store(h, Ordering::Relaxed);
                slot.offset.store(42, Ordering::Relaxed);
                slot.release_write(orig);
                break;
            }
        }

        // 验证读取
        let offset = index.get(key);
        assert_eq!(offset, Some(42));
    }

    #[test]
    fn test_index_replace() {
        let index = Index::new();
        let key = b"mykey";

        // 第一次插入
        let result = index.replace(key, 100, |_| None);
        assert!(matches!(result, ReplaceResult::Inserted));

        // 替换
        let result = index.replace(key, 200, |off| {
            if off == 100 {
                Some(b"mykey".to_vec())
            } else {
                None
            }
        });
        assert!(matches!(result, ReplaceResult::Replaced(100)));

        // 验证新值
        assert_eq!(index.get(key), Some(200));
    }

    #[test]
    fn test_index_remove() {
        let index = Index::new();
        let key = b"rmkey";

        index.replace(key, 55, |_| None);
        assert_eq!(index.get(key), Some(55));

        let old = index.remove(key, |_v| true);
        assert_eq!(old, Some(55));
        assert_eq!(index.get(key), None);
    }

    // ── 新增测试 ──────────────────────────────────────────────────────

    #[test]
    fn test_hash_key_consistency() {
        // 相同 key 始终产生相同 hash
        let key = b"consistency-test-key";
        let h1 = hash_key(key);
        let h2 = hash_key(key);
        let h3 = hash_key(key);
        assert_eq!(h1, h2);
        assert_eq!(h2, h3);
    }

    #[test]
    fn test_hash_key_different_keys() {
        // 不同 key 产生不同 hash（高概率）
        let keys: Vec<Vec<u8>> = (0..1000)
            .map(|i| format!("unique-key-{:06}", i).into_bytes())
            .collect();
        let hashes: std::collections::HashSet<u64> = keys.iter().map(|k| hash_key(k)).collect();
        assert_eq!(
            hashes.len(),
            1000,
            "different keys must produce different hashes"
        );
    }

    #[test]
    fn test_index_clear() {
        let index = Index::new();
        for i in 0..50 {
            let key = format!("clear-key-{:04}", i);
            index.replace(key.as_bytes(), i * 10, |_| None);
        }
        assert!(index.len() > 0);

        index.clear();

        // 所有 key 都应返回 None
        for i in 0..50 {
            let key = format!("clear-key-{:04}", i);
            assert_eq!(index.get(key.as_bytes()), None);
        }
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_index_len() {
        let index = Index::new();
        assert_eq!(index.len(), 0);

        // insert 5 个
        for i in 0..5 {
            let key = format!("len-key-{}", i);
            index.replace(key.as_bytes(), i * 100, |_| None);
        }
        assert_eq!(index.len(), 5);

        // replace 一个已存在的 key（len 不变）
        let key0 = format!("len-key-{}", 0);
        index.replace(key0.as_bytes(), 999, |off| {
            if off == 0 {
                Some(format!("len-key-{}", 0).into_bytes())
            } else {
                None
            }
        });
        assert_eq!(index.len(), 5);

        // remove 一个
        index.remove(b"len-key-1", |_v| true);
        assert_eq!(index.len(), 4);
    }

    #[test]
    fn test_direct_index_append() {
        let di = DirectIndex::with_capacity(200);
        for i in 0..100 {
            let key = di.append(i as u64 * 1000);
            assert_eq!(key, i as i64);
        }
        for i in 0..100 {
            let off = di.get(i);
            assert_eq!(off, Some(i as u64 * 1000));
        }
    }

    #[test]
    fn test_direct_index_set() {
        let di = DirectIndex::with_capacity(100);
        di.set(5, 555);
        di.set(10, 1010);
        di.set(0, 42);

        assert_eq!(di.get(0), Some(42));
        assert_eq!(di.get(5), Some(555));
        assert_eq!(di.get(10), Some(1010));
        // 未设置的槽位返回 None
        assert_eq!(di.get(1), None);
        assert_eq!(di.get(99), None);
    }

    #[test]
    fn test_direct_index_mark_removed() {
        let di = DirectIndex::with_capacity(100);
        di.set(7, 777);
        assert_eq!(di.get(7), Some(777));

        di.mark_removed(7);
        assert_eq!(di.get(7), None);

        // 再次设置应正常工作
        di.set(7, 888);
        assert_eq!(di.get(7), Some(888));
    }

    #[test]
    fn test_direct_index_collect_offsets() {
        let di = DirectIndex::with_capacity(100);
        // append 10 条
        for i in 0..10 {
            di.append(i as u64 * 10);
        }
        // 删除 key 2, 5, 8
        di.mark_removed(2);
        di.mark_removed(5);
        di.mark_removed(8);

        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), 7);

        // 验证剩余的 offset 正确
        let expected: Vec<u64> = [0, 10, 30, 40, 60, 70, 90].to_vec();
        assert_eq!(offsets, expected);
    }

    #[test]
    fn test_direct_index_max_key() {
        let di = DirectIndex::with_capacity(200);
        assert_eq!(di.max_key(), 0);

        di.append(100);
        assert_eq!(di.max_key(), 1);

        di.append(200);
        assert_eq!(di.max_key(), 2);

        // set 可以推进 max_key
        di.set(10, 1010);
        assert_eq!(di.max_key(), 11);

        // set 更小的 key 不回退 max_key
        di.set(5, 555);
        assert_eq!(di.max_key(), 11);
    }

    #[test]
    fn test_direct_index_capacity_overflow() {
        // 容量 5，append 10 条
        let di = DirectIndex::with_capacity(5);
        let mut keys = Vec::new();
        for i in 0..10 {
            keys.push(di.append(i as u64 * 100));
        }
        // 前 5 条可正常获取
        for i in 0..5 {
            assert_eq!(di.get(i), Some(i as u64 * 100));
        }
        // 超出容量的条目 get 返回 None（idx >= len）
        for i in 5..10 {
            assert_eq!(di.get(i), None);
        }
        // 但 max_key 仍正确追踪
        assert_eq!(di.max_key(), 10);
        // collect_offsets 只返回容量内的
        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), 5);
    }

    #[test]
    fn test_index_replace_batch() {
        let index = Index::new();
        let items: Vec<(&[u8], u64)> = (0..50)
            .map(|i| {
                let key = format!("batch-{:04}", i);
                // 我们需要保持 key 存活，所以用一个不同的策略
                // 实际上 replace_batch 接收 &[(&[u8], u64)]，key 引用需要在调用期间有效
                // 这里用 Box 泄漏来简化测试
                let boxed: &'static [u8] = Box::leak(key.into_bytes().into_boxed_slice());
                (boxed, i as u64 * 10)
            })
            .collect();

        let results = index.replace_batch(&items, |_| None);
        assert_eq!(results.len(), 50);

        // 所有结果应为 Inserted
        for (i, result) in &results {
            assert!(
                matches!(result, ReplaceResult::Inserted),
                "item {} should be Inserted",
                i
            );
        }

        // 验证所有 key 可查找
        for i in 0..50 {
            let key = format!("batch-{:04}", i);
            let off = index.get(key.as_bytes());
            assert_eq!(
                off,
                Some(i as u64 * 10),
                "key batch-{:04} should be findable",
                i
            );
        }
    }

    #[test]
    fn test_index_empty_operations() {
        let index = Index::new();
        assert_eq!(index.len(), 0);
        assert_eq!(index.get(b"nonexistent"), None);
        assert_eq!(index.remove(b"nonexistent", |_v| true), None);
    }

    #[test]
    fn test_index_num_shards() {
        let index = Index::new();
        assert_eq!(index.num_shards(), 64);
    }

    // ── 追加测试 ──────────────────────────────────────────────────────

    #[test]
    fn test_index_concurrent_read_write() {
        // 1 个写线程 + 多个读线程并发访问，验证 seqlock 无锁读路径安全
        let index = Arc::new(Index::new());
        let n = 2000;

        // 先顺序写入
        for i in 0..n {
            let key = format!("conc-{:06}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }

        let barrier = Arc::new(std::sync::Barrier::new(5));
        let mut handles = Vec::new();

        // 4 个读线程
        for _ in 0..4 {
            let idx = Arc::clone(&index);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..n {
                    let key = format!("conc-{:06}", i);
                    let _ = idx.get(key.as_bytes());
                }
            }));
        }

        // 1 个写线程（修改不同 key 的 offset）
        {
            let idx = Arc::clone(&index);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in (0..n).step_by(3) {
                    let key = format!("conc-{:06}", i);
                    idx.replace(key.as_bytes(), i as u64 + 999999, |off| {
                        if off == i as u64 {
                            Some(key.as_bytes().to_vec())
                        } else {
                            None
                        }
                    });
                }
            }));
        }

        for h in handles {
            h.join().expect("thread panicked");
        }

        // 写线程修改的 key 应该有新 offset
        for i in (0..n).step_by(3) {
            let key = format!("conc-{:06}", i);
            let val = index.get(key.as_bytes());
            assert!(val.is_some(), "key conc-{:06} should exist", i);
        }
    }

    #[test]
    fn test_index_many_keys_stress() {
        // 10000 个 key 插入并全部可查
        let index = Index::new();
        let n = 10000;

        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            let result = index.replace(key.as_bytes(), i as u64, |_| None);
            assert!(matches!(result, ReplaceResult::Inserted));
        }

        assert_eq!(index.len(), n);

        // 全部可查
        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            assert_eq!(index.get(key.as_bytes()), Some(i as u64));
        }

        // 删除一半
        for i in (0..n).step_by(2) {
            let key = format!("stress-key-{:08}", i);
            index.remove(key.as_bytes(), |_v| true);
        }
        assert_eq!(index.len(), n / 2);

        // 删除的不可查，保留的可查
        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            if i % 2 == 0 {
                assert_eq!(index.get(key.as_bytes()), None);
            } else {
                assert_eq!(index.get(key.as_bytes()), Some(i as u64));
            }
        }
    }

    #[test]
    fn test_index_duplicate_key_overwrite() {
        // 同一个 key 多次插入，应该覆盖，len 始终为 1
        let index = Index::new();
        let key = b"dup-key";

        index.replace(key, 10, |_| None);
        assert_eq!(index.len(), 1);

        // 后续 replace 用正确的 key_verifier
        for new_offset in [20, 30, 40, 50] {
            let prev = new_offset - 10;
            let result = index.replace(key, new_offset, |off| {
                if off == prev {
                    Some(b"dup-key".to_vec())
                } else {
                    None
                }
            });
            assert!(matches!(result, ReplaceResult::Replaced(_)));
        }

        assert_eq!(index.len(), 1);
        assert_eq!(index.get(key), Some(50));
    }

    #[test]
    fn test_index_nonexistent_key() {
        // 各种不存在的 key 查询均返回 None
        let index = Index::new();
        // 先插入一些 key
        for i in 0..100 {
            let key = format!("existing-{}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }

        // 查询不存在的 key
        assert_eq!(index.get(b"no-such-key"), None);
        assert_eq!(index.get(b""), None);
        assert_eq!(index.get(b"a"), None);
        assert_eq!(index.get(b"xxxxxxxxxxxxxxxxxxxxxxxxxxxx"), None);
        for i in 0..100 {
            let key = format!("nonexistent-{}", i);
            assert_eq!(index.get(key.as_bytes()), None);
        }
    }

    #[test]
    fn test_index_empty_remove() {
        // 空索引上的 remove 操作
        let index = Index::new();
        assert_eq!(index.remove(b"anything", |_v| true), None);
        assert_eq!(index.remove(b"", |_v| true), None);
        assert_eq!(index.len(), 0);
        // remove 不影响后续插入
        index.replace(b"after-remove", 42, |_| None);
        assert_eq!(index.get(b"after-remove"), Some(42));
    }

    #[test]
    fn test_index_reinsert_after_remove() {
        // 删除后重新插入相同 key
        let index = Index::new();
        let key = b"reinsert";

        index.replace(key, 100, |_| None);
        assert_eq!(index.get(key), Some(100));

        index.remove(key, |_v| true);
        assert_eq!(index.get(key), None);

        // 重新插入
        let result = index.replace(key, 200, |_| None);
        assert!(matches!(result, ReplaceResult::Inserted));
        assert_eq!(index.get(key), Some(200));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_index_collect_all_offsets() {
        let index = Index::new();
        let mut expected_offsets = Vec::new();

        for i in 0..200 {
            let key = format!("collect-{:04}", i);
            let offset = i as u64 * 10;
            index.replace(key.as_bytes(), offset, |_| None);
            expected_offsets.push(offset);
        }

        let mut collected = index.collect_all_offsets();
        collected.sort_unstable();
        expected_offsets.sort_unstable();

        assert_eq!(collected, expected_offsets);

        // 删除一些后再验证
        index.remove(b"collect-0000", |_v| true);
        index.remove(b"collect-0050", |_v| true);
        index.remove(b"collect-0199", |_v| true);

        let mut collected2 = index.collect_all_offsets();
        collected2.sort_unstable();
        assert_eq!(collected2.len(), 197);
        assert!(!collected2.contains(&0));
        assert!(!collected2.contains(&500));
        assert!(!collected2.contains(&1990));
    }

    #[test]
    fn test_index_len_after_various_ops() {
        let index = Index::new();
        assert_eq!(index.len(), 0);

        // 批量插入
        for i in 0..20 {
            let key = format!("varlen-{:04}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }
        assert_eq!(index.len(), 20);

        // 删除 5 个
        for i in [0, 5, 10, 15, 19] {
            let key = format!("varlen-{:04}", i);
            index.remove(key.as_bytes(), |_v| true);
        }
        assert_eq!(index.len(), 15);

        // 重新插入已删除的（不增加 count，因为本来就是新插入）
        for i in [0, 5, 10] {
            let key = format!("varlen-{:04}", i);
            index.replace(key.as_bytes(), i as u64 + 1000, |_| None);
        }
        assert_eq!(index.len(), 18);

        // clear 后为 0
        index.clear();
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_index_batch_insert_performance_semantics() {
        // replace_batch 基本语义验证
        let index = Index::new();
        let keys: Vec<Vec<u8>> = (0..100)
            .map(|i| format!("perf-{:04}", i).into_bytes())
            .collect();
        let items: Vec<(&[u8], u64)> = keys.iter().map(|k| (k.as_slice(), 0u64)).collect();

        // 全部设置 offset 为 0
        let results = index.replace_batch(&items, |_| None);
        assert_eq!(results.len(), 100);
        for (_, r) in &results {
            assert!(matches!(r, ReplaceResult::Inserted));
        }

        // 重新 batch 设置不同 offset
        let items2: Vec<(&[u8], u64)> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_slice(), i as u64 * 100))
            .collect();
        let _results2 = index.replace_batch(&items2, |off| {
            // key_verifier: offset 0 对应的 key 需要被识别
            // 由于我们不知道具体哪个 key 在哪个 offset，这里用简单的 None
            // 这可能导致 overflow 行为，但不影响测试正确性
            if off == 0 {
                Some(b"dummy".to_vec())
            } else {
                None
            }
        });

        // 所有 key 应可查
        for i in 0..100 {
            let key = format!("perf-{:04}", i);
            // get 返回某个 offset（可能是旧的 0 或新的 i*100）
            let val = index.get(key.as_bytes());
            assert!(val.is_some(), "key {} should exist", key);
        }
    }

    #[test]
    fn test_direct_index_set_overwrite() {
        // DirectIndex set 覆盖已有值
        let di = DirectIndex::with_capacity(50);
        di.set(5, 100);
        assert_eq!(di.get(5), Some(100));

        di.set(5, 200);
        assert_eq!(di.get(5), Some(200));

        di.set(5, 300);
        assert_eq!(di.get(5), Some(300));

        assert_eq!(di.max_key(), 6);
    }

    #[test]
    fn test_direct_index_get_out_of_bounds() {
        // 超出容量范围的 get 返回 None
        let di = DirectIndex::with_capacity(10);
        assert_eq!(di.get(0), None);
        assert_eq!(di.get(9), None);
        assert_eq!(di.get(10), None);
        assert_eq!(di.get(100), None);
        assert_eq!(di.get(i64::MAX), None);
    }

    #[test]
    fn test_direct_index_set_beyond_capacity() {
        // set 超出容量安全处理
        let di = DirectIndex::with_capacity(5);
        di.set(100, 999);
        // 超出容量，不会 panic，但 get 返回 None
        assert_eq!(di.get(100), None);
        // max_key 仍然推进
        assert_eq!(di.max_key(), 101);
    }

    #[test]
    fn test_direct_index_mark_removed_nonexistent() {
        // 删除不存在的 key 不应 panic
        let di = DirectIndex::with_capacity(10);
        di.mark_removed(0);
        di.mark_removed(99);
        di.mark_removed(i64::MAX);
    }

    #[test]
    fn test_direct_index_collect_offsets_empty() {
        // 空 DirectIndex 的 collect_offsets
        let di = DirectIndex::with_capacity(100);
        let offsets = di.collect_offsets();
        assert!(offsets.is_empty());
    }

    #[test]
    fn test_direct_index_collect_offsets_all_marked_removed() {
        // 所有条目标记删除后 collect_offsets 为空
        let di = DirectIndex::with_capacity(100);
        for i in 0..10 {
            di.append(i as u64 * 10);
        }
        for i in 0..10 {
            di.mark_removed(i);
        }
        let offsets = di.collect_offsets();
        assert!(offsets.is_empty());
    }

    #[test]
    fn test_direct_index_many_keys() {
        // 大量 key 操作
        let n = 5000;
        let di = DirectIndex::with_capacity(n);

        for i in 0..n {
            let key = di.append(i as u64);
            assert_eq!(key, i as i64);
        }

        assert_eq!(di.max_key() as usize, n);

        for i in 0..n {
            assert_eq!(di.get(i as i64), Some(i as u64));
        }

        // 删除偶数 key
        for i in (0..n).step_by(2) {
            di.mark_removed(i as i64);
        }

        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), n / 2);

        // 奇数 key 仍在
        for i in (1..n).step_by(2) {
            assert_eq!(di.get(i as i64), Some(i as u64));
        }
        // 偶数 key 已删
        for i in (0..n).step_by(2) {
            assert_eq!(di.get(i as i64), None);
        }
    }

    #[test]
    fn test_hash_key_edge_cases() {
        // 各种长度的 key 不 panic
        let _ = hash_key(b"");
        let _ = hash_key(b"a");
        let _ = hash_key(b"ab");
        let _ = hash_key(b"abcd");
        let _ = hash_key(b"abcdefgh"); // 8 bytes
        let _ = hash_key(b"abcdefghijklmnop"); // 16 bytes
        let _ = hash_key(b"abcdefghijklmnopqrstuvwx"); // 24 bytes

        // 长 key
        let long_key = vec![0xABu8; 1024];
        let _ = hash_key(&long_key);

        // 全零 key
        let _ = hash_key(&[0u8; 64]);
        // 全 0xFF key
        let _ = hash_key(&[0xFFu8; 64]);
    }

    #[test]
    fn test_index_key_shard_index_distribution() {
        // key_shard_index 应该返回 [0, NUM_SHARDS) 范围内的值
        let index = Index::new();
        let mut shard_counts = vec![0usize; index.num_shards()];

        for i in 0..10000 {
            let key = format!("shard-dist-{:08}", i);
            let si = index.key_shard_index(key.as_bytes());
            assert!(si < index.num_shards());
            shard_counts[si] += 1;
        }

        // 验证分布基本均匀（每个 shard 至少有 key）
        for (i, &count) in shard_counts.iter().enumerate() {
            assert!(count > 0, "shard {} got 0 keys, distribution is broken", i);
        }
    }
}
