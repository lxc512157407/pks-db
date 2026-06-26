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
    pub(crate) fn expand(&mut self) {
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
