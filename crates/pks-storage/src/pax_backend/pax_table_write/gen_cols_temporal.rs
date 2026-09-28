use super::*;
impl super::PaxTable {
    /// build_block_generic 辅助：I64 列构建（含 B9 fast-path：首非Null为 I64 则纯 I64 提取）。
    /// Date/Timestamp 列构建：I64 直通 + 字符串字面量按 ISO 解析
    /// （Date→days、Timestamp→secs，`ExtendedValue::iso_date_to_days`/
    /// `iso_ts_to_secs`；非法格式标 null 位，与 Decimal 脏值同语义）。
    #[allow(clippy::type_complexity)]
    pub(crate) fn build_gen_col_temporal<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        kind: TemporalKind,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
        n: usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let to_i64 = |cv: &CompactValue| -> Option<i64> {
            match cv {
                CompactValue::I64(x) => Some(*x),
                CompactValue::U64(x) => Some(*x as i64),
                CompactValue::String(s) => match kind {
                    TemporalKind::Date => {
                        pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s)
                            .map(|d| d as i64)
                    }
                    TemporalKind::Time => {
                        pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s)
                    }
                    TemporalKind::Timestamp => {
                        pks_common::entity::extended_types::ExtendedValue::iso_ts_to_secs(s)
                    }
                },
                CompactValue::SmallStr(s) => match kind {
                    TemporalKind::Date => {
                        pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(
                            s.as_str(),
                        )
                        .map(|d| d as i64)
                    }
                    TemporalKind::Time => {
                        pks_common::entity::extended_types::ExtendedValue::time_str_to_us(
                            s.as_str(),
                        )
                    }
                    TemporalKind::Timestamp => {
                        pks_common::entity::extended_types::ExtendedValue::iso_ts_to_secs(
                            s.as_str(),
                        )
                    }
                },
                _ => None,
            }
        };
        let mut min_v = i64::MAX;
        let mut max_v = i64::MIN;
        let (has_data, days, i64s) = {
            // 同一 buffer 逻辑分两个物化面（Date→i32 days；Time/Timestamp→i64）
            let mut days: Vec<i32> = Vec::with_capacity(if matches!(kind, TemporalKind::Date) {
                n
            } else {
                0
            });
            let mut i64s: Vec<i64> = Vec::with_capacity(if matches!(kind, TemporalKind::Date) {
                0
            } else {
                n
            });
            // buf 仅承载哨兵判空（原实现以 buf 判 has_data；两物理面取并集口径）
            for (i, (_, cvs)) in rows.iter().enumerate() {
                let slice = cvs.as_ref();
                let cv = if col_idx < slice.len() {
                    unsafe { slice.get_unchecked(col_idx) }
                } else {
                    &CompactValue::Null
                };
                match to_i64(cv) {
                    Some(v) => {
                        if matches!(kind, TemporalKind::Date) {
                            days.push(v as i32);
                        } else {
                            i64s.push(v);
                        }
                        min_v = min_v.min(v);
                        max_v = max_v.max(v);
                    }
                    None => {
                        if let Some(slot) = null_bitmap.get_mut(i) {
                            *slot = true;
                        }
                        *null_count += 1;
                        if matches!(kind, TemporalKind::Date) {
                            days.push(0);
                        } else {
                            i64s.push(0);
                        }
                    }
                }
            }
            (n > 0, days, i64s)
        };
        // D9（plan54 v3.4）：zone_map 升级专属变体（Date/Time/Timestamp）——
        // zone_overlaps_hint 的 signed_int_of 已覆盖三族（i128 精确比），
        // 此前 I64 兜底靠跨族 rank 比较只对 hint 侧 I64 可剪。原值字节零漂移
        // （min/max 仍在同一 i64 域计算），仅标签随 TypedColumn 产物升级。
        let (zone_min, zone_max) = if min_v <= max_v && has_data {
            match kind {
                TemporalKind::Date => (
                    ColumnValue::Date(min_v as i32),
                    ColumnValue::Date(max_v as i32),
                ),
                TemporalKind::Time => (ColumnValue::Time(min_v), ColumnValue::Time(max_v)),
                TemporalKind::Timestamp => {
                    (ColumnValue::Timestamp(min_v), ColumnValue::Timestamp(max_v))
                }
            }
        } else {
            (ColumnValue::Null, ColumnValue::Null)
        };
        let data = match kind {
            TemporalKind::Date => TypedColumn::Date(std::sync::Arc::new(days)),
            TemporalKind::Time => TypedColumn::Time(std::sync::Arc::new(i64s)),
            TemporalKind::Timestamp => TypedColumn::Timestamp(std::sync::Arc::new(i64s)),
        };
        (data, zone_min, zone_max)
    }

    /// D9（plan54 v3.4）：Vector 列构建（CompactValue::Vector 原生承载 →
    /// TypedColumn::Vector 直通）。null 行推空 Box + null 位（from_values::
    /// fill_vector 同口径）；非 Vector 值（类型错位）标 null 不静默转。
    /// 无 zone_map（向量无全序）——返回 Null 占位与调用方 `!= Null` 门一致。
    pub(crate) fn build_gen_col_vector<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        let mut buf: Vec<Box<[f32]>> = Vec::with_capacity(rows.len());
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            match cv {
                CompactValue::Vector(v) => buf.push(v.clone()),
                CompactValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(Box::from([] as [f32; 0]));
                }
                _ => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(Box::from([] as [f32; 0]));
                }
            }
        }
        (
            TypedColumn::Vector(std::sync::Arc::new(buf)),
            ColumnValue::Null,
            ColumnValue::Null,
        )
    }

    /// D9（plan54 v3.4）：Uuid 列构建。CompactValue 无 Uuid 变体——字符串
    /// 形态（带/不带连字符 32 hex）经 ExtendedValue::uuid 解析 → u128
    /// （大端序读，读侧 `{:032x}` 互逆）；数字形态承载不了 128 位，标 null。
    /// 无 zone_map（Uuid 语义序无意义，与 Bool 列同口径）。
    pub(crate) fn build_gen_col_uuid<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        col_idx: usize,
        null_bitmap: &mut [bool],
        null_count: &mut usize,
    ) -> (TypedColumn, ColumnValue, ColumnValue) {
        use pks_common::entity::extended_types::ExtendedValue;
        let mut buf = Vec::with_capacity(rows.len());
        for (i, (_, cvs)) in rows.iter().enumerate() {
            let slice = cvs.as_ref();
            let cv = if col_idx < slice.len() {
                unsafe { slice.get_unchecked(col_idx) }
            } else {
                &CompactValue::Null
            };
            let v: Option<u128> = match cv {
                CompactValue::SmallStr(s) => match ExtendedValue::uuid(s.as_str()) {
                    Ok(ExtendedValue::Uuid(bytes)) => Some(u128::from_be_bytes(bytes)),
                    _ => None,
                },
                CompactValue::String(s) => match ExtendedValue::uuid(s) {
                    Ok(ExtendedValue::Uuid(bytes)) => Some(u128::from_be_bytes(bytes)),
                    _ => None,
                },
                _ => None,
            };
            match v {
                Some(u) => buf.push(u),
                None => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    *null_count += 1;
                    buf.push(0);
                }
            }
        }
        (TypedColumn::Uuid(buf), ColumnValue::Null, ColumnValue::Null)
    }
}
