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

    /// O(1) 外扩 zone_map（plan ④ 更新写放大摊薄，2026-10-07）：原地更新热路径
    /// 专用——把新值并入现有 min/max，**只放宽不收窄**，保证基于 zone_map 的
    /// 范围剪枝永不产生假阴性（不会错误跳过含目标值的块）。
    ///
    /// 为什么安全：把某值改到原 min 以下时，旧 min 仍保留（范围变宽），查询
    /// `WHERE col < 旧min` 仍不会剪掉该块；把值改到原 max 以上同理。min/max 只会
    /// 变宽或不变，绝不缩窄 → 剪枝方向永远保守（多查，不少查）。
    ///
    /// 精确 min/max 由 checkpoint/merge 时的全量 `compute_zone_map` 收敛
    /// （见 `flush_table_to_file`），此处只做廉价的增量放宽。Vector 列 zone_map=None，
    /// 直接 no-op（剪枝本就保守放行）。distinct_count/null_count 不在此更新
    /// （仅用于 advisory 优化，stale 不影响正确性）。
    pub fn widen_zone_map(&mut self, val: &ColumnValue) {
        if let Some(ref mut zm) = self.zone_map {
            let mut min = Some(zm.min.clone());
            let mut max = Some(zm.max.clone());
            Self::update_min_max(val, &mut min, &mut max);
            if let (Some(m), Some(x)) = (min, max) {
                zm.min = m;
                zm.max = x;
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// plan ④（2026-10-07）：验证 widen_zone_map 只放宽不收窄——这是把全列重扫
    /// 换成 O(1) 外扩后，范围剪枝仍不丢行的正确性基石。
    #[test]
    fn widen_zone_map_only_broadens() {
        let mut col = ColumnBlock::new();
        for v in [10i64, 50, 100] {
            col.push(ColumnValue::I64(v));
        }
        col.row_count = 3;
        col.finalize();
        col.compute_zone_map();
        assert_eq!(col.zone_map.as_ref().unwrap().min, ColumnValue::I64(10));
        assert_eq!(col.zone_map.as_ref().unwrap().max, ColumnValue::I64(100));

        // 低于原 min：min 放宽到 5，max 不变（避免把值改到 min 以下时剪枝假阴性丢行）
        col.widen_zone_map(&ColumnValue::I64(5));
        assert_eq!(col.zone_map.as_ref().unwrap().min, ColumnValue::I64(5));
        assert_eq!(col.zone_map.as_ref().unwrap().max, ColumnValue::I64(100));

        // 高于原 max：max 放宽到 200，min 不变
        col.widen_zone_map(&ColumnValue::I64(200));
        assert_eq!(col.zone_map.as_ref().unwrap().min, ColumnValue::I64(5));
        assert_eq!(col.zone_map.as_ref().unwrap().max, ColumnValue::I64(200));

        // 区间内值：min/max 均不变
        col.widen_zone_map(&ColumnValue::I64(42));
        assert_eq!(col.zone_map.as_ref().unwrap().min, ColumnValue::I64(5));
        assert_eq!(col.zone_map.as_ref().unwrap().max, ColumnValue::I64(200));
    }

    /// None zone_map（Vector 列类比）：widen 必须安全 no-op，绝不 panic 或造出假统计。
    #[test]
    fn widen_zone_map_none_is_noop() {
        let mut col = ColumnBlock::new();
        col.zone_map = None;
        col.widen_zone_map(&ColumnValue::I64(1));
        assert!(col.zone_map.is_none());
    }
}
