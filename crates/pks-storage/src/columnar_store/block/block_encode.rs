use super::*;
impl ColumnBlock {
    /// I64/Timestamp/Time 列：单次遍历 min/max + null + RLE + distinct + bitpacked
    pub(crate) fn try_fused_i64(&mut self) -> bool {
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
    pub(crate) fn try_fused_f64(&mut self) -> bool {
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
    pub(crate) fn try_fused_str(&mut self) -> bool {
        let buf = match &self.data {
            crate::columnar_store::types::TypedColumn::Str(v) if !v.is_empty() => v,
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
                    if let Some(mxi) = max_idx {
                        if s > buf.get_str(mxi).unwrap_or("") {
                            max_idx = Some(i);
                        }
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

        // non_null > 0 时 min_idx/max_idx 必为 Some（前面已 early return）
        let Some(mi) = min_idx else { return false; };
        let Some(mx) = max_idx else { return false; };
        self.zone_map = Some(ZoneMap {
            min: ColumnValue::Str(buf.get_str(mi).unwrap_or("").to_string()),
            max: ColumnValue::Str(buf.get_str(mx).unwrap_or("").to_string()),
            null_count,
            distinct_count: dict_size,
        });
        true
    }

    /// 尝试 RLE 编码（连续相同值多）
    pub(crate) fn try_rle_encoding(&mut self) -> bool {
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
    pub(crate) fn try_dictionary_encoding(&mut self) -> bool {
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
    pub(crate) fn try_bitpacked_encoding(&mut self) -> bool {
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
    pub(crate) fn try_set_bitpacked(&mut self, min_val: i64, max_val: i64) -> bool {
        if let Some(enc) = bitpacked_encoding(min_val, max_val) {
            self.encoding = enc;
            true
        } else {
            false
        }
    }

    /// 是否为可 BitPacked 的整数类型列（as_i64_slice 快路径未覆盖的整数变体）
    pub(crate) fn is_integer_column(&self) -> bool {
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
    pub(crate) fn scan_integer_minmax(&self) -> (i64, i64, usize) {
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
}
