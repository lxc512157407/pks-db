use super::*;
impl super::PaxTable {
    /// 列式 typed 构建——零 CompactValue enum，纯 memcpy + min/max
    pub(crate) fn build_block_from_typed(
        keys: &[i64],
        columns: &[super::TypedColumnSlice<'_>],
        field_names: &[String],
    ) -> super::pax_blocks::PaxBlock {
        let num_rows = keys.len();
        let num_cols = columns.len();
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        // keys: memcpy
        block.keys = keys.to_vec();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();

        for (col_idx, col_data) in columns.iter().enumerate() {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;
            col.null_bitmap = vec![false; num_rows];

            match col_data {
                super::TypedColumnSlice::I64(data) => {
                    // fuse: memcpy + min/max 单遍（见 build_typed_i64_column）
                    let (col_data, zone_map) = build_typed_i64_column(data);
                    col.data = col_data;
                    col.zone_map = zone_map;
                }
                super::TypedColumnSlice::F64(data) => {
                    let (col_data, zone_map) = build_typed_f64_column(data);
                    col.data = col_data;
                    col.zone_map = zone_map;
                }
                super::TypedColumnSlice::Bool(data) => {
                    col.data = TypedColumn::Bool(std::sync::Arc::new(data.to_vec()));
                }
                super::TypedColumnSlice::Str(data) => {
                    col.data =
                        build_typed_str_column(data, field_names, col_idx, num_rows, &mut bloom);
                }
            }
        }

        block.bloom = Some(bloom);
        // B11: fuse estimated_size 到 build 阶段，register 不需要重算
        let col_size: usize = block
            .columns
            .iter()
            .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
            .sum();
        block.estimated_size = col_size + block.keys.len() * 8 + block.deleted.len();
        block
    }

    /// 从 V2 二进制 payload 直解 typed buffer（零 CompactValue 中间态）
    ///
    /// V2 payload 布局：[bitmap 8B][encoded values in field order]
    /// bitmap bit i = 1 → field i 有值，编码值紧跟其后
    /// bitmap bit i = 0 → field i 为 null
    ///
    /// 单遍行扫描：逐行解析 V2 payload，一次 walk 解完所有列，scatter 到 typed buffer。
    /// 定长列（I64/F64/Bool）完全跳过 CompactValue，直接从字节解出原生值。
    pub fn build_block_from_raw_v2(
        rows: &[(i64, &[u8])],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_from_raw(rows, field_names, field_types, true)
    }

    /// P2: V3 格式解码——无 tag，raw LE 编码
    pub fn build_block_from_raw_v3(
        rows: &[(i64, &[u8])],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_from_raw(rows, field_names, field_types, false)
    }

    /// tagged=true → V2 (有 tag + XOR 编码)
    /// tagged=false → V3 (无 tag + raw LE 编码)
    // 双格式分支（V2 tag 流 / V3 raw 流）× null bitmap × 变长列三件一体，
    // 拆分会产生两条半成品解码路径（格式对称性不可破坏）
    #[allow(clippy::cognitive_complexity)]
    pub(crate) fn build_block_from_raw(
        rows: &[(i64, &[u8])],
        field_names: &[String],
        field_types: &[FieldType],
        tagged: bool,
    ) -> super::pax_blocks::PaxBlock {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];
        let mut bloom = FieldBloomFilters::new();
        let has_schema = !field_types.is_empty();

        let col_kinds = Self::compute_col_kinds(num_cols, field_types);
        let max_fields = num_cols.min(64);
        let active_mask: u64 = if max_fields == 64 {
            !0u64
        } else {
            (1u64 << max_fields) - 1
        };
        let all_fixed_type = !col_kinds.contains(&ColKind::Str);

        let mut null_bitmaps: Vec<Vec<bool>> =
            (0..num_cols).map(|_| vec![false; num_rows]).collect();
        let mut accs: Vec<ColAcc> = Self::alloc_accs(num_cols, num_rows, &col_kinds);

        // 单遍行扫描：每行只 walk 一次 payload，解出所有列值
        for (row_idx, (_, payload)) in rows.iter().enumerate() {
            if payload.len() < 8 {
                Self::fill_null_row(&mut accs, &mut null_bitmaps, num_cols, row_idx);
                continue;
            }

            let bitmap = payload
                .get(0..8)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            let mut pos = 8usize;

            // ── schema 驱动快路径：全字段 present + 全定长 → unsafe 裸读 ──
            if all_fixed_type
                && (bitmap & active_mask) == active_mask
                && Self::try_fast_path_decode(
                    payload,
                    &mut pos,
                    &mut accs,
                    &mut null_bitmaps,
                    row_idx,
                    &col_kinds,
                    max_fields,
                    tagged,
                )
            {
                continue;
            }

            // ── 通用路径（有 null 或变长列）──
            for field_idx in 0..max_fields {
                let kind = col_kinds[field_idx];
                if bitmap & (1u64 << field_idx) == 0 {
                    null_bitmaps[field_idx][row_idx] = true;
                    Self::push_null(&mut accs[field_idx]);
                    continue;
                }
                Self::decode_slow_path_field(
                    payload,
                    &mut pos,
                    &mut accs,
                    &mut null_bitmaps,
                    row_idx,
                    field_idx,
                    kind,
                    tagged,
                );
            }
        }

        // Finalize: move typed buffers into block + bloom + fuse zone_map（B7: 零 compute_zone_map 重扫）
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;
            col.null_bitmap = std::mem::take(&mut null_bitmaps[col_idx]);
            let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
            let acc = std::mem::replace(
                &mut accs[col_idx],
                ColAcc::I64(Vec::new(), i64::MAX, i64::MIN),
            );

            // Decimal 列后处理：ColAcc::Str 里的字符串 parse 一次 → TypedColumn::Decimal128 + 数值 zone map
            if has_schema
                && col_idx < field_types.len()
                && matches!(&field_types[col_idx], FieldType::Decimal { .. })
            {
                let scale = match &field_types[col_idx] {
                    FieldType::Decimal { scale, .. } => *scale,
                    _ => 0,
                };
                let ColAcc::Str(buf) = acc else {
                    unreachable!()
                };
                let bf = bloom.get_or_create(field_name, num_rows as u32);
                let mut values = Vec::with_capacity(num_rows);
                let mut min_v: Option<i128> = None;
                let mut max_v: Option<i128> = None;
                for (i, s) in buf.iter_str().enumerate() {
                    bf.insert_str(s);
                    match pks_common::decimal::parse_decimal_to_i128(s, scale) {
                        Some(raw) => {
                            values.push(raw);
                            min_v = min_v.map(|m| m.min(raw)).or(Some(raw));
                            max_v = max_v.map(|m| m.max(raw)).or(Some(raw));
                        }
                        // 脏值（parse 失败）置 null 位而非静默 0.00（与 Arrow 出口语义一致）
                        None => {
                            col.null_bitmap[i] = true;
                            values.push(0);
                        }
                    }
                }
                let null_count = col.null_bitmap.iter().filter(|&&n| n).count();
                let zone_min =
                    min_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
                let zone_max =
                    max_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
                col.zone_map = Some(ZoneMap {
                    min: zone_min,
                    max: zone_max,
                    null_count,
                    distinct_count: 0,
                });
                col.data = TypedColumn::Decimal128(std::sync::Arc::new(values), scale);
            } else {
                Self::finalize_column(col, acc, &mut bloom, field_name, num_rows);
            }
        }

        block.bloom = Some(bloom);
        // B11: fuse estimated_size 到 build 阶段
        let col_size: usize = block
            .columns
            .iter()
            .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
            .sum();
        block.estimated_size = col_size + block.keys.len() * 8 + block.deleted.len();
        block
    }

    /// 计算每列的 ColKind（build_block_from_raw 辅助）
    pub(crate) fn compute_col_kinds(num_cols: usize, field_types: &[FieldType]) -> Vec<ColKind> {
        let has_schema = !field_types.is_empty();
        (0..num_cols)
            .map(|i| {
                if has_schema && i < field_types.len() {
                    ColKind::from_field_type(&field_types[i])
                } else {
                    ColKind::I64
                }
            })
            .collect()
    }

    /// 按列类型分配 typed buffer（build_block_from_raw 辅助）
    pub(crate) fn alloc_accs(
        num_cols: usize,
        num_rows: usize,
        col_kinds: &[ColKind],
    ) -> Vec<ColAcc> {
        (0..num_cols)
            .map(|ci| match col_kinds[ci] {
                ColKind::I64 => ColAcc::I64(Vec::with_capacity(num_rows), i64::MAX, i64::MIN),
                ColKind::F64 => ColAcc::F64(
                    Vec::with_capacity(num_rows),
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                ),
                ColKind::Bool => ColAcc::Bool(Vec::with_capacity(num_rows)),
                ColKind::Str => ColAcc::Str(VarLenBuffer::with_capacity(num_rows)),
            })
            .collect()
    }

    /// 填充一整行为 null（build_block_from_raw 辅助）
    pub(crate) fn fill_null_row(
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        num_cols: usize,
        row_idx: usize,
    ) {
        for col_idx in 0..num_cols {
            null_bitmaps[col_idx][row_idx] = true;
            Self::push_null(&mut accs[col_idx]);
        }
    }

    /// 向累加器推入一个 null 占位值（build_block_from_raw 辅助）
    pub(crate) fn push_null(acc: &mut ColAcc) {
        match acc {
            ColAcc::I64(a, _, _) => a.push(0),
            ColAcc::F64(a, _, _) => a.push(0.0),
            ColAcc::Bool(a) => a.push(false),
            ColAcc::Str(a) => a.push(&[]),
        }
    }

    /// Finalize: 将累加器写入列，fuse zone_map + bloom（build_block_from_raw 辅助）
    pub(crate) fn finalize_column(
        col: &mut crate::columnar_store::ColumnBlock,
        acc: ColAcc,
        bloom: &mut FieldBloomFilters,
        field_name: &str,
        num_rows: usize,
    ) {
        match acc {
            ColAcc::I64(v, min_v, max_v) => {
                let null_count = col.null_bitmap.iter().filter(|&&n| n).count();
                let (zmin, zmax) = if null_count < num_rows {
                    (ColumnValue::I64(min_v), ColumnValue::I64(max_v))
                } else {
                    (ColumnValue::Null, ColumnValue::Null)
                };
                col.zone_map = Some(ZoneMap {
                    min: zmin,
                    max: zmax,
                    null_count,
                    distinct_count: 0,
                });
                col.data = TypedColumn::I64(std::sync::Arc::new(v));
            }
            ColAcc::F64(v, min_v, max_v) => {
                let null_count = col.null_bitmap.iter().filter(|&&n| n).count();
                let (zmin, zmax) = if null_count < num_rows {
                    (ColumnValue::F64(min_v), ColumnValue::F64(max_v))
                } else {
                    (ColumnValue::Null, ColumnValue::Null)
                };
                col.zone_map = Some(ZoneMap {
                    min: zmin,
                    max: zmax,
                    null_count,
                    distinct_count: 0,
                });
                col.data = TypedColumn::F64(std::sync::Arc::new(v));
            }
            ColAcc::Bool(v) => {
                col.data = TypedColumn::Bool(std::sync::Arc::new(v));
                // Bool 无 zone_map（语义上 min/max 无意义）
            }
            ColAcc::Str(buf) => {
                let bf = bloom.get_or_create(field_name, num_rows as u32);
                // plan30：fuse 字典序 zone map（null 推空 bytes 占位保行对齐，
                // min/max 遍历按 null_bitmap 跳 null）。定长格式（YYYY-MM-DD 等）
                // 字典序 = 时间序，列扫剪枝可用；非定长串只是剪不掉了，不出错。
                let null_count = col.null_bitmap.iter().filter(|&&n| n).count();
                let (zmin, zmax) = if null_count < num_rows {
                    let mut min_s: Option<&str> = None;
                    let mut max_s: Option<&str> = None;
                    for (i, s) in buf.iter_str().enumerate() {
                        if col.null_bitmap.get(i).copied().unwrap_or(false) {
                            continue;
                        }
                        bf.insert_str(s);
                        if min_s.is_none_or(|m| s < m) {
                            min_s = Some(s);
                        }
                        if max_s.is_none_or(|m| s > m) {
                            max_s = Some(s);
                        }
                    }
                    match (min_s, max_s) {
                        (Some(a), Some(b)) => {
                            (ColumnValue::Str(a.into()), ColumnValue::Str(b.into()))
                        }
                        // 全 null（理论不可达：null_count < num_rows 已保证）保守无统计
                        _ => (ColumnValue::Null, ColumnValue::Null),
                    }
                } else {
                    (ColumnValue::Null, ColumnValue::Null)
                };
                col.zone_map = Some(ZoneMap {
                    min: zmin,
                    max: zmax,
                    null_count,
                    distinct_count: 0,
                });
                col.data = TypedColumn::Str(std::sync::Arc::new(buf));
            }
        }
    }
}
