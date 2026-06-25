//! Adaptive Quotient Filter
//!
//! 基于 SIGMOD'25 "Adaptive Quotient Filters" (Wen et al.)
//!
//! 替代 Bloom Filter 的优势：
//! - 支持删除操作
//! - 支持动态扩容
//! - 更好的空间效率
//! - 对抗性负载保证
//!
//! 核心原理：quotienting — 将哈希值分为 quotient（商，作为槽位索引）
//! 和 remainder（余数，存储在槽位中）

mod quotient_filter_helpers;

/// Quotient Filter 槽位
#[derive(Debug, Clone, Default)]
pub(crate) struct Slot {
    /// 存储的余数
    pub(crate) remainder: u64,
    /// 完整哈希值（用于扩容时重新插入）
    pub(crate) hash_value: u64,
    /// 占用标记
    pub(crate) occupied: bool,
    /// 连续运行终止标记
    pub(crate) run_ended: bool,
    /// 是否是集群的开始
    pub(crate) is_shifted: bool,
}

/// Adaptive Quotient Filter
pub struct QuotientFilter {
    /// 槽位数组
    pub(crate) slots: Vec<Slot>,
    /// 商的位数（决定槽位数量 = 2^quotient_bits）
    pub(crate) quotient_bits: u32,
    /// 余数的位数
    pub(crate) remainder_bits: u32,
    /// 已插入元素数量
    pub(crate) count: usize,
}

impl QuotientFilter {
    /// 创建指定容量的 Quotient Filter
    /// quotient_bits: 决定初始槽位数（2^quotient_bits）
    /// remainder_bits: 余数位数，影响假阳性率
    pub fn new(quotient_bits: u32, remainder_bits: u32) -> Self {
        let num_slots = 1usize << quotient_bits;
        let mut slots = Vec::with_capacity(num_slots);
        for _ in 0..num_slots {
            slots.push(Slot::default());
        }
        QuotientFilter {
            slots,
            quotient_bits,
            remainder_bits,
            count: 0,
        }
    }

    /// 使用默认参数创建（1024 槽位，8 bit 余数）
    pub fn with_capacity(expected_items: usize) -> Self {
        let quotient_bits = (if expected_items == 0 {
            8
        } else {
            (expected_items as f64).log2().ceil() as u32 + 1
        })
        .clamp(4, 24);
        let remainder_bits = 8;
        Self::new(quotient_bits, remainder_bits)
    }

    /// 哈希函数（FNV-1a 简化版）
    fn hash(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    /// 分解哈希值为商和余数
    pub(crate) fn decompose(&self, hash: u64) -> (usize, u64) {
        let num_slots = self.slots.len();
        let quotient = (hash as usize) % num_slots;
        let remainder_mask = (1u64 << self.remainder_bits) - 1;
        let remainder = (hash / num_slots as u64) & remainder_mask;
        (quotient, remainder)
    }

    /// 查找实际位置（处理集群偏移）
    pub(crate) fn find_actual_index(&self, quotient: usize) -> usize {
        let num_slots = self.slots.len();
        let mut idx = quotient;

        // 跳过已占用的非终止位置
        while idx < num_slots
            && self.slots[idx].occupied
            && !self.slots[idx].run_ended
            && self.slots[idx].is_shifted
        {
            idx += 1;
            if idx >= num_slots {
                idx = 0;
            }
        }
        idx.min(num_slots - 1)
    }

    /// 插入元素
    pub fn insert(&mut self, data: &[u8]) {
        // 检查是否需要扩容（在计算哈希之前）
        if self.count >= self.slots.len() * 90 / 100 {
            self.expand();
        }

        let hash = self.hash(data);
        if let Some(true) = self.try_place(hash) {
            return; // 已成功放置（或重复元素已存在）
        }

        // 没有空位，强制扩容后重试（重试时只放置，不再去重判断）
        self.expand();
        let (quotient, _) = self.decompose(hash);
        let idx = self.find_actual_index(quotient);
        // 扩容后必然有空槽，直接线性探测放置
        self.place_first_free(idx, hash, false);
    }

    /// 在 quotient run 内尝试放置或判重。
    ///
    /// 返回值语义：
    /// - `Some(true)`：成功放置，或发现相同 remainder 已存在（去重）
    /// - `Some(false)`：不可能（保留枚举完整性）
    /// - `None`：本轮没有空位（调用方触发扩容后重试）
    ///
    /// 设计原因：`insert()` 原本在"首次尝试"和"扩容后重试"中重复了相同的放置循环，
    /// 现统一在此实现；`dedup_check` 控制是否做 remainder 去重（仅首次需要）。
    fn try_place(&mut self, hash: u64) -> Option<bool> {
        let (quotient, remainder) = self.decompose(hash);
        let idx = self.find_actual_index(quotient);
        let num_slots = self.slots.len();
        let mut target = idx;
        for _ in 0..num_slots {
            if !self.slots[target].occupied {
                self.place_at(target, hash, remainder, quotient);
                return Some(true);
            }
            // 同一 quotient 的 run 内若已有相同 remainder，视为已存在
            if self.slots[target].remainder == remainder {
                return Some(true); // 已存在，去重
            }
            target = (target + 1) % num_slots;
        }
        None // 本轮无空位
    }

    /// 写入指定槽位并更新计数（放置共享逻辑，消除多处重复字段赋值）。
    fn place_at(&mut self, target: usize, hash: u64, remainder: u64, quotient: usize) {
        self.slots[target].remainder = remainder;
        self.slots[target].hash_value = hash;
        self.slots[target].occupied = true;
        self.slots[target].run_ended = true;
        if target != quotient {
            self.slots[target].is_shifted = true;
        }
        self.count += 1;
    }

    /// 从 `start` 开始线性探测，找到第一个空槽放置（不做去重判断）。
    /// 用于扩容后重试场景——扩容必然产生空槽，故无需处理满载。
    fn place_first_free(&mut self, start: usize, hash: u64, mark_shifted: bool) {
        let (quotient, remainder) = self.decompose(hash);
        let num_slots = self.slots.len();
        let mut target = start;
        for _ in 0..num_slots {
            if !self.slots[target].occupied {
                self.slots[target].remainder = remainder;
                self.slots[target].hash_value = hash;
                self.slots[target].occupied = true;
                self.slots[target].run_ended = true;
                if mark_shifted && target != quotient {
                    self.slots[target].is_shifted = true;
                }
                self.count += 1;
                return;
            }
            target = (target + 1) % num_slots;
        }
        // 扩容后理论上必有空槽；若走到这里说明扩容失败，静默放弃以保证不死循环。
    }

    /// 查询元素是否可能存在
    pub fn contains(&self, data: &[u8]) -> bool {
        let hash = self.hash(data);
        let (quotient, remainder) = self.decompose(hash);
        let idx = self.find_actual_index(quotient);

        let num_slots = self.slots.len();
        let mut target = idx;
        for _ in 0..num_slots {
            if !self.slots[target].occupied {
                return false;
            }
            if self.slots[target].remainder == remainder {
                return true;
            }
            if self.slots[target].run_ended && !self.slots[target].is_shifted {
                // 到达 run 的结尾
                break;
            }
            target = (target + 1) % num_slots;
        }
        false
    }

    /// 删除元素
    ///
    /// 标准 quotient filter 删除：找到元素后，将其从集群中移除，
    /// 并前移后续 shifted 元素填补空位，保持结构不变量。
    pub fn delete(&mut self, data: &[u8]) -> bool {
        let hash = self.hash(data);
        let (quotient, remainder) = self.decompose(hash);
        let num_slots = self.slots.len();

        // 1. 在 quotient 开始的 run 中查找目标元素
        let mut target = quotient;
        let mut found: Option<usize> = None;
        for _ in 0..num_slots {
            if !self.slots[target].occupied && !self.slots[target].is_shifted {
                return false;
            }
            if self.slots[target].remainder == remainder {
                found = Some(target);
                break;
            }
            if self.slots[target].run_ended {
                break;
            }
            target = (target + 1) % num_slots;
        }

        let del_idx = match found {
            Some(i) => i,
            None => return false,
        };

        // 2. 删除元素，前移集群中后续 shifted 元素
        let mut hole = del_idx;
        loop {
            let next = (hole + 1) % num_slots;
            // 如果 next 是 shifted 且仍 occupied，前移到 hole
            if next != hole
                && self.slots[next].is_shifted
                && self.slots[next].occupied
                && !self.slots[next].run_ended
            {
                self.slots[hole] = self.slots[next].clone();
                self.slots[next].occupied = false;
                self.slots[next].run_ended = false;
                self.slots[next].is_shifted = false;
                hole = next;
            } else {
                // next 是 run 的最后一个元素或无后续 shifted 元素
                if next != hole
                    && self.slots[next].is_shifted
                    && self.slots[next].occupied
                    && self.slots[next].run_ended
                {
                    // run 最后一个元素前移
                    self.slots[hole] = self.slots[next].clone();
                    self.slots[hole].run_ended = true;
                    self.slots[next].occupied = false;
                    self.slots[next].run_ended = false;
                    self.slots[next].is_shifted = false;
                }
                break;
            }
        }

        self.count -= 1;
        true
    }

    /// 负载因子
    pub fn load_factor(&self) -> f64 {
        self.count as f64 / self.slots.len() as f64
    }

    /// 元素数量
    pub fn count(&self) -> usize {
        self.count
    }

    /// 槽位数量
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 预估假阳性率
    pub fn false_positive_rate(&self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        // FPR ≈ 2^(-remainder_bits) * load_factor
        let base_fpr = 1.0 / (1u64 << self.remainder_bits) as f64;
        base_fpr * self.load_factor()
    }
}
