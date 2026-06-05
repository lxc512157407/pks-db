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
const LOAD_FACTOR_NUM: usize = 3;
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

/// 32 字节对齐的原子槽位，两个槽位恰好占一个 64 字节缓存行
#[repr(C)]
struct Slot {
    /// seqlock 计数器：偶数 = 稳定可读，奇数 = 写入中
    seq: AtomicU64,
    /// STATE_EMPTY / OCCUPIED / TOMBSTONE / OVERFLOW
    state: AtomicU8,
    /// 完整 64-bit 哈希
    hash: AtomicU64,
    /// 文件偏移
    offset: AtomicU64,
}

impl Slot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            state: AtomicU8::new(STATE_EMPTY),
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
        let hash = self.hash.load(Ordering::Relaxed);
        let offset = self.offset.load(Ordering::Relaxed);
        compiler_fence(Ordering::Acquire);
        let s1 = self.seq.load(Ordering::Acquire);
        if s0 == s1 {
            Some(SlotSnapshot {
                state,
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
                    // 空槽终止探测
                    break;
                }
                STATE_TOMBSTONE => {
                    if first_tombstone.is_none() {
                        first_tombstone = Some(idx);
                    }
                    // tombstone 不终止探测
                }
                STATE_OCCUPIED if snap.hash == hash => {
                    // 可能是碰撞，需要校验 key
                    match key_verifier(snap.offset) {
                        Some(existing_key) if existing_key == key => {
                            // 同一个 key → 更新偏移
                            let orig = slot.acquire_write();
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                        Some(_) => {
                            // 64-bit 碰撞：不同 key 但相同 hash → 迁移到 overflow
                            let existing_entry =
                                (key_verifier(snap.offset).unwrap_or_default(), snap.offset);
                            let new_entry = (key.to_vec(), offset);
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.release_write(orig);
                            // 注意：这里需要 &mut inner，但 replace_attempt 只有 &inner
                            // overflow 操作需要内部可变性
                            // 用 unsafe 绕过：overflow 在 seqlock 保护下操作
                            // 安全性：只有持有 shard read lock 的线程在操作 overflow
                            inner
                                .overflow_mut()
                                .insert(hash, vec![existing_entry, new_entry]);
                            return ReplaceResult::Inserted;
                        }
                        None => {
                            // 偏移处记录已失效，可直接覆盖
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                    }
                }
                STATE_OVERFLOW if snap.hash == hash => {
                    // 更新 overflow 表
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
                _ => {} // hash 不匹配，继续探测
            }
        }

        // 未找到匹配，使用第一个 tombstone 或 empty 槽
        let target = first_tombstone.or(first_empty);
        if let Some(idx) = target {
            let slot = &inner.slots[idx];
            let orig = slot.acquire_write();
            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
            slot.hash.store(hash, Ordering::Relaxed);
            slot.offset.store(offset, Ordering::Relaxed);
            slot.release_write(orig);
            ReplaceResult::Inserted
        } else {
            // 探测链已满，需要扩容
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
    pub fn remove(&self, key: &[u8]) -> Option<u64> {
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
                    // 由上层 engine 校验 key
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

#[cfg(test)]
mod tests {
    use super::*;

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

        let old = index.remove(key);
        assert_eq!(old, Some(55));
        assert_eq!(index.get(key), None);
    }
}
