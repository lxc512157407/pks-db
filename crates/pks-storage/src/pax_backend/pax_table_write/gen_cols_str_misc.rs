use super::*;
impl super::PaxTable {
    /// build_block_generic 辅助：Str 列构建（全类型 to_string + bloom fuse；无 zone_map）。
    /// build_block_generic 辅助：Str 列构建 + fuse 字典序 zone map（plan30 补产
    /// ——原返回 Null/Null，generic 旋转路径的块 Str 剪枝静默失效）。null 推空
    /// bytes 占位保行对齐，min/max 按 null_bitmap 跳 null；与 finalize_column
    /// ColAcc::Str 分支同构（两路产出的 zone map 语义一致）。
    #[allow(clippy::type_complexity)]
    pub(crate) fn build_gen_col_str<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        field_name: &str,
        bloom: &mut FieldBloomFilters,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let n = rows.len();
        let mut buf = VarLenBuffer::with_capacity(n);
        let mut min_s: Option<String> = None;
        let mut max_s: Option<String> = None;
        let bf = bloom.get_or_create(field_name, n as u32);
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            let mut as_str: Option<std::borrow::Cow<str>> = None;
            match cv {
                CompactValue::String(s) => {
                    bf.insert_str(s);
                    as_str = Some(std::borrow::Cow::Borrowed(s.as_str()));
                }
                CompactValue::SmallStr(s) => {
                    let st = s.as_str();
                    bf.insert_str(st);
                    as_str = Some(std::borrow::Cow::Borrowed(st));
                }
                CompactValue::Json(val) => {
                    let s = val.to_string();
                    bf.insert_str(&s);
                    as_str = Some(std::borrow::Cow::Owned(s));
                }
                CompactValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                }
                CompactValue::I64(x) => as_str = Some(std::borrow::Cow::Owned(x.to_string())),
                CompactValue::U64(x) => as_str = Some(std::borrow::Cow::Owned(x.to_string())),
                CompactValue::F64(x) => as_str = Some(std::borrow::Cow::Owned(x.to_string())),
                CompactValue::Bool(b) => as_str = Some(std::borrow::Cow::Owned(b.to_string())),
                // plan28：schemaless/Str 列收到定点数 → canonical 字符串落 Str
                CompactValue::Decimal128(v, scale) => {
                    as_str = Some(std::borrow::Cow::Owned(
                        pks_common::decimal::format_decimal_i128(*v, *scale),
                    ))
                }
                // batch-3：Str 列收到向量 → JSON 数组文本（Display 同口径）
                CompactValue::Vector(v) => {
                    let items: Vec<String> = v.iter().map(|f| format!("{f}")).collect();
                    as_str = Some(std::borrow::Cow::Owned(format!("[{}]", items.join(","))))
                }
            }
            match as_str {
                Some(s) => {
                    if min_s.as_deref().is_none_or(|m| s.as_ref() < m) {
                        min_s = Some(s.to_string());
                    }
                    if max_s.as_deref().is_none_or(|m| s.as_ref() > m) {
                        max_s = Some(s.to_string());
                    }
                    buf.push(s.as_bytes());
                }
                None => buf.push(&[]),
            }
        }
        let (zmin, zmax) = match (min_s, max_s) {
            (Some(a), Some(b)) => (ColumnValue::Str(a), ColumnValue::Str(b)),
            (None, None) => (ColumnValue::Null, ColumnValue::Null),
            // 单侧 None = null 处理不一致（理论不可达），保守无统计
            _ => (ColumnValue::Null, ColumnValue::Null),
        };
        (TypedColumn::Str(std::sync::Arc::new(buf)), zmin, zmax)
    }

    /// build_block_generic 辅助：Bool 列构建（无 zone_map）。
    pub(crate) fn build_gen_col_bool<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let mut buf = Vec::with_capacity(rows.len());
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            match cv {
                CompactValue::Bool(b) => buf.push(*b),
                CompactValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(false);
                }
                _ => buf.push(false),
            }
        }
        (
            TypedColumn::Bool(std::sync::Arc::new(buf)),
            ColumnValue::Null,
            ColumnValue::Null,
        )
    }
}
