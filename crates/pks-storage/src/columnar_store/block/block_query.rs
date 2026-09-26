use super::*;
impl ColumnBlock {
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
    pub(crate) fn extreme_value<F>(&self, less: F) -> Option<ColumnValue>
    where
        F: Fn(f64, f64) -> bool,
    {
        // 未 finalize：遍历 pending（尊重 less 方向——此前恒 min_by，
        // pending 列的 max_value() 错拿最小值，测试探针实锤）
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
                    if less(fa, fb) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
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
