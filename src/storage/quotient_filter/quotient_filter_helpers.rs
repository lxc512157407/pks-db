//! Adaptive Quotient Filter — 扩容辅助方法
//!
//! 从 quotient_filter.rs 提取的扩容（expand）和重新插入逻辑，控制文件长度（铁律 2）。

use super::QuotientFilter;

impl QuotientFilter {
    /// 使用完整哈希值重新插入到新槽位数组（用于扩容）
    pub(crate) fn reinsert_from_hash(&mut self, hash: u64) {
        let (quotient, remainder) = self.decompose(hash);
        let idx = self.find_actual_index(quotient);
        let num_slots = self.slots.len();
        let mut target = idx;
        for _ in 0..num_slots {
            if !self.slots[target].occupied {
                self.slots[target].remainder = remainder;
                self.slots[target].hash_value = hash;
                self.slots[target].occupied = true;
                self.slots[target].run_ended = true;
                if target != quotient {
                    self.slots[target].is_shifted = true;
                }
                self.count += 1;
                return;
            }
            target = (target + 1) % num_slots;
        }
    }

    /// 扩容（2x）
    ///
    /// 创建两倍大小的新槽位数组，使用存储的完整哈希值重新插入所有元素。
    pub(crate) fn expand(&mut self) {
        let old_slots = self.slots.clone();
        let new_size = self.slots.len() * 2;
        self.quotient_bits += 1;
        self.slots = vec![super::Slot::default(); new_size];
        self.count = 0;

        // 使用存储的完整哈希值重新插入所有元素
        for slot in &old_slots {
            if slot.occupied {
                self.reinsert_from_hash(slot.hash_value);
            }
        }
    }
}
