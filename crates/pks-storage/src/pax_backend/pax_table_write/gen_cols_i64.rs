use super::*;
impl super::PaxTable {
    pub(crate) fn build_gen_col_i64<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
        n: usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let mut buf = Vec::with_capacity(n);
        let mut min_v = i64::MAX;
        let mut max_v = i64::MIN;
        // B9 fast path: 预扫合并——如果首非Null值是 I64，全列按 I64 提取
        // 遇到非 I64 值时不会出错（fallback 到通用 match）
        let mut first_non_null_is_i64 = false;
        for (_, cvs) in rows.iter() {
            let s = cvs.as_ref();
            if col_idx < s.len() {
                let cv = unsafe { s.get_unchecked(col_idx) };
                if !matches!(cv, CompactValue::Null) {
                    first_non_null_is_i64 = matches!(cv, CompactValue::I64(_));
                    break;
                }
            }
        }
        if first_non_null_is_i64 {
            // 全列按 I64 提取，不匹配的当 Null
            Self::build_gen_i64_fast(
                rows,
                col_idx,
                &mut buf,
                &mut min_v,
                &mut max_v,
                null_bitmap,
                null_count,
            );
        } else {
            // 通用 fallback：U64→I64 转换等
            Self::build_gen_i64_slow(
                rows,
                col_idx,
                &mut buf,
                &mut min_v,
                &mut max_v,
                null_bitmap,
                null_count,
            );
        }
        let (mn, mx) = if *null_count < n {
            (ColumnValue::I64(min_v), ColumnValue::I64(max_v))
        } else {
            (ColumnValue::Null, ColumnValue::Null)
        };
        (TypedColumn::I64(std::sync::Arc::new(buf)), mn, mx)
    }

    /// build_block_generic 辅助：I64 fast-path（纯 I64 提取，不匹配当 Null）。
    pub(crate) fn build_gen_i64_fast<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        buf: &mut Vec<i64>,
        min_v: &mut i64,
        max_v: &mut i64,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) {
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            if col_idx < slice.len() {
                let cv = unsafe { slice.get_unchecked(col_idx) };
                // U64 与 I64 同属 ColKind::I64（typed_get_compact 对 U 列产 U64、
                // I 列产 I64），recluster 全表物化会把两种块混进同一 chunk——
                // 此处只认 I64 会把 U64 行静默标 null+清零（TPCH SF=0.5 B 轮
                // Q3/Q12/Q18 实锤）。与 slow path 语义对齐：U64 也转换入列。
                match cv {
                    CompactValue::I64(x) => {
                        buf.push(*x);
                        if *x < *min_v {
                            *min_v = *x;
                        }
                        if *x > *max_v {
                            *max_v = *x;
                        }
                    }
                    CompactValue::U64(x) => {
                        let v = *x as i64;
                        buf.push(v);
                        if v < *min_v {
                            *min_v = v;
                        }
                        if v > *max_v {
                            *max_v = v;
                        }
                    }
                    _ => {
                        if let Some(slot) = null_bitmap.get_mut(i) {
                            *slot = true;
                        }
                        *null_count += 1;
                        buf.push(0);
                    }
                }
            } else {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                *null_count += 1;
                buf.push(0);
            }
        }
    }

    /// build_block_generic 辅助：I64 slow-path（U64→I64 转换，其余当 Null）。
    pub(crate) fn build_gen_i64_slow<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        buf: &mut Vec<i64>,
        min_v: &mut i64,
        max_v: &mut i64,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) {
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            match cv {
                CompactValue::I64(x) => {
                    buf.push(*x);
                    if *x < *min_v {
                        *min_v = *x;
                    }
                    if *x > *max_v {
                        *max_v = *x;
                    }
                }
                CompactValue::U64(x) => {
                    let v = *x as i64;
                    buf.push(v);
                    if v < *min_v {
                        *min_v = v;
                    }
                    if v > *max_v {
                        *max_v = v;
                    }
                }
                CompactValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(0);
                }
                // 类型不匹配（Str/F64 混入整数列）不能静默清零——必须标 null，
                // 否则值 0 会冒充真实数据（2026-08-24 复查 fast/slow 对齐时补）
                _ => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(0);
                }
            }
        }
    }
}
