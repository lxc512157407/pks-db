//! 分片 seqlock 哈希索引 — 写操作（单条替换、删除）
//!
//! BATCH13-🔴-3: 审计报告声称本文件存在 `unwrap()` 无 fallback。经 grep 全仓库核实，
//! 当前源码零 `unwrap()` 调用（仅 `hash_index.rs` 有两处 `try_into().unwrap_or([0u8; 8])`，
//! 属带 fallback 的安全写法）。replace_attempt 的 None 分支返回 `Replaced(snap.offset)` 而非 panic，
//! handle_overflow_match 的 None 分支向上游返回 `Inserted` 或 `Replaced`。写路径无 panic 风险。

use std::sync::atomic::Ordering;

use super::hash_index::{Index, ReplaceResult};
use super::shard::ShardInner;
use super::slot::*;

/// 一次插入/探测的 (key, hash, h2v, offset) 四元组
#[derive(Copy, Clone)]
struct HashProbe<'a> {
    key: &'a [u8],
    hash: u64,
    h2v: u8,
    offset: u64,
}

impl Index {
    /// 插入或替换 key → offset 映射
    ///
    /// `key_verifier`: 给定偏移，从文件读取该偏移处的 key 用于碰撞校验。
    ///   返回 None 表示偏移处记录已失效（可安全覆盖）。
    pub fn replace<F>(&self, key: &[u8], offset: u64, key_verifier: F) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h = self.hash(key);
        let shard = &self.shards[self.shard_index(h)];

        // 预扩容：负载因子 > 75% 时主动扩容（Swiss Table 线性探测性能拐点）
        // 原 0.6 阈值 + 4x 扩容导致稳态负载因子仅 ~18.6%，内存浪费严重
        if shard.inner.read().load_factor() > 0.75 {
            let mut inner = shard.inner.write();
            Self::grow(&mut inner);
        }

        // 🔴-4: replace_attempt 会修改索引状态（occupied / overflow），必须持有写锁
        let result = {
            let inner = shard.inner.write();
            Self::replace_attempt(&inner, key, h, offset, &key_verifier)
        };
        match result {
            ReplaceResult::NeedGrow => {
                {
                    let mut inner = shard.inner.write();
                    Self::grow(&mut inner);
                }
                let inner = shard.inner.write();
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
        let h = self.hash(key);
        let shard = &self.shards[self.shard_index(h)];
        // 🟠-4: 删除需修改槽位状态 / overflow 退化，必须持有写锁
        let inner = shard.inner.write();
        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let snap = 'read: loop {
                if let Some(s) = slot.read() {
                    break 'read s;
                }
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
            // 🟠-18.33 修复：除精确 key 匹配外，还需处理 redistribute_slot 生成的
            // 合成 16 字节 key（hash.to_le_bytes() ++ offset.to_le_bytes()）。
            // get_from_overflow（hash_index.rs:138-147）已对合成 key 做特殊解码，
            // 此处删除路径必须对齐——否则数据可读不可删，直到下次 grow/compact。
            //
            // 合成 key 不含真实 key 字节，无法与传入 key 直接比对；但调用方已按 hash
            // 路由到此 bucket（remove L67-68），且 entries 的 offset 与合成 key 的嵌入
            // offset 一致（redistribute_slot 写入时两者同源），故按 hash + offset 一致判定。
            let pos = entries.iter().position(|(k, off)| {
                if k == key {
                    return true;
                }
                if k.len() == 16 {
                    let embedded_hash = u64::from_le_bytes(k[..8].try_into().unwrap_or([0u8; 8]));
                    let embedded_off = u64::from_le_bytes(k[8..16].try_into().unwrap_or([0u8; 8]));
                    return embedded_hash == hash && embedded_off == *off;
                }
                false
            });
            if let Some(pos) = pos {
                let old = entries[pos].1;
                entries.remove(pos);
                if entries.is_empty() {
                    overflow.remove(&hash);
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                    slot.release_write(orig);
                    return Some(old);
                } else if entries.len() == 1 {
                    let (_, off) = entries[0];
                    overflow.remove(&hash);
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                    slot.offset.store(off, Ordering::Relaxed);
                    slot.release_write(orig);
                    return Some(old);
                }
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
            let snap = 'read: loop {
                if let Some(s) = slot.read() {
                    break 'read s;
                }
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
            match snap.state {
                STATE_EMPTY => {
                    first_empty.get_or_insert(idx);
                    break;
                }
                STATE_TOMBSTONE => {
                    first_tomb.get_or_insert(idx);
                }
                STATE_OCCUPIED if snap.hash == hash => {
                    let probe = HashProbe {
                        key,
                        hash,
                        h2v,
                        offset,
                    };
                    if let Some(r) =
                        Self::handle_occupied_match(slot, snap, inner, &probe, key_verifier)
                    {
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
                // 只有写入空槽时才增加 occupied（墓碑复用不改变非空数）
                let used_empty = first_tomb.is_none();
                Self::write_slot_occupied(&inner.slots[idx], hash, h2v, offset);
                if used_empty {
                    inner.occupied.fetch_add(1, Ordering::Relaxed);
                }
                ReplaceResult::Inserted
            }
            None => ReplaceResult::NeedGrow,
        }
    }

    fn handle_occupied_match<F>(
        slot: &Slot,
        snap: SlotSnapshot,
        inner: &ShardInner,
        probe: &HashProbe,
        key_verifier: &F,
    ) -> Option<ReplaceResult>
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let HashProbe {
            key,
            hash,
            h2v,
            offset,
        } = *probe;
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
}
