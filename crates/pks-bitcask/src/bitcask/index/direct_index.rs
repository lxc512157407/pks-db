//! 直接数组索引 — O(1) 点查，无哈希开销
//!
//! 适用于连续自增 i64 主键（0, 1, 2, ...）。
//! key 作为 Vec 下标直接定位 offset，比哈希表快 ~4x。
//!
//! # 动态扩容
//!
//! 初次创建时容量固定（如 65536），当 key 超出当前容量时自动 2x 扩容。
//! 读路径通过 ArcSwap 完全无锁（load Guard → 原子读），写路径扩容时
//! 用 grow_lock 串行化，保证同一时刻只有一个线程执行 grow。

use arc_swap::ArcSwap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

// CR-2026-09-06-UnwrapSweep：锁迁移 parking_lot（锁中毒 panic 面消除）
use parking_lot::Mutex;

/// 空槽位标记
const DIRECT_EMPTY: u64 = u64::MAX;

/// 直接数组索引
///
/// key 作为数组下标直接定位 offset，无需哈希计算。
/// 使用 ArcSwap<Vec<AtomicU64>> 实现：
/// - **读**：load Guard → 原子读，完全无锁
/// - **扩容**：grow_lock 串行化，swap 整个 Arc<Vec>
pub struct DirectIndex {
    offsets: ArcSwap<Vec<AtomicU64>>,
    next_key: AtomicU64,
    /// 扩容互斥锁：保证同一时刻只有一个线程执行 grow，读路径不受影响
    grow_lock: Mutex<()>,
}

impl std::fmt::Debug for DirectIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectIndex")
            .field("capacity", &self.offsets.load().len())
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
            offsets: ArcSwap::from_pointee(v),
            next_key: AtomicU64::new(0),
            grow_lock: Mutex::new(()),
        }
    }

    /// O(1) 点查：key 作为下标直接读取 offset（无锁）
    #[inline]
    pub fn get(&self, key: i64) -> Option<u64> {
        let idx = key as usize;
        let cur = self.offsets.load();
        if idx >= cur.len() {
            return None;
        }
        let off = cur[idx].load(Ordering::Acquire);
        if off == DIRECT_EMPTY { None } else { Some(off) }
    }

    /// 追加插入：key 由内部自增分配，返回分配的 key
    ///
    /// 容量耗尽时自动 2x 扩容（原实现返回哨兵 -1 导致数据丢失）。
    #[inline]
    pub fn append(&self, offset: u64) -> i64 {
        loop {
            let cur = self.offsets.load();
            let next = self.next_key.load(Ordering::Acquire);
            if (next as usize) < cur.len() {
                if self
                    .next_key
                    .compare_exchange(next, next + 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    cur[next as usize].store(offset, Ordering::Release);
                    return next as i64;
                }
                // CAS 失败说明并发竞争，重试
                continue;
            }
            // 容量耗尽 — 扩容后重试
            self.ensure_capacity(next as usize);
        }
    }

    /// 按 key 设置 offset，容量不足时自动扩容
    ///
    /// BATCH13-🔴-1: 负 i64 key 经 `as usize` 回绕为巨大 usize → ensure_capacity
    /// 尝试分配 ~EB 级 Vec → OOM abort。当前实现已正确返回（第 104 行 `if key < 0 { return; }`），
    /// 属预期设计：DirectIndex 仅适用于非负自增主键（如 SQL 的 BIGINT UNSIGNED /
    /// 自增 ID）。负 key 数据由哈希索引（hash_index）的 insert 路径维护，是数据真实来源，
    /// 故不丢失。若业务需要支持负 key，应改用哈希索引而非 DirectIndex。
    ///
    /// 同时推进 next_key（确保 collect_offsets 能扫描到）
    #[inline]
    pub fn set(&self, key: i64, offset: u64) {
        // AUDIT-15 🔴-6: 负 i64 key 经 as usize 回绕为巨大 usize → ensure_capacity
        // 尝试分配 ~EB 级 Vec → OOM abort。DirectIndex 仅适用于非负自增主键;
        // 负 key 不写入(哈希索引仍由 insert 路径维护,是数据真实来源,故不丢失)。
        if key < 0 {
            return;
        }
        let idx = key as usize;
        // 快速路径：容量足够，直接原子写
        {
            let cur = self.offsets.load();
            if idx < cur.len() {
                cur[idx].store(offset, Ordering::Release);
                Self::advance_next_key(&self.next_key, key);
                return;
            }
        }
        // 慢速路径：容量不足，扩容后写入
        self.ensure_capacity(idx);
        let cur = self.offsets.load();
        cur[idx].store(offset, Ordering::Release);
        Self::advance_next_key(&self.next_key, key);
    }

    /// 批量设置连续 key 的 offsets
    ///
    /// 比逐行 `set()` 快 3-5 倍：
    /// - 1 次 ArcSwap load（而非 N 次）
    /// - 1 次 ensure_capacity（而非 N 次容量检查）
    /// - 1 次 next_key 更新（而非 N 次 CAS）
    ///
    /// 适用于自增主键批量导入（key = start_key, start_key+1, ...）。
    #[inline]
    pub fn set_batch(&self, start_key: i64, offsets: &[u64]) {
        if offsets.is_empty() {
            return;
        }
        // AUDIT-15 🔴-6: 同 set —— 负 start_key 防止 as usize 回绕导致 OOM abort。
        if start_key < 0 {
            return;
        }
        // BATCH13-🟠-6: 负 start_key 静默丢弃与 set() 行为一致，属预期设计。
        // DirectIndex 仅适用于非负自增主键；负 key 批量数据应走哈希索引路径。
        let start_idx = start_key as usize;
        let end_idx = start_idx + offsets.len();

        // 确保容量覆盖整个范围
        self.ensure_capacity(end_idx - 1);

        // 1 次 load，N 次原子 store
        let cur = self.offsets.load();
        for (i, &off) in offsets.iter().enumerate() {
            cur[start_idx + i].store(off, Ordering::Release);
        }

        // 1 次 next_key 推进
        Self::advance_next_key(&self.next_key, (end_idx - 1) as i64);
    }

    /// 软删除：标记为 DIRECT_EMPTY
    #[inline]
    pub fn mark_removed(&self, key: i64) {
        let idx = key as usize;
        let cur = self.offsets.load();
        if idx < cur.len() {
            cur[idx].store(DIRECT_EMPTY, Ordering::Release);
        }
    }

    /// 线性扫描收集所有存活 offset（已按 key 排序，无需额外 sort）
    #[inline]
    pub fn collect_offsets(&self) -> Vec<u64> {
        let cur = self.offsets.load();
        let max_key = self.next_key.load(Ordering::Acquire) as usize;
        let cap = max_key.min(cur.len());
        let mut offsets = Vec::with_capacity(cap);
        for i in 0..cap {
            let off = cur[i].load(Ordering::Acquire);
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

    // ── 内部辅助 ────────────────────────────────────────────────────

    /// 确保容量 >= min_idx+1，不足则 2x 扩容
    ///
    /// 通过 grow_lock 串行化扩容：读路径（get/set 快速路径）完全无锁，
    /// 仅当实际需要 grow 时才获取互斥锁。
    fn ensure_capacity(&self, min_idx: usize) {
        // 快速检查：可能其他线程已扩容完成
        if self.offsets.load().len() > min_idx {
            return;
        }
        let _lock = self.grow_lock.lock();
        // 双重检查：持锁后再次确认是否仍需扩容
        let cur = self.offsets.load();
        if min_idx < cur.len() {
            return;
        }
        // 扩容为当前容量的 2 倍，至少为 min_idx+1
        let new_cap = (cur.len() * 2).max(min_idx + 1);
        let mut new_offsets = Vec::with_capacity(new_cap);
        // 拷贝旧值
        for i in 0..cur.len() {
            new_offsets.push(AtomicU64::new(cur[i].load(Ordering::Acquire)));
        }
        // 填充剩余空槽
        for _ in cur.len()..new_cap {
            new_offsets.push(AtomicU64::new(DIRECT_EMPTY));
        }
        self.offsets.store(Arc::new(new_offsets));
    }

    /// CAS 推进 next_key 到 max(next_key, key+1)，带退避
    ///
    /// 兜底：超过 yield 阈值后 park_timeout，避免 CAS 竞争激烈时 CPU 空转。
    ///
    /// BATCH13-🟡-11: spin_count 阈值 16/1024 来自经验值（Linux 5.x+ 上下文切换约 5µs）。
    /// 在 ARM64 / 高负载服务器上 spin 16 次可能过早 yield（Cache line  bouncing 未热），
    /// 可考虑自适应退避（类似网络栈的 `backoff_each_time`）。当前值在 x86_64 上表现良好。
    fn advance_next_key(next_key: &AtomicU64, key: i64) {
        let new_next = (key + 1) as u64;
        let mut spin_count = 0u32;
        loop {
            let cur = next_key.load(Ordering::Acquire);
            if new_next <= cur {
                break;
            }
            if next_key
                .compare_exchange_weak(cur, new_next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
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

#[cfg(test)]
mod deep_tests {
    use super::*;

    /// mark_removed：删除后 get None、collect_offsets 跳过、next_key 不回退
    #[test]
    fn mark_removed_semantics() {
        let di = DirectIndex::with_capacity(16);
        di.set(3, 300);
        assert_eq!(di.get(3), Some(300));
        di.mark_removed(3);
        assert_eq!(di.get(3), None);
        assert!(
            !di.collect_offsets().contains(&300),
            "已删 offset 不应出现在 collect_offsets"
        );
        // next_key 不回退：再 set 同 key 仍可写
        di.set(3, 301);
        assert_eq!(di.get(3), Some(301));
    }

    /// set_batch：连续 key 批量设置 + collect 全量
    #[test]
    fn set_batch_and_collect() {
        let di = DirectIndex::with_capacity(64);
        let offsets: Vec<u64> = (100..110).collect();
        di.set_batch(5, &offsets);
        for (i, off) in offsets.iter().enumerate() {
            assert_eq!(di.get(5 + i as i64), Some(*off));
        }
        assert_eq!(di.collect_offsets().len(), 10);
    }

    /// 自动扩容：超初始容量 set 仍成功（ensure_capacity 慢速路径）
    #[test]
    fn set_beyond_initial_capacity_grows() {
        let di = DirectIndex::with_capacity(4);
        di.set(100, 12345);
        assert_eq!(di.get(100), Some(12345));
        // 小容量下的合法 key 仍可用
        di.set(2, 222);
        assert_eq!(di.get(2), Some(222));
    }

    /// 负 key：set 静默忽略（哈希索引才是数据来源），get 返回 None
    #[test]
    fn negative_key_set_is_ignored() {
        let di = DirectIndex::with_capacity(16);
        di.set(-5, 500);
        assert_eq!(di.get(-5), None, "负 key 不应写入 DirectIndex");
    }
}
