//! 核心压缩结构模块
//!
//! 实现成熟度: [Partial]
//!
//! 包含 CompressedIdList（排序差分 + 位打包压缩列表）、
//! PrefixSumIndex（前缀和加速随机访问索引）和 CompressedIdIter（迭代器）。
//!
//! 压缩流程：排序 → 差分编码 → 位打包
//! 利用论文核心洞察：邻居列表中的 ID 顺序不影响搜索结果，
//! 因此可以重排为最优编码顺序。

use super::bitpack::{bitpack, bitunpack, bitunpack_one, bitunpack_range};

/// 压缩后的 ID 列表
#[derive(Debug, Clone)]
pub struct CompressedIdList {
    /// 排序后的最小值（差分基准）
    pub(super) base: u64,
    /// 位打包数据：每个差分值用 bits_per_id 位存储
    pub(super) packed: Vec<u64>,
    /// 每个差分值的位数
    pub bits_per_id: u8,
    /// 元素数量
    pub(super) len: u32,
    /// O(1) 访问前缀和缓存（compress 时一次性构建）
    pub(super) prefix_sum: Option<PrefixSumIndex>,
}

impl CompressedIdList {
    /// 压缩一组 ID（排序无关性 → 排序 + 差分 + 位打包）
    ///
    /// 利用论文核心洞察：邻居列表中的 ID 顺序不影响搜索结果，
    /// 因此可以重排为最优编码顺序（升序 → 差分 → 小值）
    pub fn compress(ids: &[u64]) -> Self {
        if ids.is_empty() {
            return Self {
                base: 0,
                packed: Vec::new(),
                bits_per_id: 0,
                len: 0,
                prefix_sum: None,
            };
        }

        // 排序使差分最小化（论文 Section 3: ordering invariance）
        let mut sorted: Vec<u64> = ids.to_vec();
        sorted.sort_unstable();

        let base = sorted[0];

        // 差分编码：存储 base + delta_0, delta_1, ...
        let mut deltas: Vec<u64> = Vec::with_capacity(sorted.len());
        deltas.push(0); // 第一个元素相对 base 的差分为 0
        for i in 1..sorted.len() {
            deltas.push(sorted[i] - sorted[i - 1]);
        }

        // 找最大差分值以确定位宽
        let max_delta = *deltas.iter().max().unwrap_or(&0);
        let bits_per_id = if max_delta == 0 {
            0
        } else {
            64 - max_delta.leading_zeros() as u8
        };

        // 位打包：将所有差分值紧凑存储
        let packed = if bits_per_id == 0 {
            Vec::new()
        } else {
            bitpack(&deltas, bits_per_id)
        };

        // A31: compress 时一次性构建前缀和，get() 直接 O(1)
        let prefix_sum = if bits_per_id > 0 && ids.len() > 1 {
            let mut sums = Vec::with_capacity(sorted.len());
            let mut sum = 0u64;
            for d in &deltas {
                sum += d;
                sums.push(sum);
            }
            Some(PrefixSumIndex {
                base,
                prefix_sums: sums,
            })
        } else {
            None
        };

        Self {
            base,
            packed,
            bits_per_id,
            len: ids.len() as u32,
            prefix_sum,
        }
    }

    /// 解压为原始 ID 列表（恢复为未排序的原始输入）
    ///
    /// 注意：由于排序无关性，返回的是排序后的 ID，但搜索结果不受影响
    pub fn decompress(&self) -> Vec<u64> {
        if self.len == 0 {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            // 所有 ID 相同
            return vec![self.base; self.len as usize];
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);

        // 差分解码：累加恢复排序后的 ID
        // deltas[0] == 0（首元素相对 base 的差分），故首次累加得到 base
        let mut result = Vec::with_capacity(self.len as usize);
        let mut current = self.base;
        for delta in deltas {
            current += delta;
            result.push(current);
        }
        result
    }

    /// 随机访问：解压第 index 个 ID — O(1)
    ///
    /// 🟡-6 审计（已修复）：原 `index >= self.len` 时返回 0，但有效 ID 也可能为 0，
    /// 越界与合法值无法区分。现改为 `Option<u64>`，越界返回 `None`，
    /// 强迫调用方处理 OOB 情况。
    pub fn get(&self, index: usize) -> Option<u64> {
        if index >= self.len as usize {
            return None;
        }

        if self.bits_per_id == 0 {
            return Some(self.base);
        }

        // A31: 使用 compress 时预计算的前缀和，O(1) 随机访问
        if let Some(ref ps) = self.prefix_sum {
            return ps.get(index);
        }

        // fallback: O(n) 差分累加（不应到达此路径）
        let mut val = self.base;
        for i in 0..=index {
            let d = bitunpack_one(&self.packed, self.bits_per_id, i);
            if i > 0 {
                val += d;
            }
        }
        Some(val)
    }

    /// 批量随机访问：解压指定范围的 ID
    ///
    /// 比 get() 逐个调用更高效，利用位解包的连续性
    pub fn get_range(&self, start: usize, end: usize) -> Vec<u64> {
        let end = end.min(self.len as usize);
        if start >= end {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            return vec![self.base; end - start];
        }

        let deltas = bitunpack_range(&self.packed, self.bits_per_id, start, end);

        // 差分累加：需要 start 之前的前缀和
        let mut prefix = self.base;
        for i in 0..start {
            prefix += bitunpack_one(&self.packed, self.bits_per_id, i);
        }

        // BugHunt-10 FIX: push AFTER advance, not before (off-by-one)
        // 修复前：push(current) then current += delta → 结果偏移一位
        // 修复后：current += delta then push(current) → 结果正确
        let mut result = Vec::with_capacity(end - start);
        let mut current = prefix;
        for delta in deltas {
            current += delta;
            result.push(current);
        }
        result
    }

    /// 返回元素数量
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 返回压缩后内存占用（字节）
    pub fn compressed_size(&self) -> usize {
        self.packed.len() * 8 + 8 + 1 + 4
    }

    /// 返回原始内存占用（字节）
    pub fn original_size(&self) -> usize {
        self.len as usize * 8
    }

    /// 返回压缩比
    pub fn compression_ratio(&self) -> f64 {
        if self.original_size() == 0 {
            return 1.0;
        }
        self.original_size() as f64 / self.compressed_size() as f64
    }

    /// 迭代器：顺序解压所有 ID
    pub fn iter(&self) -> CompressedIdIter<'_> {
        CompressedIdIter {
            list: self,
            pos: 0,
            current: self.base,
        }
    }

    /// 前缀和缓存，加速随机访问
    ///
    /// 在 HNSW 搜索场景中，邻居列表会被反复访问，
    /// 预计算前缀和可将 get() 从 O(n) 降为 O(1)
    pub fn build_prefix_sum(&self) -> Option<PrefixSumIndex> {
        if self.len == 0 || self.bits_per_id == 0 {
            return None;
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);
        let mut prefix_sums = Vec::with_capacity(self.len as usize);
        let mut sum = 0u64;
        for delta in &deltas {
            sum += delta;
            prefix_sums.push(sum);
        }

        Some(PrefixSumIndex {
            base: self.base,
            prefix_sums,
        })
    }
}

/// 前缀和索引：加速压缩 ID 列表的随机访问
#[derive(Debug, Clone)]
pub struct PrefixSumIndex {
    base: u64,
    prefix_sums: Vec<u64>,
}

impl PrefixSumIndex {
    /// O(1) 随机访问第 index 个 ID
    pub fn get(&self, index: usize) -> Option<u64> {
        self.prefix_sums.get(index).map(|&ps| self.base + ps)
    }

    /// 返回元素数量
    pub fn len(&self) -> usize {
        self.prefix_sums.len()
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.prefix_sums.is_empty()
    }
}

/// 压缩 ID 列表的迭代器
pub struct CompressedIdIter<'a> {
    list: &'a CompressedIdList,
    pos: usize,
    current: u64,
}

impl Iterator for CompressedIdIter<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.list.len as usize {
            return None;
        }
        if self.list.bits_per_id > 0 && self.pos > 0 {
            let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
            self.current += delta;
        }
        let val = self.current;
        self.pos += 1;
        Some(val)
    }
}

#[cfg(test)]
mod id_compression_tests {
    use super::*;

    #[test]
    fn compress_decompress_roundtrip_sorted() {
        let ids = vec![100u64, 5, 300, 42, 7];
        let c = CompressedIdList::compress(&ids);
        assert_eq!(c.decompress(), vec![5, 7, 42, 100, 300], "排序无关性：输出升序");
        assert_eq!(c.len(), 5);
        assert!(!c.is_empty());
    }

    #[test]
    fn compress_empty() {
        let c = CompressedIdList::compress(&[]);
        assert!(c.is_empty());
        assert_eq!(c.len(), 0);
        assert!(c.decompress().is_empty());
        assert!(c.get(0).is_none(), "空列表越界 None");
        assert_eq!(c.compression_ratio(), 1.0);
    }

    #[test]
    fn identical_ids_zero_bits_path() {
        // 全同 ID：max_delta=0 → bits=0 特殊路径（vec![base; n]）
        let c = CompressedIdList::compress(&[9u64, 9, 9, 9]);
        assert_eq!(c.decompress(), vec![9, 9, 9, 9]);
        assert_eq!(c.get(2), Some(9), "bits=0 路径 get");
        assert_eq!(c.get_range(1, 3), vec![9, 9], "bits=0 路径 get_range");
    }

    #[test]
    fn single_id() {
        let c = CompressedIdList::compress(&[12345u64]);
        assert_eq!(c.len(), 1);
        assert_eq!(c.get(0), Some(12345));
        assert_eq!(c.decompress(), vec![12345]);
    }

    #[test]
    fn get_oob_returns_none() {
        // 🟡-6 契约：越界 None 而非 0
        let c = CompressedIdList::compress(&[1u64, 2, 3]);
        assert_eq!(c.get(3), None);
        assert_eq!(c.get(usize::MAX), None);
    }

    #[test]
    fn get_matches_decompress_all_positions() {
        let ids: Vec<u64> = (0..50).map(|i| i * 37 + (i % 3)).collect();
        let c = CompressedIdList::compress(&ids);
        let full = c.decompress();
        for (i, expect) in full.iter().enumerate() {
            assert_eq!(c.get(i), Some(*expect), "pos {i}");
        }
    }

    #[test]
    fn get_range_semantics() {
        let ids: Vec<u64> = (0..20).map(|i| 10 + i * 5).collect();
        let c = CompressedIdList::compress(&ids);
        let full = c.decompress();
        // 中段
        assert_eq!(c.get_range(3, 8), full[3..8].to_vec());
        // end 超 len 截断
        assert_eq!(c.get_range(15, 99), full[15..].to_vec());
        // start >= end 空
        assert!(c.get_range(5, 5).is_empty());
        assert!(c.get_range(9, 3).is_empty());
    }

    #[test]
    fn iter_yields_sorted_ids() {
        let c = CompressedIdList::compress(&[8u64, 3, 100]);
        let collected: Vec<u64> = c.iter().collect();
        assert_eq!(collected, vec![3, 8, 100]);
    }

    #[test]
    fn iter_empty_short_circuits() {
        let c = CompressedIdList::compress(&[]);
        assert_eq!(c.iter().count(), 0);
    }

    #[test]
    fn prefix_sum_index_get_and_len() {
        let ids: Vec<u64> = (0..10).map(|i| 100 + i * 3).collect();
        let c = CompressedIdList::compress(&ids);
        // A31: build_prefix_sum 显式构建（bits>0 且非空）
        let ps = c.build_prefix_sum().expect("非平凡列表应有前缀和");
        assert_eq!(ps.len(), 10);
        assert!(!ps.is_empty());
        let full = c.decompress();
        for (i, expect) in full.iter().enumerate() {
            assert_eq!(ps.get(i), Some(*expect), "ps pos {i}");
        }
        assert_eq!(ps.get(10), None, "越界 None");
    }

    #[test]
    fn build_prefix_sum_none_for_trivial() {
        // 空 / 全同（bits=0）→ None
        assert!(CompressedIdList::compress(&[]).build_prefix_sum().is_none());
        assert!(CompressedIdList::compress(&[5u64, 5, 5]).build_prefix_sum().is_none());
    }

    #[test]
    fn sizes_and_ratio_sane() {
        let ids: Vec<u64> = (0..1000).map(|i| 50_000 + i).collect();
        let c = CompressedIdList::compress(&ids);
        // 紧凑 ID：压缩后应显著小于原始 8000B
        assert!(
            c.compressed_size() < c.original_size(),
            "{} vs {}",
            c.compressed_size(),
            c.original_size()
        );
        assert!(c.compression_ratio() > 1.0);
    }
}
