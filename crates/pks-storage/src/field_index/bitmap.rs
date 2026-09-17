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
    /// #33 FIX: 超过 MAX_BITMAP_BITS 时静默返回（避免数据路径中断），
    /// 替换原 debug_assert!（release 构建不 panic 但不阻止越界写入）。
    pub fn set(&mut self, pos: u32) {
        if pos >= MAX_BITMAP_BITS {
            return;
        }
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
        let len = self.bits.len().max(other.bits.len());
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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod bitmap_tests {
    use super::*;

    /// set/get 基础往返 + 跨 word 边界（pos 63/64）
    #[test]
    fn set_get_roundtrip_cross_word() {
        let mut b = Bitmap::new();
        b.set(0);
        b.set(63);
        b.set(64);
        b.set(65535);
        assert!(b.get(0) && b.get(63) && b.get(64) && b.get(65535));
        assert!(!b.get(1) && !b.get(62) && !b.get(65));
    }

    /// MAX_BITMAP_BITS 越界静默返回（#33 FIX）
    #[test]
    fn set_beyond_max_silent_noop() {
        let mut b = Bitmap::new();
        b.set(65536); // 越界 → 静默
        assert!(!b.get(65536));
        assert!(b.is_empty());
    }

    /// count 统计
    #[test]
    fn count_bits() {
        let mut b = Bitmap::new();
        b.set(1);
        b.set(64);
        b.set(100);
        assert_eq!(b.count(), 3);
    }

    /// and 交集
    #[test]
    fn and_intersection() {
        let mut a = Bitmap::new();
        a.set(1);
        a.set(2);
        let mut c = Bitmap::new();
        c.set(2);
        c.set(3);
        let r = a.and(&c);
        assert!(r.get(2));
        assert!(!r.get(1) && !r.get(3));
    }

    /// or 并集
    #[test]
    fn or_union() {
        let mut a = Bitmap::new();
        a.set(1);
        let mut c = Bitmap::new();
        c.set(100);
        let r = a.or(&c);
        assert!(r.get(1) && r.get(100));
    }

    /// not 补集：max_bits 内取反 + 尾字截断
    #[test]
    fn not_complement_within_max_bits() {
        let mut a = Bitmap::new();
        a.set(0);
        a.set(63);
        let r = a.not(64);
        assert!(!r.get(0) && !r.get(63));
        assert!(r.get(1) && r.get(62));
        // 64 位正好一个 word，无越界位
        assert!(!r.get(64));
    }

    /// iter_set 遍历顺序与完整性
    #[test]
    fn iter_set_enumerates() {
        let mut b = Bitmap::new();
        b.set(0);
        b.set(65);
        b.set(128);
        let got: Vec<u32> = b.iter_set().collect();
        assert_eq!(got, vec![0, 65, 128]);
    }

    /// word_count / is_empty
    #[test]
    fn word_count_and_empty() {
        let mut b = Bitmap::new();
        assert!(b.is_empty());
        assert_eq!(b.word_count(), 0);
        b.set(200);
        assert_eq!(b.word_count(), 4); // 200/64 = 3.x → 4 words
        assert!(!b.is_empty());
    }
}
