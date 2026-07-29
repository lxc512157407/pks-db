//! 分片数据结构
//!
//! 256 分片 × 初始 1024 槽，线性探测 + tombstone 复用。
//! RwLock 保护分片：读锁用于正常读写，写锁仅用于扩容。
//! 256 分片确保 16 线程并发时每分片竞争 ≤ 2 线程。

use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::slot::Slot;

/// 溢出表类型：hash → Vec<(key, offset)>
type OverflowTable = HashMap<u64, Vec<(Vec<u8>, u64)>>;

/// 分片数量，必须是 2 的幂
pub(crate) const NUM_SHARDS: usize = 64;

/// 每个分片初始槽位数
pub(crate) const INITIAL_CAPACITY: usize = 1024;

/// 分片：RwLock 保护内部数据
pub(crate) struct Shard {
    /// RwLock：读锁用于正常读写，写锁仅用于扩容
    pub(crate) inner: RwLock<ShardInner>,
}

/// 分片内部数据
pub(crate) struct ShardInner {
    /// 槽位数组
    pub(crate) slots: Box<[Slot]>,
    /// 当前容量
    pub(crate) capacity: usize,
    /// 墓碑数量
    pub(crate) tombstones: usize,
    /// 非空槽位计数（OCCUPIED + OVERFLOW + TOMBSTONE），用于负载因子计算
    ///
    /// 唯一变更时机：写入空槽时 +1（墓碑复用不改变非空数）。
    /// grow() 后重置为存活条目数（墓碑被丢弃）。
    pub(crate) occupied: AtomicUsize,
    /// 64-bit 碰撞溢出表：hash → Vec<(key, offset)>
    pub(crate) overflow: parking_lot::Mutex<OverflowTable>,
}

impl ShardInner {
    /// 创建指定容量的分片
    pub(crate) fn new(capacity: usize) -> Self {
        let mut slot_vec = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            slot_vec.push(Slot::new());
        }
        Self {
            slots: slot_vec.into_boxed_slice(),
            capacity,
            tombstones: 0,
            occupied: AtomicUsize::new(0),
            overflow: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    /// 当前负载因子 = 非空槽 / 容量
    ///
    /// 0.6 阈值触发预扩容，0.75 是线性探测的性能拐点（Knuth）。
    #[inline]
    pub(crate) fn load_factor(&self) -> f64 {
        self.occupied.load(Ordering::Relaxed) as f64 / self.capacity as f64
    }

    /// 容量掩码（capacity 必须是 2 的幂）
    pub(crate) fn mask(&self) -> usize {
        self.capacity - 1
    }

    /// 线性探测迭代器
    pub(crate) fn probe(&self, hash: u64) -> ProbeIter {
        ProbeIter {
            mask: self.mask(),
            start: hash as usize & self.mask(),
            i: 0,
            capacity: self.capacity,
        }
    }

    /// 获取溢出表锁（MutexGuard，可读可写）
    ///
    /// IDX5 修复：合并 overflow() 和 overflow_mut()（实现完全相同）。
    /// Mutex 本身不区分读写，统一用 overflow() 获取锁。
    #[inline]
    pub(crate) fn overflow(&self) -> parking_lot::MutexGuard<'_, OverflowTable> {
        self.overflow.lock()
    }
}

/// 线性探测迭代器
pub(crate) struct ProbeIter {
    mask: usize,
    start: usize,
    i: usize,
    capacity: usize,
}

impl Iterator for ProbeIter {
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
