use super::*;
impl super::PaxTable {
    /// 直接从 CompactValue 构建 PaxBlock（跳过 ColumnValue 中间层）
    ///
    /// Schema 驱动一遍扫描：
    /// - 有 field_types → 从 FieldType 直接确定列类型（零推断），match 直写
    /// - 无 field_types → first-row-wins，第一个非 Null 值确定列类型
    ///
    /// 零 ColumnValue：CompactValue 值直接 move 进 typed buffer，
    /// String 零 clone（move 语义）。
    /// 仅构建 PaxBlock（不注册，bench 诊断用）
    pub fn build_block_only(
        rows: Vec<(i64, Vec<CompactValue>)>,
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_from_compact_values(&rows, field_names, field_types)
    }

    /// Schema 驱动：从 Vec<Value>（按 schema 字段顺序）直接搬字节进 typed buffer。
    ///
    /// 零 hash lookup：buffer 在 insert_row 入口已转成 Vec<Value>，
    /// 这里按 col_idx 直接 index，连续内存访问，cache friendly。
    pub fn build_block_from_values(
        rows: &[(i64, Vec<Value>)],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();

        for (col_idx, field_name) in field_names.iter().enumerate() {
            let mut null_bitmap = vec![false; num_rows];
            let data = build_value_column(
                rows,
                col_idx,
                field_name,
                field_types,
                &mut bloom,
                &mut null_bitmap,
            );
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;
            col.data = data;
            col.null_bitmap = null_bitmap;
            col.compute_zone_map();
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

    /// Schema 驱动一遍扫描构建列存 block。
    ///
    /// 有 schema：从 FieldType 直接确定列类型（零扫描推断），一遍填 typed buffer。
    /// 无 schema（field_types 空）：first-row-wins——每列第一个非 Null 值确定类型，
    /// 后续值按该类型强转/填充，一遍完成。
    pub(crate) fn build_block_from_compact_values(
        rows: &[(i64, Vec<CompactValue>)],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_generic(rows, field_names, field_types)
    }

    /// W: 泛型版本——支持 Vec<CompactValue> 和 &[CompactValue]，消除 bulk_insert 的百万行 clone
    pub(crate) fn build_block_generic<C: AsRef<[CompactValue]>>(
        rows: &[(i64, C)],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        let num_rows = rows.len();
        let num_cols = field_names
            .len()
            .max(rows.first().map(|(_, v)| v.as_ref().len()).unwrap_or(0));
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];

        let mut bloom = FieldBloomFilters::new();
        let has_schema = !field_types.is_empty();

        // B1: 按列扫描 + fuse zone_map（min/max/null_count 内联，零 HashSet 零 ColumnValue 分配）
        let n = num_rows;
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;

            let mut null_bitmap = vec![false; n];
            let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");

            // 确定列类型：有 schema 直接用 FieldType（零扫描），无 schema first-row-wins
            let kind = if has_schema && col_idx < field_types.len() {
                ColKind::from_field_type(&field_types[col_idx])
            } else {
                rows.iter()
                    .find_map(|(_, cvs)| {
                        cvs.as_ref()
                            .get(col_idx)
                            .filter(|v| !matches!(v, CompactValue::Null))
                    })
                    .map(ColKind::from_compact_value)
                    .unwrap_or(ColKind::I64)
            };

            // D9（plan54 v3.4）：Vector 列前置分派——CompactValue::Vector 原生
            // 承载（bitcask scan 物化产出），此前落 `_ => ColKind::I64` 垃圾
            // 路径（plan54 §4.1 D9 实锤）。Uuid 同理前置（CompactValue 无 Uuid
            // 变体，字符串 32hex 经 ExtendedValue 解析）。两列无 zone_map
            // （Uuid 语义序无意义、Vector 无全序）——与 Bool 列同口径。
            let mut null_count = 0usize;
            if has_schema && col_idx < field_types.len() {
                match &field_types[col_idx] {
                    FieldType::Vector { .. } => {
                        let (data, _zmin, _zmax) = Self::build_gen_col_vector(
                            rows,
                            col_idx,
                            &mut null_bitmap,
                            &mut null_count,
                        );
                        col.data = data;
                        col.null_bitmap = null_bitmap;
                        continue;
                    }
                    FieldType::Uuid => {
                        let (data, _zmin, _zmax) = Self::build_gen_col_uuid(
                            rows,
                            col_idx,
                            &mut null_bitmap,
                            &mut null_count,
                        );
                        col.data = data;
                        col.null_bitmap = null_bitmap;
                        continue;
                    }
                    _ => {}
                }
            }

            // 单列扫描：build typed buffer + 同时计算 zone_map min/max（fuse）
            // B2: schema 保证 col_idx 合法，用 get_unchecked 跳过 bounds check
            let (data, zone_min, zone_max) = match kind {
                ColKind::Str => {
                    // Decimal 列特殊处理：parse 一次存 i128 + 数值 zone map
                    if has_schema
                        && col_idx < field_types.len()
                        && matches!(&field_types[col_idx], FieldType::Decimal { .. })
                    {
                        let scale = match &field_types[col_idx] {
                            FieldType::Decimal { scale, .. } => *scale,
                            _ => 0,
                        };
                        Self::build_gen_col_decimal(
                            rows,
                            col_idx,
                            scale,
                            &mut null_bitmap,
                            &mut null_count,
                        )
                    } else {
                        Self::build_gen_col_str(
                            rows,
                            col_idx,
                            field_name,
                            &mut bloom,
                            &mut null_bitmap,
                            &mut null_count,
                        )
                    }
                }
                ColKind::F64 => {
                    Self::build_gen_col_f64(rows, col_idx, &mut null_bitmap, &mut null_count, n)
                }
                ColKind::Bool => {
                    Self::build_gen_col_bool(rows, col_idx, &mut null_bitmap, &mut null_count)
                }
                ColKind::I64 => {
                    // Date/Timestamp 列的字符串字面量边界转换：SQL INSERT 的
                    // '2019-01-02' 到这里是 CompactValue::SmallStr，不转会被
                    // i64 构建器标 null（DuckDB SLT qualify power 表 rank=2 零行实锤）。
                    // 转换函数与 Arrow Date32/Timestamp(s) 同构（days/secs since epoch）。
                    // D9（plan54 v3.4）：build_gen_col_temporal 产物已升级专属
                    // TypedColumn（Date/Time/Timestamp）+ zone_map 专属变体。
                    let temporal = if has_schema && col_idx < field_types.len() {
                        match &field_types[col_idx] {
                            FieldType::Date => Some(TemporalKind::Date),
                            FieldType::Time => Some(TemporalKind::Time),
                            FieldType::Timestamp => Some(TemporalKind::Timestamp),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    match temporal {
                        Some(kind) => Self::build_gen_col_temporal(
                            rows,
                            col_idx,
                            kind,
                            &mut null_bitmap,
                            &mut null_count,
                            n,
                        ),
                        None => Self::build_gen_col_i64(
                            rows,
                            col_idx,
                            &mut null_bitmap,
                            &mut null_count,
                            n,
                        ),
                    }
                }
            };

            col.data = data;
            col.null_bitmap = null_bitmap;
            // B1: 直接设 zone_map（fuse 的 min/max + null_count），跳过 compute_zone_map 全量重扫
            if zone_min != ColumnValue::Null || zone_max != ColumnValue::Null {
                col.zone_map = Some(ZoneMap {
                    min: zone_min,
                    max: zone_max,
                    null_count,
                    distinct_count: 0, // 延迟计算（PAX 路径不依赖 distinct_count）
                });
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
}
