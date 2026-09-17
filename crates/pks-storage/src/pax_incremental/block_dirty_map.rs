//! 块级脏位图
//!
//! 使用 AtomicU64 位图追踪哪些 PaxBlock 被修改。
//! 支持无锁标记前 64 个块，超过 64 块时退化为 Vec<bool>。

use std::sync::atomic::{AtomicU64, Ordering};

/// 块级脏标记 — 追踪哪些 PaxBlock 被修改
///
/// 使用 AtomicU64 位图，支持 64 个块的无锁标记。
/// 超过 64 块时退化为 Vec<bool>（需要锁保护）。
///
/// 接入状态（防误报说明，Q27 已交叉验证）：
/// - 此结构体是 `PaxTable.block_dirty` 字段（pax_backend/pax_table.rs:40）
/// - `dirty_blocks()` 在 `PaxBackend::save_incremental` 中被调用（pax_backend/mod.rs:95）
///   直接决定哪些块需要写盘（dirty_blocks 为空时跳过该表）
/// - `mark_block_dirty/reset/dirty_count` 在 PaxTable flush 路径中被调用
/// - `#[allow(dead_code)]` 仅用于抑制 `block_count` 字段的 lint
#[allow(dead_code)]
pub struct BlockDirtyMap {
    /// bit[i] = 1 表示第 i 块有未刷盘的修改
    bits: AtomicU64,
    /// 超过 64 块的扩展标记
    extended: parking_lot::RwLock<Vec<bool>>,
    /// 总块数上限（当前活跃块数）
    block_count: AtomicU64,
}

impl Default for BlockDirtyMap {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockDirtyMap {
    pub fn new() -> Self {
        BlockDirtyMap {
            bits: AtomicU64::new(0),
            extended: parking_lot::RwLock::new(Vec::new()),
            block_count: AtomicU64::new(0),
        }
    }

    /// 标记指定块为脏
    #[inline]
    pub fn mark_block_dirty(&self, block_idx: usize) {
        if block_idx < 64 {
            self.bits.fetch_or(1u64 << block_idx, Ordering::Relaxed);
        } else {
            self.mark_extended_dirty(block_idx);
        }
    }

    /// 标记扩展区域脏块
    fn mark_extended_dirty(&self, block_idx: usize) {
        let mut ext = self.extended.write();
        let ei = block_idx - 64;
        if ei >= ext.len() {
            ext.resize(ei + 1, false);
        }
        ext[ei] = true;
    }

    /// 标记所有块为脏（全量 checkpoint 时用）
    pub fn mark_all_dirty(&self, total_blocks: usize) {
        if total_blocks <= 64 {
            let mask = if total_blocks >= 64 {
                !0u64
            } else {
                (1u64 << total_blocks) - 1
            };
            self.bits.fetch_or(mask, Ordering::Relaxed);
        } else {
            self.bits.fetch_or(!0u64, Ordering::Relaxed);
            let mut ext = self.extended.write();
            // ROUND-27 修复：扩展区 [0, total_blocks-64) 必须全部置脏。
            // 原 `ext.resize(need, true)` 只给 resize 新增的槽填 true，已存在的 clean 槽
            // 会残留，导致 mark_all_dirty 漏标先前 clean 的扩展块——例如先 mark 64/66
            // （留 block 65 = ext[1] 为 clean），再 mark_all_dirty(70)：resize(6,true) 不改
            // 已有的 ext[1]=false，block 65 漏标，dirty_count 也偏小（69 而非 70）。
            let need = total_blocks - 64;
            ext.resize(need, false);
            for slot in ext.iter_mut() {
                *slot = true;
            }
        }
    }

    /// 检查指定块是否脏
    #[inline]
    pub fn is_dirty(&self, block_idx: usize) -> bool {
        if block_idx < 64 {
            (self.bits.load(Ordering::Relaxed) >> block_idx) & 1 == 1
        } else {
            let ext = self.extended.read();
            let ei = block_idx - 64;
            ei < ext.len() && ext[ei]
        }
    }

    /// 获取所有脏块索引
    pub fn dirty_blocks(&self) -> Vec<usize> {
        let mut result = Vec::new();
        self.collect_base_dirty(&mut result);
        self.collect_extended_dirty(&mut result);
        result
    }

    /// 收集前 64 块中的脏块
    fn collect_base_dirty(&self, result: &mut Vec<usize>) {
        let bits = self.bits.load(Ordering::Relaxed);
        for i in 0..64 {
            if (bits >> i) & 1 == 1 {
                result.push(i);
            }
        }
    }

    /// 收集扩展区域中的脏块
    fn collect_extended_dirty(&self, result: &mut Vec<usize>) {
        let ext = self.extended.read();
        for (ei, &dirty) in ext.iter().enumerate() {
            if dirty {
                result.push(64 + ei);
            }
        }
    }

    /// 脏块数量
    pub fn dirty_count(&self) -> usize {
        let bits = self.bits.load(Ordering::Relaxed);
        let base = bits.count_ones() as usize;
        let ext = self.extended.read();
        let extra = ext.iter().filter(|&&b| b).count();
        base + extra
    }

    /// 是否有任何脏块
    pub fn has_dirty(&self) -> bool {
        self.bits.load(Ordering::Relaxed) != 0 || self.extended.read().iter().any(|&b| b)
    }

    /// 重置所有脏标记
    pub fn reset(&self) {
        self.bits.store(0, Ordering::Relaxed);
        self.extended.write().clear();
    }

    /// 清除指定块的脏标记
    pub fn clear_block(&self, block_idx: usize) {
        if block_idx < 64 {
            self.bits.fetch_and(!(1u64 << block_idx), Ordering::Relaxed);
        } else {
            let mut ext = self.extended.write();
            let ei = block_idx - 64;
            if ei < ext.len() {
                ext[ei] = false;
            }
        }
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod block_dirty_map_tests {
    use super::*;

    #[test]
    fn mark_and_check() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(5);
        assert!(m.is_dirty(5));
        assert!(!m.is_dirty(6));
    }

    #[test]
    fn mark_all_then_count() {
        let m = BlockDirtyMap::new();
        m.mark_all_dirty(20);
        assert_eq!(m.dirty_count(), 20);
        assert!(m.has_dirty());
    }

    #[test]
    fn dirty_blocks_list() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(3);
        m.mark_block_dirty(17);
        let list = m.dirty_blocks();
        assert!(list.contains(&3) && list.contains(&17));
    }

    #[test]
    fn clear_block_selective() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(1);
        m.mark_block_dirty(2);
        m.clear_block(1);
        assert!(!m.is_dirty(1));
        assert!(m.is_dirty(2));
    }

    #[test]
    fn reset_clears_everything() {
        let m = BlockDirtyMap::new();
        m.mark_all_dirty(50);
        m.reset();
        assert!(!m.has_dirty());
        assert_eq!(m.dirty_count(), 0);
    }

    #[test]
    fn empty_map_no_dirty() {
        let m = BlockDirtyMap::new();
        assert!(!m.has_dirty());
        assert!(m.dirty_blocks().is_empty());
        assert_eq!(m.dirty_count(), 0);
    }

    /// 重复 mark 同一块不重复计数（幂等）
    #[test]
    fn mark_duplicate_idempotent() {
        let m = BlockDirtyMap::new();
        m.mark_block_dirty(7);
        m.mark_block_dirty(7);
        assert_eq!(m.dirty_count(), 1);
    }
}
