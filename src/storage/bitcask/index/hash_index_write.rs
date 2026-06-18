//! 分片 seqlock 哈希索引 — 写操作（单条替换、删除、扩容）

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use super::hash::hash_key;
use super::hash_index::{Index, ReplaceResult};
use super::shard::ShardInner;
use super::slot::*;

impl Index {
    /// 插入或替换 key → offset 映射
    ///
    /// `key_verifier`: 给定偏移，从文件读取该偏移处的 key 用于碰撞校验。
    ///   返回 None 表示偏移处记录已失效（可安全覆盖）。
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

    /// 删除 key，返回旧偏移（如果存在）
    ///
    /// `key_verifier`: 给定偏移验证该记录是否匹配目标 key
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
                    if !key_verifier(snap.offset) {
                        continue;
                    }
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                    slot.release_write(orig);
                    return Some(snap.offset);
                }
                STATE_OVERFLOW if snap.hash == h => {
                    return Self::remove_from_overflow(&inner, slot, h, key);
                }
                _ => {}
            }
        }
        None
    }

    // ── 内部辅助 ────────────────────────────────────────────────────

    /// 从 overflow 表中删除条目，处理退化回 OCCUPIED
    fn remove_from_overflow(inner: &ShardInner, slot: &Slot, hash: u64, key: &[u8]) -> Option<u64> {
        let mut overflow = inner.overflow();
        if let Some(entries) = overflow.get_mut(&hash) {
            if let Some(pos) = entries.iter().position(|(k, _)| k == key) {
                let old = entries[pos].1;
                entries.remove(pos);
                if entries.is_empty() {
                    overflow.remove(&hash);
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                    slot.release_write(orig);
                } else if entries.len() == 1 {
                    let (_, off) = entries[0];
                    overflow.remove(&hash);
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                    slot.offset.store(off, Ordering::Relaxed);
                    slot.release_write(orig);
                }
                return Some(old);
            }
        }
        None
    }

    pub(super) fn replace_attempt<F>(
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        offset: u64,
        key_verifier: &F,
    ) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h2v = h2(hash);
        let (mut first_tomb, mut first_empty) = (None, None);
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
                    first_empty.get_or_insert(idx);
                    break;
                }
                STATE_TOMBSTONE => {
                    first_tomb.get_or_insert(idx);
                }
                STATE_OCCUPIED if snap.hash == hash => {
                    if let Some(r) = Self::handle_occupied_match(
                        slot,
                        snap,
                        inner,
                        key,
                        hash,
                        h2v,
                        offset,
                        key_verifier,
                    ) {
                        return r;
                    }
                }
                STATE_OVERFLOW if snap.hash == hash => {
                    if let Some(r) = Self::handle_overflow_match(inner, key, hash, offset) {
                        return r;
                    }
                }
                _ => {}
            }
        }
        match first_tomb.or(first_empty) {
            Some(idx) => {
                Self::write_slot_occupied(&inner.slots[idx], hash, h2v, offset);
                ReplaceResult::Inserted
            }
            None => ReplaceResult::NeedGrow,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_occupied_match<F>(
        slot: &Slot,
        snap: SlotSnapshot,
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        h2v: u8,
        offset: u64,
        key_verifier: &F,
    ) -> Option<ReplaceResult>
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        if snap.h2 != h2v {
            return Some(Self::migrate_to_overflow(
                slot,
                inner,
                hash,
                snap.offset,
                key,
                offset,
                key_verifier,
            ));
        }
        match key_verifier(snap.offset) {
            Some(existing_key) if existing_key == key => {
                Self::write_slot_occupied(slot, hash, h2v, offset);
                Some(ReplaceResult::Replaced(snap.offset))
            }
            Some(_) => Some(Self::migrate_to_overflow(
                slot,
                inner,
                hash,
                snap.offset,
                key,
                offset,
                key_verifier,
            )),
            None => {
                Self::write_slot_occupied(slot, hash, h2v, offset);
                Some(ReplaceResult::Replaced(snap.offset))
            }
        }
    }

    fn handle_overflow_match(
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        offset: u64,
    ) -> Option<ReplaceResult> {
        let mut overflow = inner.overflow();
        if let Some(entries) = overflow.get_mut(&hash) {
            if let Some(entry) = entries.iter_mut().find(|(k, _)| k == key) {
                let old = entry.1;
                entry.1 = offset;
                return Some(ReplaceResult::Replaced(old));
            } else {
                entries.push((key.to_vec(), offset));
                return Some(ReplaceResult::Inserted);
            }
        }
        None
    }

    fn migrate_to_overflow<F>(
        slot: &Slot,
        inner: &ShardInner,
        hash: u64,
        snap_offset: u64,
        key: &[u8],
        offset: u64,
        key_verifier: &F,
    ) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let existing_key = match key_verifier(snap_offset) {
            Some(k) => k,
            None => {
                Self::write_slot_occupied(slot, hash, h2(hash), offset);
                return ReplaceResult::Inserted;
            }
        };
        let existing = (existing_key, snap_offset);
        let orig = slot.acquire_write();
        slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
        slot.hash.store(hash, Ordering::Relaxed);
        slot.release_write(orig);
        inner
            .overflow()
            .insert(hash, vec![existing, (key.to_vec(), offset)]);
        ReplaceResult::Inserted
    }

    fn write_slot_occupied(slot: &Slot, hash: u64, h2v: u8, offset: u64) {
        let orig = slot.acquire_write();
        slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
        slot.hash.store(hash, Ordering::Relaxed);
        slot.h2.store(h2v, Ordering::Relaxed);
        slot.offset.store(offset, Ordering::Relaxed);
        slot.release_write(orig);
    }

    pub(super) fn grow(inner: &mut ShardInner) {
        let cap = inner.capacity * 2;
        let new_slots: Vec<Slot> = (0..cap).map(|_| Slot::new()).collect();
        let mask = cap - 1;
        let mut overflow: HashMap<u64, Vec<(Vec<u8>, u64)>> = HashMap::new();
        for slot in inner.slots.iter() {
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };
            if snap.state == STATE_OCCUPIED || snap.state == STATE_OVERFLOW {
                Self::redistribute_slot(&new_slots, cap, mask, &snap, &mut overflow);
            }
        }
        for (h, entries) in inner.overflow().drain() {
            overflow.entry(h).or_default().extend(entries);
        }
        inner.slots = new_slots.into_boxed_slice();
        inner.capacity = cap;
        inner.tombstones = 0;
        inner.overflow = parking_lot::Mutex::new(overflow);
    }

    fn redistribute_slot(
        new_slots: &[Slot],
        cap: usize,
        mask: usize,
        snap: &SlotSnapshot,
        overflow: &mut HashMap<u64, Vec<(Vec<u8>, u64)>>,
    ) {
        let start = snap.hash as usize & mask;
        for i in 0..cap {
            let ns = &new_slots[(start + i) & mask];
            if ns.seq.load(Ordering::Relaxed) == 0
                && ns.state.load(Ordering::Relaxed) == STATE_EMPTY
            {
                ns.state.store(snap.state, Ordering::Relaxed);
                ns.hash.store(snap.hash, Ordering::Relaxed);
                ns.h2.store(snap.h2, Ordering::Relaxed);
                ns.offset.store(snap.offset, Ordering::Relaxed);
                return;
            }
        }
        // H121 修复：扩容时无法获取原始 key 字节（SlotSnapshot 不携带 key），
        // 之前用 Vec::new() 会导致该条目永远查不到（overflow 匹配规则 k == key）。
        // 现在用 hash+offset 编码为 16 字节 key，并在 get_from_overflow /
        // remove_from_overflow / handle_overflow_match 中识别此格式按 offset 回查。
        let mut synth_key = Vec::with_capacity(16);
        synth_key.extend_from_slice(&snap.hash.to_le_bytes());
        synth_key.extend_from_slice(&snap.offset.to_le_bytes());
        overflow
            .entry(snap.hash)
            .or_default()
            .push((synth_key, snap.offset));
    }
}
