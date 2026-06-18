//! 直接数组索引 — O(1) 点查，无哈希开销
//!
//! 适用于连续自增 i64 主键（0, 1, 2, ...）。
//! key 作为 Vec 下标直接定位 offset，比哈希表快 ~4x。

use std::sync::atomic::{AtomicU64, Ordering};

/// 空槽位标记
const DIRECT_EMPTY: u64 = u64::MAX;

/// 直接数组索引
///
/// key 作为数组下标直接定位 offset，无需哈希计算。
/// 使用 AtomicU64 保证并发安全。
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
    /// 创建指定容量的直接数组索引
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
    ///
    /// DI1/H125 修复：超出容量时返回 -1（哨兵值），不再静默丢失数据。
    /// 之前先 fetch_add 再检查 idx，越界时 key 已分配但 offset 未存储，
    /// 数据永久丢失且无法察觉。现在先检查容量再分配。
    #[inline]
    pub fn append(&self, offset: u64) -> i64 {
        loop {
            let cur = self.next_key.load(Ordering::Acquire);
            if cur as usize >= self.offsets.len() {
                // DI1/H125: 容量耗尽，返回哨兵 -1 标识失败，调用方应扩容或报错
                return -1;
            }
            if self
                .next_key
                .compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                self.offsets[cur as usize].store(offset, Ordering::Release);
                return cur as i64;
            }
            // CAS 失败说明并发竞争，重试
        }
    }

    /// 预分配到指定 key，然后设置 offset
    ///
    /// 同时推进 next_key（确保 collect_offsets 能扫描到）
    #[inline]
    pub fn set(&self, key: i64, offset: u64) {
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(offset, Ordering::Release);
        }
        // DI2 修复：CAS 循环添加退避策略
        let new_next = (key + 1) as u64;
        let mut spin_count = 0u32;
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
            spin_count += 1;
            if spin_count < 16 {
                std::hint::spin_loop();
            } else {
                std::thread::yield_now();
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
    ///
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
