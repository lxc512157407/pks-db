use super::*;
impl ColumnBlock {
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

        // plan59 Task 4：VECTOR 列不产出 zone_map——向量无全序，compare_values
        // 对 (Vector,Vector) 落 type_rank 兜底（恒 Equal），min/max 会退化为
        // "首个向量值"的假统计；扫描剪枝若信它就是静默错值。对齐 plan46 嵌套帧
        // "恒 has_stats=0"先例：无统计语义的列不产统计（zone_map=None = 剪枝
        // 保守放行，方向安全）。distinct_count 有真语义（value_distinct_key 有
        // Vector 臂），但 ZoneMap 结构体三字段一体——不做半截统计。
        if matches!(self.data, TypedColumn::Vector(_)) {
            self.zone_map = None;
            return;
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
    pub(crate) fn update_min_max(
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
}
