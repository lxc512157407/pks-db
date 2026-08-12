//! 32 字节对齐的原子槽位
//!
//! 使用 seqlock 实现无锁读取，Swiss Table 风格 h2 快速过滤。
//! 读路径完全无锁（seqlock 自旋等待），写路径通过 CAS 获取写锁。

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

// ── 槽位状态 ────────────────────────────────────────────────────────────

/// 空槽位
pub(crate) const STATE_EMPTY: u8 = 0;
/// 已占用
pub(crate) const STATE_OCCUPIED: u8 = 1;
/// 已删除（墓碑）
pub(crate) const STATE_TOMBSTONE: u8 = 2;
/// 溢出到 HashMap
pub(crate) const STATE_OVERFLOW: u8 = 3;

// ── 槽位 ────────────────────────────────────────────────────────────────

/// 32 字节对齐的原子槽位
///
/// 加入 h2（hash 高 8 位）用于 Swiss Table 风格快速过滤。
#[repr(C, align(32))]
pub(crate) struct Slot {
    /// seqlock 计数器：偶数 = 稳定可读，奇数 = 写入中
    pub(crate) seq: AtomicU64,
    /// STATE_EMPTY / OCCUPIED / TOMBSTONE / OVERFLOW
    pub(crate) state: AtomicU8,
    /// h2: hash 高 8 位，用于快速过滤（Swiss Table 核心思想）
    pub(crate) h2: AtomicU8,
    /// 完整 64-bit 哈希
    pub(crate) hash: AtomicU64,
    /// 文件偏移
    pub(crate) offset: AtomicU64,
}

/// 计算 h2（hash 高 8 位）
#[inline]
pub(crate) fn h2(hash: u64) -> u8 {
    (hash >> 56) as u8
}

impl Slot {
    /// 创建空槽位
    pub(crate) const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            state: AtomicU8::new(STATE_EMPTY),
            h2: AtomicU8::new(0),
            hash: AtomicU64::new(0),
            offset: AtomicU64::new(0),
        }
    }

    /// Seqlock 读：返回快照或 None（写入中，需重试）
    ///
    /// H124 修复：数据字段使用 Acquire ordering，确保 ARM 等弱内存序架构上
    /// 读取到的数据在 seq 校验通过后对当前线程可见。
    #[inline]
    pub(crate) fn read(&self) -> Option<SlotSnapshot> {
        let s0 = self.seq.load(Ordering::Acquire);
        if s0 & 1 == 1 {
            return None;
        }
        let state = self.state.load(Ordering::Acquire);
        let h2 = self.h2.load(Ordering::Acquire);
        let hash = self.hash.load(Ordering::Acquire);
        let offset = self.offset.load(Ordering::Acquire);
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
    ///
    /// 兜底策略：
    /// - spin 32 次后 `yield_now()`
    /// - yield 阈值后 `park_timeout(100µs)` 让出 CPU，避免永久空转
    #[inline]
    pub(crate) fn acquire_write(&self) -> u64 {
        let mut spin_count = 0u32;
        loop {
            let s = self.seq.load(Ordering::Acquire);
            if s & 1 == 0
                && self
                    .seq
                    .compare_exchange_weak(s, s | 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
            {
                return s;
            }
            spin_count += 1;
            if spin_count < 32 {
                std::hint::spin_loop();
            } else if spin_count < 1024 {
                std::thread::yield_now();
            } else {
                std::thread::park_timeout(std::time::Duration::from_micros(100));
            }
        }
    }

    /// 释放 seqlock（original + 2）
    #[inline]
    pub(crate) fn release_write(&self, original: u64) {
        self.seq.store(original.wrapping_add(2), Ordering::Release);
    }

    /// Seqlock 读 + 自旋退避兜底：读到一致快照或重试（spin → yield → park）
    ///
    /// 修复 clippy never_loop：原代码用外层 `'read: loop { ... loop { break 'read } }`
    /// 双层循环，外层循环实际不会执行第二次迭代（内层只能通过 `break 'read` 退出），
    /// 折叠为单循环后语义等价，退避策略（spin 16 → yield → park 100µs）不变。
    #[inline]
    pub(crate) fn read_with_backoff(&self) -> SlotSnapshot {
        let mut spin_count = 0u32;
        loop {
            if let Some(s) = self.read() {
                return s;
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
    }
}

/// 槽位快照，包含某一时刻的完整读视图
#[derive(Clone, Copy, Debug)]
pub(crate) struct SlotSnapshot {
    pub(crate) state: u8,
    pub(crate) h2: u8,
    pub(crate) hash: u64,
    pub(crate) offset: u64,
}
