//! 列块 (Column Block) — 固定行数的列数据存储单元
//!
//! 每个块包含 null_bitmap + data + zone_map + encoding，
//! 支持自动编码选择和向量化扫描。

use std::collections::HashSet;

use super::types::{ColumnValue, Encoding, compare_values, values_equal};
use super::zone_map::ZoneMap;

/// 默认块行数
pub const BLOCK_SIZE: usize = 1024;

/// 列块 — 固定行数的列数据存储单元
#[derive(Clone)]
pub struct ColumnBlock {
    /// 数据
    pub data: Vec<ColumnValue>,
    /// Null 位图
    pub null_bitmap: Vec<bool>,
    /// Zone Map
    pub zone_map: Option<ZoneMap>,
    /// 编码类型
    pub encoding: Encoding,
    /// 行数
    pub row_count: usize,
}

impl Default for ColumnBlock {
    fn default() -> Self {
        Self::new()
    }
}

impl ColumnBlock {
    pub fn new() -> Self {
        ColumnBlock {
            data: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 追加一行
    pub fn push(&mut self, value: ColumnValue) {
        let is_null = value.is_null();
        self.null_bitmap.push(is_null);
        self.data.push(value);
        self.row_count += 1;
    }

    /// 是否已满
    pub fn is_full(&self) -> bool {
        self.row_count >= BLOCK_SIZE
    }

    /// 计算 Zone Map
    pub fn compute_zone_map(&mut self) {
        if self.data.is_empty() {
            return;
        }

        let mut null_count = 0;
        let mut min_val: Option<ColumnValue> = None;
        let mut max_val: Option<ColumnValue> = None;
        let mut distinct: HashSet<String> = HashSet::new();

        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                null_count += 1;
                continue;
            }
            distinct.insert(format!("{:?}", val));
            Self::update_min_max(val, &mut min_val, &mut max_val);
        }

        if let (Some(min), Some(max)) = (min_val, max_val) {
            self.zone_map = Some(ZoneMap {
                min,
                max,
                null_count,
                distinct_count: distinct.len(),
            });
        }
    }

    /// 更新最小/最大值
    fn update_min_max(
        val: &ColumnValue,
        min_val: &mut Option<ColumnValue>,
        max_val: &mut Option<ColumnValue>,
    ) {
        match (&mut *min_val, &mut *max_val) {
            (None, None) => {
                *min_val = Some(val.clone());
                *max_val = Some(val.clone());
            }
            (Some(min), Some(max)) => {
                if compare_values(val, min) == std::cmp::Ordering::Less {
                    *min_val = Some(val.clone());
                }
                if compare_values(val, max) == std::cmp::Ordering::Greater {
                    *max_val = Some(val.clone());
                }
            }
            _ => {}
        }
    }

    /// 自动选择最优编码
    pub fn auto_encode(&mut self) {
        if self.data.is_empty() {
            return;
        }

        if self.try_rle_encoding() {
            return;
        }
        if self.try_dictionary_encoding() {
            return;
        }
        if self.try_bitpacked_encoding() {
            return;
        }

        self.encoding = Encoding::Plain;
    }

    /// 尝试 RLE 编码（连续相同值多）
    fn try_rle_encoding(&mut self) -> bool {
        let mut runs = 1;
        for i in 1..self.data.len() {
            if self.null_bitmap[i] || self.null_bitmap[i - 1] {
                continue;
            }
            if !values_equal(&self.data[i], &self.data[i - 1]) {
                runs += 1;
            }
        }
        let rle_ratio = runs as f64 / self.data.len() as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
            true
        } else {
            false
        }
    }

    /// 尝试 Dictionary 编码（字符串去重率高）
    fn try_dictionary_encoding(&mut self) -> bool {
        let mut seen = HashSet::new();
        let mut string_count = 0;
        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                continue;
            }
            if let ColumnValue::String(s) = val {
                string_count += 1;
                seen.insert(s.as_str());
            }
        }
        if string_count > 0 && seen.len() < string_count / 2 {
            self.encoding = Encoding::Dictionary {
                dict_size: seen.len(),
            };
            true
        } else {
            false
        }
    }

    /// 尝试 Bit-Packing 编码（整数范围小）
    fn try_bitpacked_encoding(&mut self) -> bool {
        let mut int_min = i64::MAX;
        let mut int_max = i64::MIN;
        let mut int_count = 0;
        for (i, val) in self.data.iter().enumerate() {
            if self.null_bitmap[i] {
                continue;
            }
            if let ColumnValue::Int64(v) = val {
                int_min = int_min.min(*v);
                int_max = int_max.max(*v);
                int_count += 1;
            }
        }
        if int_count > 0 {
            // BugHunt-R2 FIX (BUG-11): int_max - int_min 在 int_max=i64::MAX,
            // int_min=i64::MIN 时算术溢出 panic。改用 u64 wrapping_sub 计算无符号差值。
            let range = (int_max as u64).wrapping_sub(int_min as u64);
            let bit_width = if range == 0 {
                1
            } else {
                64 - range.leading_zeros() as u8
            };
            if bit_width < 56 {
                self.encoding = Encoding::BitPacked { bit_width };
                return true;
            }
        }
        false
    }

    /// 获取指定行
    pub fn get(&self, row: usize) -> Option<&ColumnValue> {
        if row < self.data.len() {
            Some(&self.data[row])
        } else {
            None
        }
    }

    /// 向量化扫描：批量获取指定行范围
    pub fn scan_range(&self, start: usize, end: usize) -> Vec<(usize, &ColumnValue)> {
        // BugHunt-R2 FIX (BUG-10): end < start 时 data[start..end] 越界 panic
        if start >= self.data.len() || end < start {
            return Vec::new();
        }
        self.data[start..end.min(self.data.len())]
            .iter()
            .enumerate()
            .map(|(i, v)| (start + i, v))
            .collect()
    }

    /// 向量化过滤：返回满足谓词的行号
    pub fn filter<F>(&self, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        self.data
            .iter()
            .enumerate()
            .filter(|(_, v)| predicate(v))
            .map(|(i, _)| i)
            .collect()
    }
}
