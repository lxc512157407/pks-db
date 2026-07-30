//! 列块 (Column Block) — 固定行数的列数据存储单元
//!
//! 双阶段写入模型：
//! 1. push 阶段：值缓冲到 `pending: Vec<ColumnValue>`
//! 2. finalize 阶段：`TypedColumn::from_values(pending)` 归一化为连续 typed buffer
//!
//! finalize 后的块支持 SIMD 直接 load（as_i64_slice / as_f64_slice 等），
//! zone_map / encoding 计算在 typed buffer 上高效完成。

use std::collections::HashSet;

use super::types::{ColumnValue, Encoding, TypedColumn, compare_values, values_equal};
use super::zone_map::ZoneMap;

/// 默认块行数
pub const BLOCK_SIZE: usize = 1024;

/// 列块 — 固定行数的列数据存储单元
///
/// 双阶段生命周期：
/// - **Building**（push 中）：`pending` 非空，`data` 为 I64 空列占位
/// - **Finalized**（finalize 后）：`data` 为归一化的 TypedColumn，`pending` 已清空
#[derive(Clone)]
pub struct ColumnBlock {
    /// 归一化后的 typed buffer（finalize 后可用）
    pub data: TypedColumn,
    /// 写入缓冲（finalize 前使用，finalize 后清空）
    pub pending: Vec<ColumnValue>,
    /// Null 位图（push 时维护，finalize 后保留）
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
            data: TypedColumn::I64(Vec::new()),
            pending: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 从值列表直接构造（跳过双阶段，一步归一化）
    pub fn from_values(values: Vec<ColumnValue>) -> Self {
        let n = values.len();
        let (data, null_bitmap) = TypedColumn::from_values(&values);
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap,
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: n,
        }
    }

    /// 追加一行（Building 阶段）
    pub fn push(&mut self, value: ColumnValue) {
        let is_null = value.is_null();
        self.pending.push(value);
        self.null_bitmap.push(is_null);
        self.row_count += 1;
    }

    /// 归一化：将 pending 缓冲转换为 TypedColumn（Building → Finalized）
    ///
    /// 幂等：多次调用安全（pending 为空时跳过）。
    pub fn finalize(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let (typed, nulls) = TypedColumn::from_values(&self.pending);
        self.data = typed;
        // null_bitmap 在 push 时已维护，优先使用；fallback 到 from_values 结果
        if self.null_bitmap.is_empty() {
            self.null_bitmap = nulls;
        }
        self.pending.clear();
        self.pending.shrink_to_fit();
    }

    /// 是否已满
    pub fn is_full(&self) -> bool {
        self.row_count >= BLOCK_SIZE
    }

    /// 是否已完成归一化（pending 为空且 data 非空）
    pub fn is_finalized(&self) -> bool {
        self.pending.is_empty() && self.row_count > 0
    }

    /// 计算 Zone Map（在 TypedColumn 上高效计算）
    ///
    /// 自动调用 finalize() 确保 data 为 typed buffer。
    pub fn compute_zone_map(&mut self) {
        if self.row_count == 0 {
            return;
        }
        // 确保已 finalize
        if !self.pending.is_empty() {
            self.finalize();
        }

        let mut null_count = 0usize;
        let mut min_val: Option<ColumnValue> = None;
        let mut max_val: Option<ColumnValue> = None;
        let mut distinct: HashSet<u64> = HashSet::with_capacity(self.row_count);

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            if let Some(val) = self.data.get(i) {
                distinct.insert(value_distinct_key(&val));
                Self::update_min_max(&val, &mut min_val, &mut max_val);
            }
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
        if self.row_count == 0 {
            return;
        }
        if !self.pending.is_empty() {
            self.finalize();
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
        let mut runs = 1usize;
        let mut prev: Option<ColumnValue> = None;
        let mut first_non_null_set = false;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(cur) = self.data.get(i) {
                if !first_non_null_set {
                    prev = Some(cur);
                    first_non_null_set = true;
                    continue;
                }
                if let Some(ref p) = prev {
                    if !values_equal(&cur, p) {
                        runs += 1;
                    }
                }
                prev = Some(cur);
            }
        }

        let total = self.row_count.max(1);
        let rle_ratio = runs as f64 / total as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
            true
        } else {
            false
        }
    }

    /// 尝试 Dictionary 编码（字符串去重率高）
    fn try_dictionary_encoding(&mut self) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut string_count = 0usize;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(ColumnValue::Str(s)) = self.data.get(i) {
                string_count += 1;
                seen.insert(s);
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
        // 优先用 as_i64_slice 快速路径
        if let Some(slice) = self.data.as_i64_slice() {
            let mut int_min = i64::MAX;
            let mut int_max = i64::MIN;
            let mut int_count = 0usize;

            for (i, v) in slice.iter().enumerate() {
                if self.null_bitmap.get(i).copied().unwrap_or(false) {
                    continue;
                }
                int_min = int_min.min(*v);
                int_max = int_max.max(*v);
                int_count += 1;
            }

            if int_count > 0 {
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
            return false;
        }

        // 回退：逐行扫描数值类型
        let mut int_min = i64::MAX;
        let mut int_max = i64::MIN;
        let mut int_count = 0usize;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(val) = self.data.get(i) {
                if let Some(v) = val.as_i64() {
                    int_min = int_min.min(v);
                    int_max = int_max.max(v);
                    int_count += 1;
                }
            }
        }

        if int_count > 0 {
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

    /// 获取指定行（返回 owned ColumnValue）
    ///
    /// 注意：签名从 `Option<&ColumnValue>` 改为 `Option<ColumnValue>`，
    /// 因为 TypedColumn::get 返回 owned 值（从 typed buffer 解包）。
    pub fn get(&self, row: usize) -> Option<ColumnValue> {
        if row >= self.row_count {
            return None;
        }
        // finalize 后从 data 读
        if self.pending.is_empty() {
            return self.data.get(row);
        }
        // 未 finalize 时从 pending 读
        self.pending.get(row).cloned()
    }

    /// 向量化扫描：批量获取指定行范围
    ///
    /// 返回 owned ColumnValue（从 typed buffer 解包）。
    pub fn scan_range(&self, start: usize, end: usize) -> Vec<(usize, ColumnValue)> {
        if start >= self.row_count || end < start {
            return Vec::new();
        }
        let end = end.min(self.row_count);
        let mut result = Vec::with_capacity(end - start);

        if self.pending.is_empty() {
            for i in start..end {
                if let Some(v) = self.data.get(i) {
                    result.push((i, v));
                }
            }
        } else {
            for i in start..end {
                if let Some(v) = self.pending.get(i) {
                    result.push((i, v.clone()));
                }
            }
        }
        result
    }

    /// 向量化过滤：返回满足谓词的行号
    pub fn filter<F>(&self, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        let mut result = Vec::new();

        if self.pending.is_empty() {
            // finalize 后：从 typed buffer 逐行解包
            for i in 0..self.row_count {
                if let Some(v) = self.data.get(i) {
                    if predicate(&v) {
                        result.push(i);
                    }
                }
            }
        } else {
            // 未 finalize：直接遍历 pending
            for (i, v) in self.pending.iter().enumerate() {
                if predicate(v) {
                    result.push(i);
                }
            }
        }
        result
    }

    /// 原地更新指定行的值
    ///
    /// 如果块已 finalize，会将 typed buffer 解包回 pending（O(n) 代价）。
    /// update 是低频操作，这个代价可接受。
    pub fn set(&mut self, row: usize, value: ColumnValue) {
        if row >= self.row_count {
            return;
        }
        // 如果已 finalize，解包回 pending
        if self.pending.is_empty() && self.row_count > 0 {
            self.pending = (0..self.row_count).filter_map(|i| self.data.get(i)).collect();
        }
        if row < self.pending.len() {
            self.pending[row] = value.clone();
        }
        if row < self.null_bitmap.len() {
            self.null_bitmap[row] = value.is_null();
        }
        // zone_map 失效，需重新计算
        self.zone_map = None;
    }

    // ========================================================================
    // 聚合快路径（直接在 TypedColumn slice 上操作，零物化）
    // ========================================================================

    /// 非空值数量（直接用 null_bitmap，零值物化）
    pub fn count_non_null(&self) -> usize {
        self.null_bitmap.iter().filter(|&&n| !n).count()
    }

    /// 数值列求和（快路径：I64/F64 slice 直接迭代）
    ///
    /// 返回 f64 统一表示。非数值列返回 0.0。
    pub fn sum_numeric(&self) -> f64 {
        // 未 finalize：直接遍历 pending
        if !self.pending.is_empty() {
            return self.pending.iter()
                .filter(|v| !v.is_null())
                .filter_map(|v| v.as_f64())
                .sum();
        }
        // 快路径：F64 slice
        if let Some(slice) = self.data.as_f64_slice() {
            return sum_f64_with_nullmask(slice, &self.null_bitmap);
        }
        // 快路径：I64 slice
        if let Some(slice) = self.data.as_i64_slice() {
            return sum_i64_with_nullmask(slice, &self.null_bitmap) as f64;
        }
        // 回退：逐行物化
        (0..self.row_count)
            .filter(|&i| !self.null_bitmap.get(i).copied().unwrap_or(false))
            .filter_map(|i| self.data.get(i).and_then(|v| v.as_f64()))
            .sum()
    }

    /// 最小值（快路径：I64/F64 slice 直接迭代，保留原类型）
    pub fn min_value(&self) -> Option<ColumnValue> {
        self.extreme_value(|a, b| a < b)
    }

    /// 最大值（快路径：I64/F64 slice 直接迭代，保留原类型）
    pub fn max_value(&self) -> Option<ColumnValue> {
        self.extreme_value(|a, b| a > b)
    }

    /// 通用极值提取（内部共用）
    fn extreme_value<F>(&self, less: F) -> Option<ColumnValue>
    where
        F: Fn(f64, f64) -> bool,
    {
        // 未 finalize：遍历 pending
        if !self.pending.is_empty() {
            return self.pending.iter()
                .filter(|v| !v.is_null())
                .min_by(|a, b| {
                    let (fa, fb) = (a.as_f64().unwrap_or(f64::NAN), b.as_f64().unwrap_or(f64::NAN));
                    fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .cloned();
        }
        // 快路径：I64 slice（保留 I64 类型）
        if let Some(slice) = self.data.as_i64_slice() {
            return extrema_i64(slice, &self.null_bitmap, &less)
                .map(ColumnValue::I64);
        }
        // 快路径：F64 slice（保留 F64 类型）
        if let Some(slice) = self.data.as_f64_slice() {
            return extrema_f64(slice, &self.null_bitmap, &less)
                .map(ColumnValue::F64);
        }
        // 回退：逐行物化
        (0..self.row_count)
            .filter(|&i| !self.null_bitmap.get(i).copied().unwrap_or(false))
            .filter_map(|i| self.data.get(i))
            .filter(|v| v.as_f64().is_some())
            .min_by(|a, b| {
                let (fa, fb) = (a.as_f64().unwrap_or(f64::NAN), b.as_f64().unwrap_or(f64::NAN));
                if less(fa, fb) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Greater }
            })
    }
}

// ========================================================================
// 聚合辅助函数（具体类型，零物化）
// ========================================================================

/// f64 slice 在 null_bitmap 过滤下求和
fn sum_f64_with_nullmask(slice: &[f64], null_bitmap: &[bool]) -> f64 {
    slice.iter().enumerate()
        .filter(|(i, _)| !null_bitmap.get(*i).copied().unwrap_or(false))
        .map(|(_, &v)| v)
        .sum()
}

/// i64 slice 在 null_bitmap 过滤下求和（返回 i64 避免 f64 精度损失）
fn sum_i64_with_nullmask(slice: &[i64], null_bitmap: &[bool]) -> i64 {
    slice.iter().enumerate()
        .filter(|(i, _)| !null_bitmap.get(*i).copied().unwrap_or(false))
        .map(|(_, &v)| v)
        .sum()
}

/// f64 slice 在 null_bitmap 过滤下取极值
fn extrema_f64<F>(slice: &[f64], null_bitmap: &[bool], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    let mut best: Option<f64> = None;
    for (i, &v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        match best {
            None => best = Some(v),
            Some(b) if less(v, b) => best = Some(v),
            _ => {}
        }
    }
    best
}

/// i64 slice 在 null_bitmap 过滤下取极值
fn extrema_i64<F>(slice: &[i64], null_bitmap: &[bool], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    let mut best: Option<i64> = None;
    for (i, &v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        match best {
            None => best = Some(v),
            Some(b) if less(v as f64, b as f64) => best = Some(v),
            _ => {}
        }
    }
    best
}


// ========================================================================
// distinct key 计算（替代 format! + HashSet<String>）
// ========================================================================

/// 为 ColumnValue 生成 distinct key（用于 zone_map 的 distinct_count 统计）
///
/// 手动映射到 u64，避免 derive(Hash)（f64/f32 不实现 Hash）。
/// 不同类型的相同值（如 I64(1) 和 F64(1.0)）会得到不同 key（tag 参与）。
pub fn value_distinct_key(v: &ColumnValue) -> u64 {
    match v {
        ColumnValue::I4(x) => (0u64 << 56) | (*x as u8 as u64),
        ColumnValue::I8(x) => (1u64 << 56) | (*x as u8 as u64),
        ColumnValue::I16(x) => (2u64 << 56) | (*x as u16 as u64),
        ColumnValue::I32(x) => (3u64 << 56) | (*x as u32 as u64),
        ColumnValue::I64(x) => (4u64 << 56) ^ (*x as u64),
        ColumnValue::U8(x) => (5u64 << 56) | (*x as u64),
        ColumnValue::U16(x) => (6u64 << 56) | (*x as u64),
        ColumnValue::U32(x) => (7u64 << 56) | (*x as u64),
        ColumnValue::U64(x) => (8u64 << 56) ^ x,
        ColumnValue::F32(x) => (9u64 << 56) ^ (x.to_bits() as u64),
        ColumnValue::F64(x) => (10u64 << 56) ^ x.to_bits(),
        ColumnValue::Date(x) => (11u64 << 56) | (*x as u64),
        ColumnValue::Time(x) => (12u64 << 56) ^ (*x as u64),
        ColumnValue::Timestamp(x) => (13u64 << 56) ^ (*x as u64),
        ColumnValue::Bool(b) => (14u64 << 56) | (*b as u64),
        ColumnValue::Str(s) => {
            let mut h = 15u64 << 56;
            for b in s.bytes() {
                h = h.wrapping_mul(31).wrapping_add(b as u64);
            }
            h
        }
        ColumnValue::Bytes(b) => {
            let mut h = 16u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Json(b) => {
            let mut h = 17u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Decimal128(x) => (18u64 << 56) ^ (*x as u64),
        ColumnValue::Uuid(x) => (19u64 << 56) ^ (*x as u64),
        ColumnValue::IPv4(x) => (20u64 << 56) | (*x as u64),
        ColumnValue::IPv6(x) => (21u64 << 56) ^ (*x as u64),
        ColumnValue::MacAddr(x) => (22u64 << 56) ^ x,
        ColumnValue::Point(x, y) => (23u64 << 56) ^ x.to_bits() ^ y.to_bits().rotate_left(32),
        ColumnValue::Rect(a, b, c, d) => {
            (24u64 << 56)
                ^ a.to_bits()
                ^ b.to_bits().rotate_left(16)
                ^ c.to_bits().rotate_left(32)
                ^ d.to_bits().rotate_left(48)
        }
        ColumnValue::Xml(s) => {
            let mut h = 25u64 << 56;
            for b in s.bytes() {
                h = h.wrapping_mul(31).wrapping_add(b as u64);
            }
            h
        }
        ColumnValue::Wkb(b) => {
            let mut h = 26u64 << 56;
            for &x in b {
                h = h.wrapping_mul(31).wrapping_add(x as u64);
            }
            h
        }
        ColumnValue::Null => u64::MAX,
    }
}
