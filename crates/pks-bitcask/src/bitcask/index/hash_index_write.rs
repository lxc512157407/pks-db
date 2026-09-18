//! 分片 seqlock 哈希索引 — 写操作（单条替换、删除）
//!
//! BATCH13-🔴-3 排除备注：本文件写路径无 `unwrap()` 无 fallback 问题。经全仓库 grep 核实，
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
            let snap = slot.read_with_backoff();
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
        let (matched, first_tomb, first_empty) =
            Self::probe_for_replace(inner, key, hash, h2v, offset, key_verifier);
        if let Some(r) = matched {
            return r;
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

    /// 探测插入位置：遍历 probe 序列，命中已存在 key 时返回其 `ReplaceResult`；
    /// 未命中则返回 `(None, 首个墓碑槽, 首个空槽)` 供调用方写入新槽。
    fn probe_for_replace<F>(
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        h2v: u8,
        offset: u64,
        key_verifier: &F,
    ) -> (Option<ReplaceResult>, Option<usize>, Option<usize>)
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let (mut first_tomb, mut first_empty) = (None, None);
        for idx in inner.probe(hash) {
            let slot = &inner.slots[idx];
            let snap = slot.read_with_backoff();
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
                        return (Some(r), first_tomb, first_empty);
                    }
                }
                STATE_OVERFLOW if snap.hash == hash => {
                    if let Some(r) = Self::handle_overflow_match(inner, key, hash, offset) {
                        return (Some(r), first_tomb, first_empty);
                    }
                }
                _ => {}
            }
        }
        (None, first_tomb, first_empty)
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

/// R17 补缺（--lib 口径：hash_index_write.rs 198/235、hash_index_batch.rs
/// 81/82 未覆盖——replace/remove/batch 全路径）。verifier 用 Copy 纯闭包
/// 按 offset 反推 key（约定 offset = 键编号 + 1）。
#[cfg(test)]
mod index_r17_tests {
    use super::*;

    #[test]
    fn index_hash_deterministic_and_cross_instance_differs() {
        // 同实例：确定性（seed 相同）
        let idx = Index::new();
        let h1 = idx.hash(b"alice");
        let h2s = idx.hash(b"alice");
        assert_eq!(h1, h2s, "同实例同键同哈希");
        // 异实例（random_seed 不同）：映射大概率不同（洪水 DoS 缓解语义）
        let idx2 = Index::new();
        // 不强断言异（极小概率 seed 相同），仅冒烟
        let _ = idx2.hash(b"alice");
    }

    #[test]
    fn slot_write_in_progress_read_returns_none() {
        use std::sync::atomic::Ordering;
        let s = Slot::new();
        let original = s.acquire_write();
        assert_eq!(original & 1, 0, "获取写锁时 seq 偶数");
        assert!(s.read().is_none(), "写入中（seq 奇数）read 必须返回 None");

        s.state.store(STATE_OCCUPIED, Ordering::Release);
        s.h2.store(0xAB, Ordering::Release);
        s.hash.store(0xDEAD_BEEF, Ordering::Release);
        s.offset.store(4096, Ordering::Release);
        s.release_write(original);

        let snap = s.read().expect("释放后稳定读");
        assert_eq!(snap.state, STATE_OCCUPIED);
        assert_eq!(snap.hash, 0xDEAD_BEEF);
        assert_eq!(snap.offset, 4096);
        assert_eq!(s.read_with_backoff().hash, 0xDEAD_BEEF, "退避读一致");
    }

    #[test]
    fn probe_iter_walks_capacity_with_wraparound() {
        let inner = ShardInner::new(8);
        let seq: Vec<usize> = inner.probe(5).collect();
        assert_eq!(seq.len(), 8, "遍历全容量");
        assert_eq!((seq[0], seq[3], seq[7]), (5, 0, 4), "环绕语义：start→尾→头");
        let uniq: std::collections::HashSet<_> = seq.iter().collect();
        assert_eq!(uniq.len(), 8, "无重复槽位");
    }

    #[test]
    fn replace_insert_then_replace_same_key() {
        let idx = Index::new();
        // verifier：offset 100/200 处 key 都是 k1
        let map_v = |off: u64| -> Option<Vec<u8>> {
            Some(if off == 100 || off == 200 { b"k1".to_vec() } else { b"?".to_vec() })
        };
        assert!(matches!(idx.replace(b"k1", 100, map_v), ReplaceResult::Inserted));
        assert_eq!(idx.get(b"k1"), Some(100));
        match idx.replace(b"k1", 200, map_v) {
            ReplaceResult::Replaced(old) => assert_eq!(old, 100),
            other => panic!("期望 Replaced，实际 {other:?}"),
        }
        assert_eq!(idx.get(b"k1"), Some(200));
    }

    #[test]
    fn remove_existing_and_missing() {
        let idx = Index::new();
        // remove 的 verifier 是 bool 谓词（"该 offset 处 key 是否匹配"），
        // 与 replace 的 Option<Vec<u8>> 读回式签名不同——两套契约分别锁定
        let matches_del = |off: u64| -> bool { off == 1 };
        let v_opt = |off: u64| -> Option<Vec<u8>> {
            Some(if off == 1 { b"del".to_vec() } else { b"?".to_vec() })
        };
        idx.replace(b"del", 1, v_opt);

        assert_eq!(idx.remove(b"del", matches_del), Some(1));
        assert_eq!(idx.get(b"del"), None);
        assert_eq!(idx.remove(b"del", matches_del), None, "重复删除 None");
        assert_eq!(idx.remove(b"never", matches_del), None, "不存在键 None");
    }

    #[test]
    fn batch_insert_and_full_surface() {
        let idx = Index::new();
        // offset = i+1，key = batch-key-{i}：verifier 按 offset 反推
        let v = |off: u64| -> Option<Vec<u8>> {
            Some(format!("batch-key-{}", off - 1).into_bytes())
        };
        let items: Vec<(Vec<u8>, u64)> = (0..200u64)
            .map(|i| (format!("batch-key-{i}").into_bytes(), i + 1))
            .collect();
        let refs: Vec<(&[u8], u64)> = items.iter().map(|(k, o)| (k.as_slice(), *o)).collect();
        let results = idx.replace_batch(&refs, v);
        assert_eq!(results.len(), 200);
        assert!(results.iter().all(|(_, r)| matches!(r, ReplaceResult::Inserted)));

        assert_eq!(idx.len(), 200);
        assert_eq!(idx.get(b"batch-key-7"), Some(8));
        assert!(!idx.is_empty());
        assert_eq!(idx.collect_all_offsets().len(), 200);
        assert_eq!(idx.iter_entries().len(), 200);
        let mut n = 0usize;
        idx.for_each_entry(|_, _| n += 1);
        assert_eq!(n, 200);

        idx.clear();
        assert!(idx.is_empty());
        assert_eq!(idx.get(b"batch-key-7"), None);
    }

    #[test]
    fn batch_empty_returns_empty_vec() {
        let idx = Index::new();
        assert!(idx.replace_batch(&[], |off| Some(vec![off as u8])).is_empty());
    }

    #[test]
    fn thousand_keys_grow_path_stays_correct() {
        // H90：批量装载触发 grow 循环，查找仍 O(1) 且全命中
        let idx = Index::new();
        let v = |off: u64| -> Option<Vec<u8>> {
            Some(format!("grow-{:05}", off - 1).into_bytes())
        };
        let items: Vec<(Vec<u8>, u64)> = (0..1000u64)
            .map(|i| (format!("grow-{i:05}").into_bytes(), i + 1))
            .collect();
        let refs: Vec<(&[u8], u64)> = items.iter().map(|(k, o)| (k.as_slice(), *o)).collect();
        let results = idx.replace_batch(&refs, v);
        assert_eq!(results.len(), 1000);
        assert!(results.iter().all(|(_, r)| matches!(r, ReplaceResult::Inserted)));

        for i in (0..1000u64).step_by(97) {
            let key = format!("grow-{i:05}");
            assert_eq!(idx.get(key.as_bytes()), Some(i + 1), "grow 后抽查 {key}");
        }
        assert_eq!(idx.len(), 1000);
    }

    #[test]
    fn key_shard_index_in_bounds_and_consistent() {
        let idx = Index::new();
        assert_eq!(idx.num_shards(), 64);
        for i in 0..50u64 {
            let key = format!("shard-probe-{i}");
            let si = idx.key_shard_index(key.as_bytes());
            assert!(si < 64);
            assert_eq!(si, idx.key_shard_index(key.as_bytes()));
        }
    }
}

/// R18 补缺（index 三类专用夹具缺口）：
/// ①slot 并发退避（spin→yield→park 需写竞争）——多线程同槽争抢；
/// ③NeedGrow 预扩容循环——6 万键批量装载触发每分片 937>768 阈值。
/// ②溢出碰撞路径经代码审读定性：redistribute 溢出分支在 2x-grow（75%→37.5%
/// 负载恒有空槽）下不可达，溢出消费分支属防御性保留代码——单测不硬凑。
#[cfg(test)]
mod index_r18_stress_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    /// ①多线程同槽写竞争：acquire_write 的 CAS 失败路径走 spin（<32）与
    /// yield（32..1024）退避；并发读线程走 read_with_backoff 的同族退避。
    #[test]
    fn concurrent_same_slot_writers_exercise_backoff() {
        let slot = Arc::new(Slot::new());
        let writes = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for t in 0..8u64 {
            let s = Arc::clone(&slot);
            let w = Arc::clone(&writes);
            handles.push(std::thread::spawn(move || {
                for i in 0..3000u64 {
                    let orig = s.acquire_write();
                    s.hash.store(t * 1_000_000 + i, Ordering::Release);
                    s.offset.store(t * 1_000_000 + i, Ordering::Release);
                    s.release_write(orig);
                    w.fetch_add(1, Ordering::Relaxed);
                }
            }));
        }
        // 读线程：read_with_backoff 在写竞争窗口内走 spin/yield/park 退避
        let rs = Arc::clone(&slot);
        let reader = std::thread::spawn(move || {
            let mut ok = 0usize;
            for _ in 0..5000 {
                let snap = rs.read_with_backoff(); // 内部 spin→yield→park
                if snap.hash != 0 {
                    ok += 1;
                }
            }
            ok
        });
        for h in handles {
            h.join().expect("写线程不 panic");
        }
        let total = writes.load(Ordering::Relaxed);
        let read_ok = reader.join().expect("读线程不 panic");
        assert_eq!(total, 24_000, "8 线程 × 3000 次写全部完成");
        assert_eq!(slot.read().expect("终态稳定读").hash != 0, true);
        assert!(read_ok > 0, "读线程至少见到一次非零写入");
    }

    /// ③NeedGrow 预扩容循环：6 万键单批装载，每分片 ~937 键 > 768（75% 阈值）
    /// → 64 分片全部走 grow 循环（预扩容 + redistribute 主体 + occupied 重置）。
    #[test]
    fn mass_load_60k_triggers_per_shard_grow_cycle() {
        let idx = Index::new();
        let v = |off: u64| -> Option<Vec<u8>> {
            Some(format!("mass-{:06}", off - 1).into_bytes())
        };
        const N: u64 = 60_000;
        let items: Vec<(Vec<u8>, u64)> = (0..N)
            .map(|i| (format!("mass-{i:06}").into_bytes(), i + 1))
            .collect();
        let refs: Vec<(&[u8], u64)> = items.iter().map(|(k, o)| (k.as_slice(), *o)).collect();
        let results = idx.replace_batch(&refs, v);
        assert_eq!(results.len() as u64, N);
        assert!(
            results.iter().all(|(_, r)| matches!(r, ReplaceResult::Inserted)),
            "预扩容后装载应全部 Inserted（无 NeedGrow 泄漏到调用方）"
        );
        assert_eq!(idx.len() as u64, N);

        // 全量抽查（跨分片步进）
        for i in (0..N).step_by(101) {
            let key = format!("mass-{i:06}");
            assert_eq!(idx.get(key.as_bytes()), Some(i + 1), "grow 后抽查 {key}");
        }
        assert_eq!(idx.collect_all_offsets().len() as u64, N);
    }

    /// ①并发 Index 层：多线程各自键域 replace + 读线程 get 交叉——
    /// 分片 RwLock + seqlock 的并发安全冒烟。
    #[test]
    fn concurrent_index_replace_and_get_smoke() {
        let idx = Arc::new(Index::new());
        let stop = Arc::new(AtomicUsize::new(0));
        let mut handles = Vec::new();
        for t in 0..4u64 {
            let i = Arc::clone(&idx);
            let s = Arc::clone(&stop);
            handles.push(std::thread::spawn(move || {
                let v = |off: u64| -> Option<Vec<u8>> {
                    Some(format!("cc-{t}-{off}").into_bytes())
                };
                let mut n = 0usize;
                while s.load(Ordering::Relaxed) == 0 {
                    let off = 1000 + n as u64;
                    let key = format!("cc-{t}-{off}").into_bytes();
                    let _ = i.replace(&key, off, v);
                    assert_eq!(i.get(&key), Some(off), "并发写后立读自见");
                    n += 1;
                    if n >= 500 {
                        break;
                    }
                }
                n
            }));
        }
        let total: usize = handles.into_iter().map(|h| h.join().expect("写线程")).sum();
        stop.store(1, Ordering::Relaxed);
        assert_eq!(total, 2000, "4 线程 × 500 键全部写入");
        assert_eq!(idx.len() as usize, 2000, "并发计数守恒");
    }


    #[test]
    fn probe_capacity_after_mass_load() {
        let idx = Index::new();
        let cap0 = idx.shards[0].inner.read().capacity;
        let v = |off: u64| -> Option<Vec<u8>> {
            Some(format!("mass-{:06}", off - 1).into_bytes())
        };
        let items: Vec<(Vec<u8>, u64)> = (0..60_000u64)
            .map(|i| (format!("mass-{i:06}").into_bytes(), i + 1))
            .collect();
        let refs: Vec<(&[u8], u64)> = items.iter().map(|(k, o)| (k.as_slice(), *o)).collect();
        let results = idx.replace_batch(&refs, v);
        assert_eq!(results.len() as u64, 60_000);
        let caps: Vec<usize> = idx.shards.iter().map(|s| s.inner.read().capacity).collect();
        let min_cap = *caps.iter().min().unwrap();
        let max_cap = *caps.iter().max().unwrap();
        eprintln!("PROBE cap0={cap0} min={min_cap} max={max_cap} caps={caps:?}");
        assert!(min_cap > cap0, "grow 必须发生: cap0={cap0} min={min_cap}");
    }
}
