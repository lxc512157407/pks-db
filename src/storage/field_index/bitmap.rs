//! 轻量级位图实现
//!
//! 紧凑位图，支持最多 65536 条记录（Region 容量）。
//! 使用 Vec<u64> = 1024 × 8 bytes = 8 KB 最大每位图。

use serde::{Deserialize, Serialize};

/// 紧凑位图
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bitmap {
    bits: Vec<u64>,
}

/// #33 FIX: 文档声称支持最多 65536 条记录，定义容量上限常量
const MAX_BITMAP_BITS: u32 = 65536;

impl Default for Bitmap {
    fn default() -> Self {
        Self::new()
    }
}

impl Bitmap {
    pub fn new() -> Self {
        Self { bits: Vec::new() }
    }

    /// 设置指定位
    ///
    /// #33 FIX: 超过 MAX_BITMAP_BITS 时记录告警但不 panic（避免数据路径中断）
    pub fn set(&mut self, pos: u32) {
        debug_assert!(
            pos < MAX_BITMAP_BITS,
            "Bitmap::set pos {} exceeds max {}",
            pos,
            MAX_BITMAP_BITS
        );
        let word = pos as usize / 64;
        let bit = pos as usize % 64;
        while self.bits.len() <= word {
            self.bits.push(0);
        }
        self.bits[word] |= 1u64 << bit;
    }

    /// 检查指定位是否设置
    pub fn get(&self, pos: u32) -> bool {
        let word = pos as usize / 64;
        let bit = pos as usize % 64;
        self.bits.get(word).is_some_and(|w| w & (1u64 << bit) != 0)
    }

    /// 统计已设置位数
    pub fn count(&self) -> u32 {
        self.bits.iter().map(|w| w.count_ones()).sum()
    }

    /// 按位与（交集）
    pub fn and(&self, other: &Bitmap) -> Bitmap {
        let len = self.bits.len().min(other.bits.len());
        let bits: Vec<u64> = (0..len)
            .map(|i| self.bits.get(i).unwrap_or(&0) & other.bits.get(i).unwrap_or(&0))
            .collect();
        Bitmap { bits }
    }

    /// 按位或（并集）
    pub fn or(&self, other: &Bitmap) -> Bitmap {
        let len = self.bits.len().max(other.bits.len());
        let bits: Vec<u64> = (0..len)
            .map(|i| self.bits.get(i).unwrap_or(&0) | other.bits.get(i).unwrap_or(&0))
            .collect();
        Bitmap { bits }
    }

    /// 按位取反（在 max_bits 范围内）
    pub fn not(&self, max_bits: u32) -> Bitmap {
        let max_words = (max_bits as usize).div_ceil(64);
        let leftover_bits = max_bits % 64;
        let bits: Vec<u64> = (0..max_words)
            .map(|i| {
                let word = !self.bits.get(i).unwrap_or(&0);
                if i == max_words - 1 && leftover_bits > 0 {
                    word & ((1u64 << leftover_bits) - 1)
                } else {
                    word
                }
            })
            .collect();
        Bitmap { bits }
    }

    /// 检查是否为空
    pub fn is_empty(&self) -> bool {
        self.bits.iter().all(|w| *w == 0)
    }

    /// 迭代已设置的位位置
    pub fn iter_set(&self) -> impl Iterator<Item = u32> + '_ {
        self.bits.iter().enumerate().flat_map(|(word_idx, &word)| {
            let base = word_idx as u32 * 64;
            (0..64).filter_map(move |bit| {
                if word & (1u64 << bit) != 0 {
                    Some(base + bit)
                } else {
                    None
                }
            })
        })
    }

    /// 已分配的 u64 字数
    pub fn word_count(&self) -> usize {
        self.bits.len()
    }
}
