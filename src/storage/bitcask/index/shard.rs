//! 分片数据结构
//!
//! 64 分片 × 初始 1024 槽，线性探测 + tombstone 复用。
//! RwLock 保护分片：读锁用于正常读写，写锁仅用于扩容。

use parking_lot::RwLock;
use std::collections::HashMap;

use super::slot::Slot;

/// 溢出表类型：hash → Vec<(key, offset)>
type OverflowTable = HashMap<u64, Vec<(Vec<u8>, u64)>>;

/// 分片数量，必须是 2 的幂
pub(crate) const NUM_SHARDS: usize = 64;

/// 每个分片初始槽位数
pub(crate) const INITIAL_CAPACITY: usize = 1024;

/// 负载因子分子: (occupied + tombstones) / capacity > 3/4 时扩容
#[allow(dead_code)]
const LOAD_FACTOR_NUM: usize = 3;

/// 负载因子分母
#[allow(dead_code)]
const LOAD_FACTOR_DEN: usize = 4;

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
            overflow: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    /// 容量掩码（capacity 必须是 2 的幂）
    pub(crate) fn mask(&self) -> usize {
        self.capacity - 1
    }

    /// 线性探测迭代器
    pub(crate) fn probe(&self, hash: u64) -> ProbeIter<'_> {
        ProbeIter {
            slots: &self.slots,
            mask: self.mask(),
            start: hash as usize & self.mask(),
            i: 0,
            capacity: self.capacity,
        }
    }

    /// 获取溢出表读锁
    #[inline]
    pub(crate) fn overflow(
        &self,
    ) -> parking_lot::MutexGuard<'_, OverflowTable> {
        self.overflow.lock()
    }

    /// 获取溢出表写锁
    #[inline]
    pub(crate) fn overflow_mut(
        &self,
    ) -> parking_lot::MutexGuard<'_, OverflowTable> {
        self.overflow.lock()
    }
}

/// 线性探测迭代器
pub(crate) struct ProbeIter<'a> {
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
