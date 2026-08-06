//! hash_index_write 辅助方法 — 扩容（grow）与槽位重分布（redistribute）
//!
//! 从 hash_index_write.rs 拆分而来，包含 Index 的扩容逻辑，
//! 以满足铁律 2（文件长度限制）的余量要求。

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use super::hash_index::Index;
use super::shard::ShardInner;
use super::slot::*;

impl Index {
    pub(super) fn grow(inner: &mut ShardInner) {
        // 2x 扩容：0.75 触发阈值下稳态负载因子 ~37.5%，平衡内存与探测效率
        // 原 4x 扩容 + 0.6 阈值导致稳态负载因子仅 ~18.6%，浪费 ~81% 槽位内存
        let cap = inner.capacity * 2;
        let new_slots: Vec<Slot> = (0..cap).map(|_| Slot::new()).collect();
        let mask = cap - 1;
        let mut overflow: HashMap<u64, Vec<(Vec<u8>, u64)>> = HashMap::new();
        let mut live_count: usize = 0;
        for slot in inner.slots.iter() {
            let snap = 'read: loop {
                if let Some(s) = slot.read() {
                    break 'read s;
                }
                // grow 重分布时同样需要 park 兜底：writer 崩溃不阻塞全表扩容。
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
            if snap.state == STATE_OCCUPIED || snap.state == STATE_OVERFLOW {
                Self::redistribute_slot(&new_slots, cap, mask, &snap, &mut overflow);
                live_count += 1;
            }
        }
        for (h, entries) in inner.overflow().drain() {
            overflow.entry(h).or_default().extend(entries);
        }
        inner.slots = new_slots.into_boxed_slice();
        inner.capacity = cap;
        inner.tombstones = 0;
        // 重置占用计数：grow 后墓碑被丢弃，仅存活条目（OCCUPIED/OVERFLOW）计入
        inner.occupied.store(live_count, Ordering::Relaxed);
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
