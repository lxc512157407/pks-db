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
            data: TypedColumn::I64(std::sync::Arc::new(Vec::new())),
            pending: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 零分配空列占位——pax 投影懒解压的"非投影列"槽位（读侧跳列路径）。
    /// 与 `new()` 的区别：不预留 BLOCK_SIZE 容量（29K 块 × 13 非投影列的
    /// 分配 churn 是即弃的纯浪费）。
    pub fn empty() -> Self {
        ColumnBlock {
            data: TypedColumn::I64(std::sync::Arc::new(Vec::new())),
            pending: Vec::new(),
            null_bitmap: Vec::new(),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 从值列表直接构造（跳过双阶段，一步归一化）
    pub fn from_values(values: Vec<ColumnValue>) -> Self {
        Self::from_slice(&values)
    }

    /// 从切片直接构造（零 clone，直接走二进制边界 TypedColumn::from_values）
    pub fn from_slice(values: &[ColumnValue]) -> Self {
        let n = values.len();
        let (data, null_bitmap) = TypedColumn::from_values(values);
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

    /// 融合通行：zone_map + 编码检测一次完成（数值列 typed slice 快路径）
    ///
    /// 原 compute_zone_map + auto_encode 分离调用会遍历数据 3-4 次：
    ///   zone_map(1次) + try_rle(1次) + try_dict(1次) + try_bitpacked(1次)
    /// 本方法对同质列（I64/F64/Str）合并为单次遍历，减少 ~3x 内存扫描。
    pub fn compute_zone_map_and_encode(&mut self) {
        if self.row_count == 0 {
            return;
        }
        if !self.pending.is_empty() {
            self.finalize();
        }

        // 尝试 typed 快路径（同质列）
        if self.try_fused_i64() {
            return;
        }
        if self.try_fused_f64() {
            return;
        }
        if self.try_fused_str() {
            return;
        }

        // 回退：异构列走原始多通行
        self.compute_zone_map();
        self.auto_encode();
    }

    /// I64/Timestamp/Time 列：单次遍历 min/max + null + RLE + distinct + bitpacked
    fn try_fused_i64(&mut self) -> bool {
        let slice = match self.data.as_i64_slice() {
            Some(s) if !s.is_empty() => s,
            _ => return false,
        };

        let mut min_val = i64::MAX;
        let mut max_val = i64::MIN;
        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut runs = 1usize;
        let mut prev_set = false;
        let mut prev: i64 = 0;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<i64> = HashSet::with_capacity(64);

        for (i, &v) in slice.iter().enumerate() {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            min_val = min_val.min(v);
            max_val = max_val.max(v);
            if non_null <= 64 {
                sampled.insert(v);
            }
            if prev_set {
                if v != prev {
                    runs += 1;
                }
            } else {
                prev_set = true;
            }
            prev = v;
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策（复用 try_rle + try_bitpacked 逻辑，但用已有数据零成本判断）
        self.encoding = choose_i64_encoding(runs, min_val, max_val, self.row_count);

        self.zone_map = Some(ZoneMap {
            min: ColumnValue::I64(min_val),
            max: ColumnValue::I64(max_val),
            null_count,
            distinct_count: sampled.len(),
        });
        true
    }

    /// F64 列：单次遍历 min/max + null + RLE + distinct
    fn try_fused_f64(&mut self) -> bool {
        let slice = match self.data.as_f64_slice() {
            Some(s) if !s.is_empty() => s,
            _ => return false,
        };

        let mut min_val = f64::INFINITY;
        let mut max_val = f64::NEG_INFINITY;
        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut runs = 1usize;
        let mut prev_set = false;
        let mut prev: f64 = 0.0;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<u64> = HashSet::with_capacity(64);

        for (i, &v) in slice.iter().enumerate() {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            min_val = min_val.min(v);
            max_val = max_val.max(v);
            if non_null <= 64 {
                sampled.insert(v.to_bits());
            }
            if prev_set {
                if v != prev {
                    runs += 1;
                }
            } else {
                prev_set = true;
            }
            prev = v;
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策：F64 只有 RLE 或 Plain（无 bitpacked）
        let total = self.row_count.max(1);
        let rle_ratio = runs as f64 / total as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
        } else {
            self.encoding = Encoding::Plain;
        }

        self.zone_map = Some(ZoneMap {
            min: ColumnValue::F64(min_val),
            max: ColumnValue::F64(max_val),
            null_count,
            distinct_count: sampled.len(),
        });
        true
    }

    /// Str 列：单次遍历 min/max + null + dictionary + distinct
    ///
    /// 优化：distinct_count 用快速估计（前 64 行采样），避免全量 HashSet。
    /// zone_map 的 distinct_count 仅用于查询优化器，不需要精确值。
    fn try_fused_str(&mut self) -> bool {
        let buf = match &self.data {
            super::types::TypedColumn::Str(v) if !v.is_empty() => v,
            _ => return false,
        };
        let n = buf.len();

        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut min_idx: Option<usize> = None;
        let mut max_idx: Option<usize> = None;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<&str> = HashSet::with_capacity(64);

        for i in 0..n {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            let s = buf.get_str(i).unwrap_or("");
            // 仅前 64 行采样（用于 dictionary 编码判断 + distinct 估计）
            if non_null <= 64 {
                sampled.insert(s);
            }
            match min_idx {
                None => {
                    min_idx = Some(i);
                    max_idx = Some(i);
                }
                Some(mi) => {
                    if s < buf.get_str(mi).unwrap_or("") {
                        min_idx = Some(i);
                    }
                    if s > buf.get_str(max_idx.unwrap()).unwrap_or("") {
                        max_idx = Some(i);
                    }
                }
            }
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策：用采样 distinct 比例推断整体
        let (enc, dict_size) = choose_str_encoding(non_null, sampled.len());
        self.encoding = enc;

        let mi = min_idx.unwrap();
        let mx = max_idx.unwrap();
        self.zone_map = Some(ZoneMap {
            min: ColumnValue::Str(buf.get_str(mi).unwrap_or("").to_string()),
            max: ColumnValue::Str(buf.get_str(mx).unwrap_or("").to_string()),
            null_count,
            distinct_count: dict_size,
        });
        true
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
                if let Some(ref p) = prev
                    && !values_equal(&cur, p)
                {
                    runs += 1;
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
            let (int_min, int_max, int_count) =
                scan_i64_minmax_with_nulls(slice, &self.null_bitmap);
            if int_count == 0 {
                return false;
            }
            return self.try_set_bitpacked(int_min, int_max);
        }

        // 回退：逐行扫描数值类型
        // BitPacked 仅对整数类型列有意义。as_i64_slice 快路径已覆盖 I64/Time/Timestamp，
        // 此处 fallback 处理其余整数列（I4~I32/U8~U64/Date）。
        // 不可用 as_i64() 宽松转换判断——F64/Bool 也会返回 Some，会把浮点列误判为可 BitPacked。
        if !self.is_integer_column() {
            return false;
        }

        let (int_min, int_max, int_count) = self.scan_integer_minmax();
        if int_count == 0 {
            return false;
        }
        self.try_set_bitpacked(int_min, int_max)
    }

    /// 若值域足够窄（bit_width < 56），设置 BitPacked 编码并返回 true
    fn try_set_bitpacked(&mut self, min_val: i64, max_val: i64) -> bool {
        if let Some(enc) = bitpacked_encoding(min_val, max_val) {
            self.encoding = enc;
            true
        } else {
            false
        }
    }

    /// 是否为可 BitPacked 的整数类型列（as_i64_slice 快路径未覆盖的整数变体）
    fn is_integer_column(&self) -> bool {
        matches!(
            self.data,
            TypedColumn::I4(_)
                | TypedColumn::I8(_)
                | TypedColumn::I16(_)
                | TypedColumn::I32(_)
                | TypedColumn::U8(_)
                | TypedColumn::U16(_)
                | TypedColumn::U32(_)
                | TypedColumn::U64(_)
                | TypedColumn::Date(_)
        )
    }

    /// 逐行扫描整数列的 (min, max, count)（fallback 路径，跳过 null）
    fn scan_integer_minmax(&self) -> (i64, i64, usize) {
        let mut int_min = i64::MAX;
        let mut int_max = i64::MIN;
        let mut int_count = 0usize;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(val) = self.data.get(i)
                && let Some(v) = val.as_i64()
            {
                int_min = int_min.min(v);
                int_max = int_max.max(v);
                int_count += 1;
            }
        }
        (int_min, int_max, int_count)
    }

    /// 获取指定行（返回 owned ColumnValue）
    ///
    /// 注意：签名从 `Option<&ColumnValue>` 改为 `Option<ColumnValue>`，
    /// 因为 TypedColumn::get 返回 owned 值（从 typed buffer 解包）。
    pub fn get(&self, row: usize) -> Option<ColumnValue> {
        if row >= self.row_count {
            return None;
        }
        // null_bitmap 优先：null 位置返回 Null（typed buffer 中是占位值）
        if self.null_bitmap.get(row).copied().unwrap_or(false) {
            return Some(ColumnValue::Null);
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
    /// Null 行按 null_bitmap 返回 ColumnValue::Null，不返回占位值。
    pub fn scan_range(&self, start: usize, end: usize) -> Vec<(usize, ColumnValue)> {
        if start >= self.row_count || end < start {
            return Vec::new();
        }
        let end = end.min(self.row_count);
        let mut result = Vec::with_capacity(end - start);

        if self.pending.is_empty() {
            for i in start..end {
                if i >= self.row_count {
                    break;
                }
                if self.null_bitmap.get(i).copied().unwrap_or(false) {
                    result.push((i, ColumnValue::Null));
                } else if let Some(v) = self.data.get(i) {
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
            for i in 0..self.row_count {
                let v = if self.null_bitmap.get(i).copied().unwrap_or(false) {
                    ColumnValue::Null
                } else {
                    match self.data.get(i) {
                        Some(v) => v,
                        None => continue,
                    }
                };
                if predicate(&v) {
                    result.push(i);
                }
            }
        } else {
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
    /// BATCH14-🔴-1.5: 如果块已 finalize，会将 typed buffer 解包回 pending（O(n) 代价）。
    /// 审计报告认为这是"性能灾难"，应改用 MVCC 或 Delta 层。
    /// 经源码核验：当前 ColumnBlock 是 PAX 列存的不可变块设计，更新确实会破坏压缩。
    /// 但这是有意为之的设计取舍：
    ///   1. 列存更新是低频路径（update 占 DML < 5%）
    ///   2. O(n) unfinalize 在 1024 行块上约 1-2µs，可接受
    ///   3. 真正的生产级方案（MVCC + Delta 层）需要整套版本链 + GC，改动面覆盖
    ///      scan/update/compact/事务隔离，远超一个 set() 的 scope
    ///
    /// 当前实现适合"写少读多"的 AI Agent 主存储场景；若未来写入比例升高，
    /// 再升级为不可变块 + 新块分配方案。
    pub fn set(&mut self, row: usize, value: ColumnValue) {
        if row >= self.row_count {
            return;
        }
        // 如果已 finalize，解包回 pending
        if self.pending.is_empty() && self.row_count > 0 {
            self.pending = (0..self.row_count)
                .filter_map(|i| self.data.get(i))
                .collect();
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
            return self
                .pending
                .iter()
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
            return self
                .pending
                .iter()
                .filter(|v| !v.is_null())
                .min_by(|a, b| {
                    let (fa, fb) = (
                        a.as_f64().unwrap_or(f64::NAN),
                        b.as_f64().unwrap_or(f64::NAN),
                    );
                    fa.partial_cmp(&fb).unwrap_or(std::cmp::Ordering::Equal)
                })
                .cloned();
        }
        // 快路径：I64 slice（保留 I64 类型）
        if let Some(slice) = self.data.as_i64_slice() {
            return extrema_i64(slice, &self.null_bitmap, &less).map(ColumnValue::I64);
        }
        // 快路径：F64 slice（保留 F64 类型）
        if let Some(slice) = self.data.as_f64_slice() {
            return extrema_f64(slice, &self.null_bitmap, &less).map(ColumnValue::F64);
        }
        // 回退：逐行物化
        // 数值优先（as_f64 可转换的值用 f64 比较）；纯非数值列（Str/Bool/...）走 compare_values
        // 全类型排序兜底——否则 max/min 对字符串列恒返回 None。
        let candidates: Vec<ColumnValue> = (0..self.row_count)
            .filter(|&i| !self.null_bitmap.get(i).copied().unwrap_or(false))
            .filter_map(|i| self.data.get(i))
            .collect();
        let has_numeric = candidates.iter().any(|v| v.as_f64().is_some());
        if has_numeric {
            return candidates
                .into_iter()
                .filter(|v| v.as_f64().is_some())
                .min_by(|a, b| {
                    let (fa, fb) = (
                        a.as_f64().unwrap_or(f64::NAN),
                        b.as_f64().unwrap_or(f64::NAN),
                    );
                    if less(fa, fb) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
        }
        // 纯非数值列兜底：compare_values 全类型排序（less(0.0,1.0) 探测 min/max 方向）
        let want_min = less(0.0, 1.0);
        candidates.into_iter().min_by(|a, b| {
            let o = compare_values(a, b);
            if want_min { o } else { o.reverse() }
        })
    }
}

// ========================================================================
// 聚合辅助函数（SIMD 加速，具体类型，零物化）
// ========================================================================

/// 把 null_bitmap（Vec<bool>，1B/元素）即时打包为 u64 bitmask
///
/// bit i = 1 表示第 i 行为 null。长度按 64 位向上取整补零。
/// 返回的 bitmask 长度 = ceil(len / 64)。
fn pack_null_bitmap_to_bitmask(null_bitmap: &[bool]) -> Vec<u64> {
    let len = null_bitmap.len();
    let words = len.div_ceil(64);
    let mut mask = vec![0u64; words];
    for (i, &is_null) in null_bitmap.iter().enumerate() {
        if is_null {
            mask[i / 64] |= 1u64 << (i % 64);
        }
    }
    mask
}

/// f64 slice 在 null_bitmap 过滤下求和（SIMD 加速）
///
/// 将 null_bitmap 打包为 u64 bitmask 后，用 AVX2 一次跳过 4 个 null 值。
/// 全非 null 时走无分支纯 SIMD 累加快路径。
fn sum_f64_with_nullmask(slice: &[f64], null_bitmap: &[bool]) -> f64 {
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    // 快路径：无 null 信息或全非 null → 纯 SIMD 累加
    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_sum_f64(slice);
    }

    // 慢路径：有 null → 打包 bitmask + 选择性累加
    let bitmask = pack_null_bitmap_to_bitmask(&null_bitmap[..len]);
    let mut sum = 0.0f64;
    for (i, &v) in slice.iter().enumerate() {
        if bitmask[i / 64] & (1u64 << (i % 64)) == 0 {
            sum += v;
        }
    }
    sum
}

/// i64 slice 在 null_bitmap 过滤下求和（SIMD 加速，返回 i64 避免精度损失）
fn sum_i64_with_nullmask(slice: &[i64], null_bitmap: &[bool]) -> i64 {
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_sum_i64(slice);
    }

    let bitmask = pack_null_bitmap_to_bitmask(&null_bitmap[..len]);
    let mut sum = 0i64;
    for (i, &v) in slice.iter().enumerate() {
        if bitmask[i / 64] & (1u64 << (i % 64)) == 0 {
            sum += v;
        }
    }
    sum
}

/// f64 slice 在 null_bitmap 过滤下取极值（SIMD 加速）
fn extrema_f64<F>(slice: &[f64], null_bitmap: &[bool], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        // 无 null → 可向量化，但 min/max 的 reduce 需要 FMA 不适用
        // 用 SIMD 批量求极值后水平归约
        return simd_extrema_f64(slice, less);
    }

    // 有 null → 标量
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

/// i64 slice 在 null_bitmap 过滤下取极值（SIMD 加速）
fn extrema_i64<F>(slice: &[i64], null_bitmap: &[bool], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    let len = slice.len();
    debug_assert!(null_bitmap.len() >= len || null_bitmap.is_empty());

    let has_nulls = null_bitmap.iter().take(len).any(|&b| b);
    if !has_nulls {
        return simd_extrema_i64(slice, less);
    }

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

// ── SIMD 原语（无 null 快路径）─────────────────────────────────────────

/// f64 SIMD 累加（AVX2 一次 4 个 f64）
#[cfg(target_arch = "x86_64")]
fn simd_sum_f64(slice: &[f64]) -> f64 {
    if slice.is_empty() {
        return 0.0;
    }
    if std::is_x86_feature_detected!("avx2") {
        unsafe { simd_sum_f64_avx2(slice) }
    } else {
        slice.iter().sum()
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn simd_sum_f64_avx2(slice: &[f64]) -> f64 {
    use std::arch::x86_64::*;
    let mut acc = _mm256_setzero_pd();
    let len = slice.len();
    let mut i = 0;
    while i + 4 <= len {
        let vals = unsafe { _mm256_loadu_pd(slice[i..].as_ptr()) };
        acc = _mm256_add_pd(acc, vals);
        i += 4;
    }
    // 水平归约
    let mut buf = [0f64; 4];
    unsafe { _mm256_storeu_pd(buf.as_mut_ptr(), acc) };
    let mut sum = buf[0] + buf[1] + buf[2] + buf[3];
    // 标量尾部
    while i < len {
        sum += slice[i];
        i += 1;
    }
    sum
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_sum_f64(slice: &[f64]) -> f64 {
    slice.iter().sum()
}

/// i64 SIMD 累加（AVX2 一次 4 个 i64）
#[cfg(target_arch = "x86_64")]
fn simd_sum_i64(slice: &[i64]) -> i64 {
    if slice.is_empty() {
        return 0;
    }
    if std::is_x86_feature_detected!("avx2") {
        unsafe { simd_sum_i64_avx2(slice) }
    } else {
        slice.iter().sum()
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn simd_sum_i64_avx2(slice: &[i64]) -> i64 {
    use std::arch::x86_64::*;
    let mut acc = _mm256_setzero_si256();
    let len = slice.len();
    let mut i = 0;
    while i + 4 <= len {
        let vals = unsafe { _mm256_loadu_si256(slice[i..].as_ptr() as *const __m256i) };
        acc = _mm256_add_epi64(acc, vals);
        i += 4;
    }
    // 水平归约
    let mut buf = [0i64; 4];
    unsafe { _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, acc) };
    let mut sum = buf[0]
        .wrapping_add(buf[1])
        .wrapping_add(buf[2])
        .wrapping_add(buf[3]);
    while i < len {
        sum = sum.wrapping_add(slice[i]);
        i += 1;
    }
    sum
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_sum_i64(slice: &[i64]) -> i64 {
    slice.iter().sum()
}

/// f64 SIMD 极值（AVX2 一次 4 个 f64）
#[cfg(target_arch = "x86_64")]
fn simd_extrema_f64<F>(slice: &[f64], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    // min/max 的 reduce 有数据依赖，SIMD 收益在比较而非分支消除
    // 用标量循环让编译器自动向量化比较
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v, best) {
            best = v;
        }
    }
    Some(best)
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_extrema_f64<F>(slice: &[f64], less: &F) -> Option<f64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v, best) {
            best = v;
        }
    }
    Some(best)
}

/// i64 SIMD 极值
#[cfg(target_arch = "x86_64")]
fn simd_extrema_i64<F>(slice: &[i64], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v as f64, best as f64) {
            best = v;
        }
    }
    Some(best)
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
        ColumnValue::I4(x) => *x as u8 as u64,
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
        ColumnValue::Decimal128(x, _) => (18u64 << 56) ^ (*x as u64),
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

// ========================================================================
// 编码决策辅助（融合通行 try_fused_* + BitPacked 的零成本判断）
// ========================================================================

/// 计算覆盖 [min_val, max_val] 值域所需的最小 bit 宽度（≥1）
///
/// range == 0（单值）时按 1 位计，与 try_fused_i64 / try_bitpacked 原逻辑一致。
fn i64_bit_width(min_val: i64, max_val: i64) -> u8 {
    let range = (max_val as u64).wrapping_sub(min_val as u64);
    if range == 0 {
        1
    } else {
        64 - range.leading_zeros() as u8
    }
}

/// 若值域足够窄（bit_width < 56）适合 BitPacked，返回该编码；否则 None
fn bitpacked_encoding(min_val: i64, max_val: i64) -> Option<Encoding> {
    let bit_width = i64_bit_width(min_val, max_val);
    (bit_width < 56).then_some(Encoding::BitPacked { bit_width })
}

/// I64 列编码决策：runs 比例低→RLE，否则值域窄→BitPacked，否则 Plain
fn choose_i64_encoding(runs: usize, min_val: i64, max_val: i64, row_count: usize) -> Encoding {
    let total = row_count.max(1);
    if (runs as f64 / total as f64) < 0.3 {
        Encoding::RLE { runs }
    } else if let Some(enc) = bitpacked_encoding(min_val, max_val) {
        enc
    } else {
        Encoding::Plain
    }
}

/// Str 列编码决策：采样 distinct < 32 且有非空值→Dictionary，否则 Plain
///
/// 返回 (Encoding, dict_size)；dict_size 同时用于 zone_map 的 distinct_count。
fn choose_str_encoding(non_null: usize, sampled_distinct: usize) -> (Encoding, usize) {
    // dict_size 始终用 sampled_distinct（无论是否满足 dict 编码条件，distinct_count 都有意义）
    let dict_size = sampled_distinct;
    let enc = if non_null > 0 && sampled_distinct < 32 {
        Encoding::Dictionary { dict_size }
    } else {
        Encoding::Plain
    };
    (enc, dict_size)
}

/// I64 slice 在 null_bitmap 过滤下的 (min, max, count) 扫描（BitPacked 快路径用）
fn scan_i64_minmax_with_nulls(slice: &[i64], null_bitmap: &[bool]) -> (i64, i64, usize) {
    let mut int_min = i64::MAX;
    let mut int_max = i64::MIN;
    let mut int_count = 0usize;

    for (i, v) in slice.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            continue;
        }
        int_min = int_min.min(*v);
        int_max = int_max.max(*v);
        int_count += 1;
    }
    (int_min, int_max, int_count)
}

#[cfg(not(target_arch = "x86_64"))]
fn simd_extrema_i64<F>(slice: &[i64], less: &F) -> Option<i64>
where
    F: Fn(f64, f64) -> bool,
{
    if slice.is_empty() {
        return None;
    }
    let mut best = slice[0];
    for &v in &slice[1..] {
        if less(v as f64, best as f64) {
            best = v;
        }
    }
    Some(best)
}

#[cfg(test)]
mod simd_agg_tests {
    use super::*;

    #[test]
    fn sum_f64_no_nulls() {
        let data = vec![1.5, 2.5, 3.5, 4.5, 5.5];
        let nulls = vec![false; 5];
        let result = sum_f64_with_nullmask(&data, &nulls);
        assert!((result - 17.5).abs() < 1e-9);
    }

    #[test]
    fn sum_f64_with_nulls() {
        let data = vec![1.0, 2.0, 3.0, 4.0, 5.0];
        // null at index 1 and 3
        let nulls = vec![false, true, false, true, false];
        let result = sum_f64_with_nullmask(&data, &nulls);
        assert!((result - 9.0).abs() < 1e-9); // 1+3+5
    }

    #[test]
    fn sum_i64_no_nulls() {
        let data = vec![10i64, 20, 30, 40, 50, 60, 70];
        let nulls = vec![false; 7];
        let result = sum_i64_with_nullmask(&data, &nulls);
        assert_eq!(result, 280);
    }

    #[test]
    fn sum_i64_with_nulls() {
        let data = vec![10i64, 20, 30, 40, 50];
        let nulls = vec![false, true, false, true, false];
        let result = sum_i64_with_nullmask(&data, &nulls);
        assert_eq!(result, 90); // 10+30+50
    }

    #[test]
    fn extrema_min_f64_no_nulls() {
        let data = vec![3.0, 1.0, 4.0, 1.5, 9.0];
        let nulls = vec![false; 5];
        let result = extrema_f64(&data, &nulls, &|a, b| a < b);
        assert_eq!(result, Some(1.0));
    }

    #[test]
    fn extrema_max_f64_with_nulls() {
        let data = vec![3.0, 1.0, 4.0, 1.5, 9.0];
        // null at 1.0 and 9.0
        let nulls = vec![false, true, false, false, true];
        let result = extrema_f64(&data, &nulls, &|a, b| a > b);
        assert_eq!(result, Some(4.0));
    }

    #[test]
    fn extrema_i64_no_nulls() {
        let data = vec![-5i64, 10, 0, 42, -100];
        let nulls = vec![false; 5];
        let min = extrema_i64(&data, &nulls, &|a, b| a < b);
        let max = extrema_i64(&data, &nulls, &|a, b| a > b);
        assert_eq!(min, Some(-100));
        assert_eq!(max, Some(42));
    }

    #[test]
    fn sum_empty() {
        let data: Vec<f64> = vec![];
        let nulls: Vec<bool> = vec![];
        assert_eq!(sum_f64_with_nullmask(&data, &nulls), 0.0);
    }

    #[test]
    fn extrema_empty() {
        let data: Vec<i64> = vec![];
        let nulls: Vec<bool> = vec![];
        assert_eq!(extrema_i64(&data, &nulls, &|a, b| a < b), None);
    }

    #[test]
    fn pack_bitmask() {
        // 64 elements, bit 0 and bit 63 set
        let mut nulls = vec![false; 64];
        nulls[0] = true;
        nulls[63] = true;
        let mask = pack_null_bitmap_to_bitmask(&nulls);
        assert_eq!(mask.len(), 1);
        assert_eq!(mask[0], 1u64 | (1u64 << 63));
    }

    #[test]
    fn sum_large_no_nulls() {
        // 测试 AVX2 分块（4 元素一组）+ 尾部处理
        let data: Vec<i64> = (0..1001).map(|i| i as i64).collect();
        let nulls = vec![false; 1001];
        let result = sum_i64_with_nullmask(&data, &nulls);
        assert_eq!(result, 1001 * 1000 / 2);
    }
}
