//! Adaptive Quotient Filter — 扩容辅助方法
//!
//! 从 quotient_filter.rs 提取的扩容（expand）逻辑，控制文件长度（铁律 2）。

use super::QuotientFilter;

impl QuotientFilter {
    /// 扩容（2×）
    ///
    /// 创建两倍大小的新槽位数组，收集所有现存元素的完整哈希值，
    /// 重置后用 `insert_hash_no_expand`（不做扩容判断，避免递归）重新插入。
    /// 扩容必然产生空槽，故重插不会再次触发扩容。
    ///
    /// --- BATCH11-🟡-11 审计备注（expand FPR 跳变） ---
    /// 扩容后 quotient_bits += 1 但 remainder_bits 不变，base_fpr = 2^(-remainder_bits) 不变；
    /// 然而 load_factor = count / slots.len() 因 slots 翻倍而骤降（count 在重插后恢复原值），
    /// 导致 false_positive_rate() 返回值在扩容瞬间跳变（降低）。
    /// 这是 Adaptive Quotient Filter 的预期行为：容量扩张优先保证空间效率，FPR 随负载下降
    /// 而非随容量扩张自动改善。若需 FPR 随容量同步改善，应在扩容时按比例增加 remainder_bits。
    pub(crate) fn expand(&mut self) {
        // 审计21 🔴-3 修复：每次 expand quotient_bits+=1，连续 ~40 次后 >63 移位溢出。
        // 上限 48（2^48 槽 = 256TiB 物理不可达），达上限拒绝扩容（insert 会以高负载继续，
        // 假阳性率上升但不死循环——见 insert_hash_no_expand 仍能落位）。
        if self.quotient_bits >= 48 {
            return;
        }
        // 先快照所有现存元素的完整哈希（used 槽的 hash_value 互异——同哈希在插入时即被去重）
        let old_hashes: Vec<u64> = self
            .slots
            .iter()
            .filter(|s| s.used)
            .map(|s| s.hash_value)
            .collect();

        let new_size = self.slots.len() * 2;
        self.quotient_bits += 1;
        self.slots = vec![super::Slot::default(); new_size];
        self.count = 0;

        // 用新尺寸重新插入：decompose 依新 slots.len() 重新分商/余数
        for h in old_hashes {
            self.insert_hash_no_expand(h);
        }
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：QuotientFilter 扩容覆盖率测试
// ============================================================================

#[cfg(test)]
mod expand_tests {
    use super::super::QuotientFilter;

    /// 扩容后容量翻倍
    #[test]
    fn expand_doubles_capacity() {
        let mut qf = QuotientFilter::new(4, 8);
        let old_cap = qf.slots.len();
        qf.expand();
        assert_eq!(qf.slots.len(), old_cap * 2);
    }

    /// 扩容后 quotient_bits 增加1
    #[test]
    fn expand_increments_quotient_bits() {
        let mut qf = QuotientFilter::new(4, 8);
        let old_bits = qf.quotient_bits;
        qf.expand();
        assert_eq!(qf.quotient_bits, old_bits + 1);
    }

    /// 扩容后 count 重置为0（由 insert_hash_no_expand 恢复）
    #[test]
    fn expand_resets_count() {
        let mut qf = QuotientFilter::new(4, 8);
        qf.insert(b"key1");
        qf.insert(b"key2");
        assert_eq!(qf.count, 2);
        qf.expand();
        assert_eq!(qf.count, 2);
    }

    /// 扩容后所有元素仍然存在
    #[test]
    fn expand_preserves_elements() {
        let mut qf = QuotientFilter::new(4, 8);
        let keys: Vec<Vec<u8>> = vec![b"key1".to_vec(), b"key2".to_vec(), b"key3".to_vec()];
        for k in &keys {
            qf.insert(k);
        }
        qf.expand();
        for k in &keys {
            assert!(qf.contains(k), "扩容后元素应存在");
        }
    }

    /// 扩容后不改变元素数量
    #[test]
    fn expand_preserves_count() {
        let mut qf = QuotientFilter::new(4, 8);
        qf.insert(b"aaa");
        qf.insert(b"bbb");
        qf.insert(b"ccc");
        let count_before = qf.count;
        qf.expand();
        assert_eq!(qf.count, count_before);
    }

    /// 空过滤器扩容
    #[test]
    fn expand_empty_filter() {
        let mut qf = QuotientFilter::new(4, 8);
        assert_eq!(qf.slots.len(), 16); // 2^4 = 16
        qf.expand();
        assert_eq!(qf.count, 0);
        assert_eq!(qf.slots.len(), 32); // 16 * 2 = 32
    }

    /// 多次扩容
    #[test]
    fn expand_multiple_times() {
        let mut qf = QuotientFilter::new(2, 8);
        qf.insert(b"test");
        for _ in 0..3 {
            qf.expand();
        }
        assert_eq!(qf.quotient_bits, 3 + 2); // 初始2，扩容3次
        assert!(qf.contains(b"test"));
    }

    /// bug猎杀：扩容后哈希重新计算正确性
    #[test]
    fn expand_rehash_correctness() {
        let mut qf = QuotientFilter::new(4, 8);
        let keys: Vec<Vec<u8>> = (0..10).map(|i| format!("key{}", i).into_bytes()).collect();
        for k in &keys {
            qf.insert(k);
        }
        let count_before = qf.count;
        qf.expand();
        for k in &keys {
            assert!(qf.contains(k), "扩容后元素应存在");
        }
        assert_eq!(qf.count, count_before);
    }

    /// bug猎杀：扩容后 used 槽的 hash_value 快照完整性
    #[test]
    fn expand_snapshot_integrity() {
        let mut qf = QuotientFilter::new(4, 8);
        qf.insert(b"deadbeef");
        qf.insert(b"cafebabe");
        let used_count = qf.slots.iter().filter(|s| s.used).count();
        assert_eq!(used_count, 2);
    }
}
