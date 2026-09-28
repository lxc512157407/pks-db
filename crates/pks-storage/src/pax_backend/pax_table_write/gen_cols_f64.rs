use super::*;
impl super::PaxTable {
    /// build_block_generic 辅助：Decimal 列构建（parse 一次存 i128 + 数值 zone map + bloom canonical）。
    pub(crate) fn build_gen_col_decimal<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        scale: u8,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        use pks_common::decimal::parse_decimal_to_i128;
        let n = rows.len();
        let mut buf = Vec::with_capacity(n);
        let mut min_v: Option<i128> = None;
        let mut max_v: Option<i128> = None;
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            // 各变体统一取文本形态再 parse（Number 不走 as_f64，保精度）；
            // 脏值（parse 失败）置 null 位而非静默 0.00（与 Arrow 出口语义一致）
            let text: Option<std::borrow::Cow<'_, str>> = match cv {
                CompactValue::Null => None,
                CompactValue::String(s) => Some(std::borrow::Cow::Borrowed(s.as_str())),
                CompactValue::SmallStr(s) => Some(std::borrow::Cow::Borrowed(s.as_str())),
                other => Some(std::borrow::Cow::Owned(other.to_string())),
            };
            match text.and_then(|t| parse_decimal_to_i128(&t, scale)) {
                Some(raw) => {
                    buf.push(raw);
                    min_v = min_v.map(|m| m.min(raw)).or(Some(raw));
                    max_v = max_v.map(|m| m.max(raw)).or(Some(raw));
                }
                None => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(0);
                }
            }
        }
        let zone_min = min_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
        let zone_max = max_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
        (
            TypedColumn::Decimal128(std::sync::Arc::new(buf), scale),
            zone_min,
            zone_max,
        )
    }

    /// build_block_generic 辅助：F64 列构建（含 B9 fast-path：首非Null为 F64 则纯 F64 提取）。
    pub(crate) fn build_gen_col_f64<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
        n: usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let mut buf = Vec::with_capacity(n);
        let mut min_v = f64::INFINITY;
        let mut max_v = f64::NEG_INFINITY;
        // B9 fast path: 首非Null值是 F64 则全列按 F64 提取
        let mut first_non_null_is_f64 = false;
        for (_, cvs) in rows.iter() {
            let s = cvs.as_ref();
            if col_idx < s.len() {
                let cv = unsafe { s.get_unchecked(col_idx) };
                if !matches!(cv, CompactValue::Null) {
                    first_non_null_is_f64 = matches!(cv, CompactValue::F64(_));
                    break;
                }
            }
        }
        if first_non_null_is_f64 {
            Self::build_gen_f64_fast(
                rows,
                col_idx,
                &mut buf,
                &mut min_v,
                &mut max_v,
                null_bitmap,
                null_count,
            );
        } else {
            Self::build_gen_f64_slow(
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
            (ColumnValue::F64(min_v), ColumnValue::F64(max_v))
        } else {
            (ColumnValue::Null, ColumnValue::Null)
        };
        (TypedColumn::F64(std::sync::Arc::new(buf)), mn, mx)
    }

    /// build_block_generic 辅助：F64 fast-path（纯 F64 提取，不匹配当 Null）。
    pub(crate) fn build_gen_f64_fast<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        buf: &mut Vec<f64>,
        min_v: &mut f64,
        max_v: &mut f64,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) {
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            if col_idx < slice.len() {
                let cv = unsafe { slice.get_unchecked(col_idx) };
                if let CompactValue::F64(x) = cv {
                    buf.push(*x);
                    if *x < *min_v {
                        *min_v = *x;
                    }
                    if *x > *max_v {
                        *max_v = *x;
                    }
                } else {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(0.0);
                }
            } else {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                *null_count += 1;
                buf.push(0.0);
            }
        }
    }

    /// build_block_generic 辅助：F64 slow-path（I64/U64/F64 widen，其余当 Null）。
    pub(crate) fn build_gen_f64_slow<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        buf: &mut Vec<f64>,
        min_v: &mut f64,
        max_v: &mut f64,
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
                CompactValue::F64(x) => {
                    buf.push(*x);
                    if *x < *min_v {
                        *min_v = *x;
                    }
                    if *x > *max_v {
                        *max_v = *x;
                    }
                }
                CompactValue::I64(x) => {
                    let v = *x as f64;
                    buf.push(v);
                    if v < *min_v {
                        *min_v = v;
                    }
                    if v > *max_v {
                        *max_v = v;
                    }
                }
                CompactValue::U64(x) => {
                    let v = *x as f64;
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
                    buf.push(0.0);
                }
                _ => buf.push(0.0),
            }
        }
    }
}
