//! PaxTable 写入缓冲和旋转方法
//!
//! 将 buffer/buffer_compact 旋转成列式 PaxBlock 的逻辑。
//! 批量路径采用 fork-join：chunk 数超阈值时 rayon 并行构建 block 数据（CPU 密集），
//! 再串行注册到表（&mut self，避免数据竞争）。
//!
//! 审计 AUDIT-2026-08-10-BATCH5-2.3：unsafe 块 SAFETY 注释
//! 状态：⚠️ 已确认（非阻塞）
//! 原因：多处 `slice.get_unchecked(col_idx)` 假设 col_idx < slice.len()，
//!       调用方已通过 `if col_idx < slice.len()` 守卫，但未用 `// SAFETY:`
//!       注释显式说明不变式，不利于后续审计。
//! 修复方向：为每个 unsafe 块添加 SAFETY 注释，或改用 get() 让编译器推导。

use crate::entity::FieldType;
use crate::storage::bloom::FieldBloomFilters;
use crate::storage::columnar_store::types::{ColumnValue, TypedColumn, VarLenBuffer};
use crate::storage::columnar_store::BLOCK_SIZE;
use crate::storage::columnar_store::zone_map::ZoneMap;
use crate::storage::pks_backend::CompactValue;
use crate::storage::pax_parallel::adaptive_threshold;
use rayon::prelude::*;
use serde_json::Value;

// ========================================================================
// 自适应 block 大小：数据量越大 block 越大，减少 register 次数
// ========================================================================

/// 根据数据量自适应 block 大小
#[inline]
pub(super) fn adaptive_block_size(row_count: usize) -> usize {
    match row_count {
        0..=9_999 => 1024,
        10_000..=99_999 => 4096,
        100_000..=999_999 => 8192,
        _ => 16384, // 上限：避免单块过大影响 tiered eviction + zone_map 粒度
    }
}

// ========================================================================
// Schema 驱动：列类型分类（零推断一遍扫描）
// ========================================================================

/// 列类型分类——将 FieldType / CompactValue 统一归为 4 种物理存储类型。
///
/// 有 schema 时从 FieldType 直接确定（零扫描）；
/// 无 schema 时从第一个非 Null 值确定（first-row-wins，极快）。
#[derive(Clone, Copy, PartialEq)]
enum ColKind {
    I64,
    F64,
    Bool,
    Str,
}

impl ColKind {
    /// 从 schema 的 FieldType 推断（零扫描，直接 match）
    #[inline]
    fn from_field_type(ft: &FieldType) -> Self {
        match ft {
            FieldType::F64 => ColKind::F64,
            FieldType::Bool => ColKind::Bool,
            FieldType::String | FieldType::Bytes | FieldType::Json | FieldType::Enum { .. }
            | FieldType::Array { .. } | FieldType::Struct { .. } => ColKind::Str,
            // I64/Serial/Date/Timestamp/Decimal/Uuid → 整数存储
            _ => ColKind::I64,
        }
    }

    /// 从 CompactValue 推断（无 schema 时的 first-row-wins）
    #[inline]
    fn from_compact_value(v: &CompactValue) -> Self {
        match v {
            CompactValue::F64(_) => ColKind::F64,
            CompactValue::Bool(_) => ColKind::Bool,
            CompactValue::SmallStr(_) | CompactValue::String(_) | CompactValue::Json(_) => {
                ColKind::Str
            }
            // I64/U64/Null → 整数存储
            _ => ColKind::I64,
        }
    }
}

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
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;
            let mut null_bitmap = vec![false; num_rows];

            let kind = if col_idx < field_types.len() {
                ColKind::from_field_type(&field_types[col_idx])
            } else {
                ColKind::I64
            };

            let data = match kind {
                ColKind::I64 => {
                    let mut buf = Vec::with_capacity(num_rows);
                    for (i, (_, values)) in rows.iter().enumerate() {
                        match values.get(col_idx) {
                            Some(Value::Number(n)) => buf.push(n.as_i64().unwrap_or(0)),
                            Some(Value::Null) | None => {
                                null_bitmap[i] = true;
                                buf.push(0);
                            }
                            Some(Value::String(s)) => buf.push(s.parse::<i64>().unwrap_or(0)),
                            Some(Value::Bool(b)) => buf.push(if *b { 1 } else { 0 }),
                            _ => buf.push(0),
                        }
                    }
                    TypedColumn::I64(buf)
                }
                ColKind::F64 => {
                    let mut buf = Vec::with_capacity(num_rows);
                    for (i, (_, values)) in rows.iter().enumerate() {
                        match values.get(col_idx) {
                            Some(Value::Number(n)) => buf.push(n.as_f64().unwrap_or(0.0)),
                            Some(Value::Null) | None => {
                                null_bitmap[i] = true;
                                buf.push(0.0);
                            }
                            Some(Value::String(s)) => buf.push(s.parse::<f64>().unwrap_or(0.0)),
                            Some(Value::Bool(b)) => buf.push(if *b { 1.0 } else { 0.0 }),
                            _ => buf.push(0.0),
                        }
                    }
                    TypedColumn::F64(buf)
                }
                ColKind::Bool => {
                    let mut buf = Vec::with_capacity(num_rows);
                    for (i, (_, values)) in rows.iter().enumerate() {
                        match values.get(col_idx) {
                            Some(Value::Bool(b)) => buf.push(*b),
                            Some(Value::Null) | None => {
                                null_bitmap[i] = true;
                                buf.push(false);
                            }
                            Some(Value::Number(n)) => buf.push(n.as_i64().map(|x| x != 0).unwrap_or(false)),
                            Some(Value::String(s)) => buf.push(s == "true" || s == "1"),
                            _ => buf.push(false),
                        }
                    }
                    TypedColumn::Bool(buf)
                }
                ColKind::Str => {
                    let mut buf = VarLenBuffer::with_capacity(num_rows);
                    let bf = bloom.get_or_create(field_name, num_rows as u32);
                    for (i, (_, values)) in rows.iter().enumerate() {
                        match values.get(col_idx) {
                            Some(Value::String(s)) => {
                                bf.insert_str(s);
                                buf.push_string(s.clone());
                            }
                            Some(Value::Number(n)) => {
                                let s = n.to_string();
                                bf.insert_str(&s);
                                buf.push_string(s);
                            }
                            Some(Value::Bool(b)) => {
                                let s = b.to_string();
                                bf.insert_str(&s);
                                buf.push_string(s);
                            }
                            Some(Value::Null) | None => {
                                null_bitmap[i] = true;
                                buf.push(&[]);
                            }
                            Some(other) => {
                                let s = other.to_string();
                                bf.insert_str(&s);
                                buf.push_string(s);
                            }
                        }
                    }
                    TypedColumn::Str(buf)
                }
            };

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
    pub(super) fn build_block_from_compact_values(
        rows: &[(i64, Vec<CompactValue>)],
        field_names: &[String],
        field_types: &[FieldType],
    ) -> super::pax_blocks::PaxBlock {
        Self::build_block_generic(rows, field_names, field_types)
    }

    /// W: 泛型版本——支持 Vec<CompactValue> 和 &[CompactValue]，消除 bulk_insert 的百万行 clone
    pub(super) fn build_block_generic<C: AsRef<[CompactValue]>>(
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
            let field_name = field_names
                .get(col_idx)
                .map(|s| s.as_str())
                .unwrap_or("");

            // 确定列类型：有 schema 直接用 FieldType（零扫描），无 schema first-row-wins
            let kind = if has_schema && col_idx < field_types.len() {
                ColKind::from_field_type(&field_types[col_idx])
            } else {
                rows.iter()
                    .find_map(|(_, cvs)| {
                        cvs.as_ref().get(col_idx).filter(|v| !matches!(v, CompactValue::Null))
                    })
                    .map(ColKind::from_compact_value)
                    .unwrap_or(ColKind::I64)
            };

            // 单列扫描：build typed buffer + 同时计算 zone_map min/max（fuse）
            // B2: schema 保证 col_idx 合法，用 get_unchecked 跳过 bounds check
            let mut null_count = 0usize;
            let (data, zone_min, zone_max) = match kind {
                ColKind::Str => {
                    let mut buf = VarLenBuffer::with_capacity(n);
                    let bf = bloom.get_or_create(field_name, num_rows as u32);
                    for (i, (_, cvs)) in rows.iter().enumerate() {
                        let slice = cvs.as_ref();
                        let cv = if col_idx < slice.len() { unsafe { slice.get_unchecked(col_idx) } } else { &CompactValue::Null };
                        match cv {
                            CompactValue::String(s) => {
                                bf.insert_str(s);
                                buf.push(s.as_bytes());
                            }
                            CompactValue::SmallStr(s) => {
                                let st = s.as_str();
                                bf.insert_str(st);
                                buf.push(st.as_bytes());
                            }
                            CompactValue::Json(val) => {
                                let s = val.to_string();
                                bf.insert_str(&s);
                                buf.push(s.as_bytes());
                            }
                            CompactValue::Null => {
                                null_bitmap[i] = true;
                                null_count += 1;
                                buf.push(&[]);
                            }
                            CompactValue::I64(x) => { let s = x.to_string(); buf.push(s.as_bytes()); }
                            CompactValue::U64(x) => { let s = x.to_string(); buf.push(s.as_bytes()); }
                            CompactValue::F64(x) => { let s = x.to_string(); buf.push(s.as_bytes()); }
                            CompactValue::Bool(b) => { let s = b.to_string(); buf.push(s.as_bytes()); }
                        }
                    }
                    (TypedColumn::Str(buf), ColumnValue::Null, ColumnValue::Null)
                }
                ColKind::F64 => {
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
                        for (i, (_, cvs)) in rows.iter().enumerate() {
                            let slice = cvs.as_ref();
                            if col_idx < slice.len() {
                                let cv = unsafe { slice.get_unchecked(col_idx) };
                                if let CompactValue::F64(x) = cv {
                                    buf.push(*x);
                                    if *x < min_v { min_v = *x; }
                                    if *x > max_v { max_v = *x; }
                                } else {
                                    null_bitmap[i] = true;
                                    null_count += 1;
                                    buf.push(0.0);
                                }
                            } else {
                                null_bitmap[i] = true;
                                null_count += 1;
                                buf.push(0.0);
                            }
                        }
                    } else {
                        for (i, (_, cvs)) in rows.iter().enumerate() {
                            let slice = cvs.as_ref();
                            let cv = if col_idx < slice.len() { unsafe { slice.get_unchecked(col_idx) } } else { &CompactValue::Null };
                            match cv {
                                CompactValue::F64(x) => {
                                    buf.push(*x);
                                    if *x < min_v { min_v = *x; }
                                    if *x > max_v { max_v = *x; }
                                }
                                CompactValue::I64(x) => {
                                    let v = *x as f64;
                                    buf.push(v);
                                    if v < min_v { min_v = v; }
                                    if v > max_v { max_v = v; }
                                }
                                CompactValue::U64(x) => {
                                    let v = *x as f64;
                                    buf.push(v);
                                    if v < min_v { min_v = v; }
                                    if v > max_v { max_v = v; }
                                }
                                CompactValue::Null => {
                                    null_bitmap[i] = true;
                                    null_count += 1;
                                    buf.push(0.0);
                                }
                                _ => buf.push(0.0),
                            }
                        }
                    }
                    let (mn, mx) = if null_count < n {
                        (ColumnValue::F64(min_v), ColumnValue::F64(max_v))
                    } else {
                        (ColumnValue::Null, ColumnValue::Null)
                    };
                    (TypedColumn::F64(buf), mn, mx)
                }
                ColKind::Bool => {
                    let mut buf = Vec::with_capacity(n);
                    for (i, (_, cvs)) in rows.iter().enumerate() {
                        let slice = cvs.as_ref();
                        let cv = if col_idx < slice.len() { unsafe { slice.get_unchecked(col_idx) } } else { &CompactValue::Null };
                        match cv {
                            CompactValue::Bool(b) => buf.push(*b),
                            CompactValue::Null => {
                                null_bitmap[i] = true;
                                null_count += 1;
                                buf.push(false);
                            }
                            _ => buf.push(false),
                        }
                    }
                    (TypedColumn::Bool(buf), ColumnValue::Null, ColumnValue::Null)
                }
                ColKind::I64 => {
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
                        for (i, (_, cvs)) in rows.iter().enumerate() {
                            let slice = cvs.as_ref();
                            if col_idx < slice.len() {
                                let cv = unsafe { slice.get_unchecked(col_idx) };
                                if let CompactValue::I64(x) = cv {
                                    buf.push(*x);
                                    if *x < min_v { min_v = *x; }
                                    if *x > max_v { max_v = *x; }
                                } else {
                                    null_bitmap[i] = true;
                                    null_count += 1;
                                    buf.push(0);
                                }
                            } else {
                                null_bitmap[i] = true;
                                null_count += 1;
                                buf.push(0);
                            }
                        }
                    } else {
                        // 通用 fallback：U64→I64 转换等
                        for (i, (_, cvs)) in rows.iter().enumerate() {
                            let slice = cvs.as_ref();
                            let cv = if col_idx < slice.len() { unsafe { slice.get_unchecked(col_idx) } } else { &CompactValue::Null };
                            match cv {
                                CompactValue::I64(x) => {
                                    buf.push(*x);
                                    if *x < min_v { min_v = *x; }
                                    if *x > max_v { max_v = *x; }
                                }
                                CompactValue::U64(x) => {
                                    let v = *x as i64;
                                    buf.push(v);
                                    if v < min_v { min_v = v; }
                                    if v > max_v { max_v = v; }
                                }
                                CompactValue::Null => {
                                    null_bitmap[i] = true;
                                    null_count += 1;
                                    buf.push(0);
                                }
                                _ => buf.push(0),
                            }
                        }
                    }
                    let (mn, mx) = if null_count < n {
                        (ColumnValue::I64(min_v), ColumnValue::I64(max_v))
                    } else {
                        (ColumnValue::Null, ColumnValue::Null)
                    };
                    (TypedColumn::I64(buf), mn, mx)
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

    /// 列式 typed 构建——零 CompactValue enum，纯 memcpy + min/max
    pub(super) fn build_block_from_typed(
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
                    // fuse: memcpy + min/max 单遍
                    let mut buf = Vec::with_capacity(data.len());
                    let mut min_v = i64::MAX;
                    let mut max_v = i64::MIN;
                    for &x in *data {
                        buf.push(x);
                        if x < min_v { min_v = x; }
                        if x > max_v { max_v = x; }
                    }
                    col.data = TypedColumn::I64(buf);
                    if !data.is_empty() {
                        col.zone_map = Some(ZoneMap {
                            min: ColumnValue::I64(min_v),
                            max: ColumnValue::I64(max_v),
                            null_count: 0,
                            distinct_count: 0,
                        });
                    }
                }
                super::TypedColumnSlice::F64(data) => {
                    let mut buf = Vec::with_capacity(data.len());
                    let mut min_v = f64::INFINITY;
                    let mut max_v = f64::NEG_INFINITY;
                    for &x in *data {
                        buf.push(x);
                        if x < min_v { min_v = x; }
                        if x > max_v { max_v = x; }
                    }
                    col.data = TypedColumn::F64(buf);
                    if !data.is_empty() {
                        col.zone_map = Some(ZoneMap {
                            min: ColumnValue::F64(min_v),
                            max: ColumnValue::F64(max_v),
                            null_count: 0,
                            distinct_count: 0,
                        });
                    }
                }
                super::TypedColumnSlice::Bool(data) => {
                    col.data = TypedColumn::Bool(data.to_vec());
                }
                super::TypedColumnSlice::Str(data) => {
                    let mut buf = VarLenBuffer::with_capacity(num_rows);
                    let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
                    let bf = bloom.get_or_create(field_name, num_rows as u32);
                    for s in *data {
                        bf.insert_str(s);
                        buf.push(s.as_bytes());
                    }
                    col.data = TypedColumn::Str(buf);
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
    fn build_block_from_raw(
        rows: &[(i64, &[u8])],
        field_names: &[String],
        field_types: &[FieldType],
        tagged: bool,
    ) -> super::pax_blocks::PaxBlock {
        use crate::storage::binary_codec::decode_value_from_bytes;

        let num_rows = rows.len();
        let num_cols = field_names.len();
        let mut block = super::pax_blocks::PaxBlock::new(num_cols);
        block.row_count = num_rows;
        block.keys = rows.iter().map(|(k, _)| *k).collect();
        block.deleted = vec![false; num_rows];
        let mut bloom = FieldBloomFilters::new();
        let has_schema = !field_types.is_empty();

        // 确定列类型
        let col_kinds: Vec<ColKind> = (0..num_cols)
            .map(|i| {
                if has_schema && i < field_types.len() {
                    ColKind::from_field_type(&field_types[i])
                } else {
                    ColKind::I64
                }
            })
            .collect();

        let max_fields = num_cols.min(64);

        // schema 驱动快路径预计算：
        // 当所有列都是定长（I64/F64/Bool）且 bitmap 全 1 时，payload 布局完全确定，
        // 跳过 tag 检查 + bounds check，用 unsafe 裸读。
        let active_mask: u64 = if max_fields == 64 {
            !0u64
        } else {
            (1u64 << max_fields) - 1
        };
        let all_fixed_type = !col_kinds.iter().any(|&k| k == ColKind::Str);

        // W5: 按列实际类型分配 typed buffer（替代 5× 全类型预分配）
        // B10: ColAcc 内联 min/max，decode 时 fuse，避免 finalize 二次扫描
        let mut null_bitmaps: Vec<Vec<bool>> =
            (0..num_cols).map(|_| vec![false; num_rows]).collect();
        // 每列只分配一种 typed buffer，用 enum 包裹
        enum ColAcc {
            I64(Vec<i64>, i64, i64),
            F64(Vec<f64>, f64, f64),
            Bool(Vec<bool>),
            Str(VarLenBuffer),
        }
        let mut accs: Vec<ColAcc> = (0..num_cols)
            .map(|ci| match col_kinds[ci] {
                ColKind::I64 => ColAcc::I64(Vec::with_capacity(num_rows), i64::MAX, i64::MIN),
                ColKind::F64 => ColAcc::F64(Vec::with_capacity(num_rows), f64::INFINITY, f64::NEG_INFINITY),
                ColKind::Bool => ColAcc::Bool(Vec::with_capacity(num_rows)),
                ColKind::Str => ColAcc::Str(VarLenBuffer::with_capacity(num_rows)),
            })
            .collect();

        // 单遍行扫描：每行只 walk 一次 payload，解出所有列值
        for (row_idx, (_, payload)) in rows.iter().enumerate() {
            if payload.len() < 8 {
                for col_idx in 0..num_cols {
                    null_bitmaps[col_idx][row_idx] = true;
                    match &mut accs[col_idx] {
                        ColAcc::I64(a, _, _) => a.push(0),
                        ColAcc::F64(a, _, _) => a.push(0.0),
                        ColAcc::Bool(a) => a.push(false),
                        ColAcc::Str(a) => a.push(&[]),
                    }
                }
                continue;
            }

            let bitmap = u64::from_le_bytes(payload[0..8].try_into().unwrap_or([0; 8]));
            let mut pos = 8usize;

            // ── schema 驱动快路径：全字段 present + 全定长 → unsafe 裸读 ──
            // V2: [bitmap 8B][tag 1B + val][tag 1B + val]...  (每 field = 1B tag + value)
            // V3: [bitmap 8B][val][val]...                    (每 field = value, 无 tag)
            // P6a: 入口校验 payload 长度，不足则降级 slow path
            if all_fixed_type && (bitmap & active_mask) == active_mask {
                // tag_off: V2=1 (跳 tag), V3=0 (无 tag)
                let tag_off = if tagged { 1 } else { 0 };
                let expected_payload_len: usize = 8 + (0..max_fields).map(|fi| match col_kinds[fi] {
                    ColKind::I64 => tag_off + 8,
                    ColKind::F64 => tag_off + 8,
                    ColKind::Bool => tag_off + 1,
                    ColKind::Str => unreachable!(),
                }).sum::<usize>();
                if payload.len() < expected_payload_len {
                    // 截断，降级 slow path
                } else {
                    let plen = payload.len();
                    for field_idx in 0..max_fields {
                        match col_kinds[field_idx] {
                            ColKind::I64 => {
                                let field_sz = tag_off + 8;
                                if pos + field_sz <= plen {
                                    let encoded = unsafe {
                                        (payload.as_ptr().add(pos + tag_off) as *const u64)
                                            .read_unaligned()
                                    };
                                    // V2: XOR 解码; V3: raw LE 直读
                                    let val = if tagged {
                                        (encoded ^ 0x8000000000000000) as i64
                                    } else {
                                        encoded as i64
                                    };
                                    if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] {
                                        a.push(val);
                                        if val < *min_v { *min_v = val; }
                                        if val > *max_v { *max_v = val; }
                                    }
                                    pos += field_sz;
                                } else {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    if let ColAcc::I64(a, _, _) = &mut accs[field_idx] { a.push(0); }
                                }
                            }
                            ColKind::F64 => {
                                let field_sz = tag_off + 8;
                                if pos + field_sz <= plen {
                                    let raw = unsafe {
                                        (payload.as_ptr().add(pos + tag_off) as *const u64)
                                            .read_unaligned()
                                    };
                                    // V2: XOR sign-flip; V3: raw IEEE 754 bits
                                    let val = if tagged {
                                        let bits = raw ^ (((raw >> 63).wrapping_sub(1)) | 0x8000000000000000);
                                        f64::from_bits(bits)
                                    } else {
                                        f64::from_bits(raw)
                                    };
                                    if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] {
                                        a.push(val);
                                        if val < *min_v { *min_v = val; }
                                        if val > *max_v { *max_v = val; }
                                    }
                                    pos += field_sz;
                                } else {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    if let ColAcc::F64(a, _, _) = &mut accs[field_idx] { a.push(0.0); }
                                }
                            }
                            ColKind::Bool => {
                                let field_sz = tag_off + 1;
                                if pos + field_sz <= plen {
                                    if let ColAcc::Bool(a) = &mut accs[field_idx] {
                                        a.push(payload[pos + tag_off] != 0);
                                    }
                                    pos += field_sz;
                                } else {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    if let ColAcc::Bool(a) = &mut accs[field_idx] { a.push(false); }
                                }
                            }
                            ColKind::Str => unreachable!(),
                        }
                    }
                    continue;
                }
            }

            // ── 通用路径（有 null 或变长列）──
            for field_idx in 0..max_fields {
                let kind = col_kinds[field_idx];

                if bitmap & (1u64 << field_idx) == 0 {
                    // null
                    null_bitmaps[field_idx][row_idx] = true;
                    match &mut accs[field_idx] {
                        ColAcc::I64(a, _, _) => a.push(0),
                        ColAcc::F64(a, _, _) => a.push(0.0),
                        ColAcc::Bool(a) => a.push(false),
                        ColAcc::Str(a) => a.push(&[]),
                    }
                    continue;
                }

                // field present: decode value at pos
                // V3: 无 tag，按 col_kinds 直读 raw LE
                // V2: 有 tag，先检查 tag 再读 XOR 编码
                match kind {
                    ColKind::I64 => {
                        let (acc, min_v, max_v) = if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] { (a, min_v, max_v) } else { unreachable!() };
                        if !tagged {
                            // V3: raw LE 直读，8B
                            if pos + 8 <= payload.len() {
                                let val = i64::from_le_bytes(
                                    payload[pos..pos + 8].try_into().unwrap_or([0; 8]),
                                );
                                acc.push(val);
                                if val < *min_v { *min_v = val; }
                                if val > *max_v { *max_v = val; }
                                pos += 8;
                            } else {
                                null_bitmaps[field_idx][row_idx] = true;
                                acc.push(0);
                            }
                        } else if pos + 9 <= payload.len() && payload[pos] == 0x02 {
                            let encoded = u64::from_le_bytes(
                                payload[pos + 1..pos + 9].try_into().unwrap_or([0; 8]),
                            );
                            let val = (encoded ^ 0x8000000000000000) as i64;
                            acc.push(val);
                            if val < *min_v { *min_v = val; }
                            if val > *max_v { *max_v = val; }
                            pos += 9;
                        } else if pos < payload.len() {
                            let (cv, sz) = decode_value_from_bytes(&payload[pos..])
                                .unwrap_or((CompactValue::Null, 0));
                            pos += sz;
                            match cv {
                                CompactValue::I64(x) => {
                                    acc.push(x);
                                    if x < *min_v { *min_v = x; }
                                    if x > *max_v { *max_v = x; }
                                }
                                CompactValue::U64(x) => {
                                    let v = x as i64;
                                    acc.push(v);
                                    if v < *min_v { *min_v = v; }
                                    if v > *max_v { *max_v = v; }
                                }
                                CompactValue::F64(x) => {
                                    let v = x as i64;
                                    acc.push(v);
                                    if v < *min_v { *min_v = v; }
                                    if v > *max_v { *max_v = v; }
                                }
                                _ => {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    acc.push(0);
                                }
                            }
                        } else {
                            null_bitmaps[field_idx][row_idx] = true;
                            acc.push(0);
                        }
                    }
                    ColKind::F64 => {
                        let (acc, min_v, max_v) = if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] { (a, min_v, max_v) } else { unreachable!() };
                        if !tagged {
                            // V3: raw IEEE 754 bits，8B
                            if pos + 8 <= payload.len() {
                                let val = f64::from_le_bytes(
                                    payload[pos..pos + 8].try_into().unwrap_or([0; 8]),
                                );
                                acc.push(val);
                                if val < *min_v { *min_v = val; }
                                if val > *max_v { *max_v = val; }
                                pos += 8;
                            } else {
                                null_bitmaps[field_idx][row_idx] = true;
                                acc.push(0.0);
                            }
                        } else if pos + 9 <= payload.len() && payload[pos] == 0x04 {
                            let signed_bits = u64::from_le_bytes(
                                payload[pos + 1..pos + 9].try_into().unwrap_or([0; 8]),
                            );
                            let bits = signed_bits
                                ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
                            let val = f64::from_bits(bits);
                            acc.push(val);
                            if val < *min_v { *min_v = val; }
                            if val > *max_v { *max_v = val; }
                            pos += 9;
                        } else if pos < payload.len() {
                            let (cv, sz) = decode_value_from_bytes(&payload[pos..])
                                .unwrap_or((CompactValue::Null, 0));
                            pos += sz;
                            match cv {
                                CompactValue::F64(x) => {
                                    acc.push(x);
                                    if x < *min_v { *min_v = x; }
                                    if x > *max_v { *max_v = x; }
                                }
                                CompactValue::I64(x) => {
                                    let v = x as f64;
                                    acc.push(v);
                                    if v < *min_v { *min_v = v; }
                                    if v > *max_v { *max_v = v; }
                                }
                                CompactValue::U64(x) => {
                                    let v = x as f64;
                                    acc.push(v);
                                    if v < *min_v { *min_v = v; }
                                    if v > *max_v { *max_v = v; }
                                }
                                _ => {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    acc.push(0.0);
                                }
                            }
                        } else {
                            null_bitmaps[field_idx][row_idx] = true;
                            acc.push(0.0);
                        }
                    }
                    ColKind::Bool => {
                        let acc = if let ColAcc::Bool(a) = &mut accs[field_idx] { a } else { unreachable!() };
                        if !tagged {
                            // V3: 1B raw
                            if pos < payload.len() {
                                acc.push(payload[pos] != 0);
                                pos += 1;
                            } else {
                                null_bitmaps[field_idx][row_idx] = true;
                                acc.push(false);
                            }
                        } else if pos + 2 <= payload.len() && payload[pos] == 0x01 {
                            acc.push(payload[pos + 1] != 0);
                            pos += 2;
                        } else if pos < payload.len() {
                            let (cv, sz) = decode_value_from_bytes(&payload[pos..])
                                .unwrap_or((CompactValue::Null, 0));
                            pos += sz;
                            match cv {
                                CompactValue::Bool(b) => acc.push(b),
                                _ => {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    acc.push(false);
                                }
                            }
                        } else {
                            null_bitmaps[field_idx][row_idx] = true;
                            acc.push(false);
                        }
                    }
                    ColKind::Str => {
                        let acc = if let ColAcc::Str(a) = &mut accs[field_idx] { a } else { unreachable!() };
                        if !tagged {
                            // V3: 4B len + raw bytes
                            if pos + 4 <= payload.len() {
                                let len = u32::from_le_bytes(
                                    payload[pos..pos + 4].try_into().unwrap_or([0; 4]),
                                ) as usize;
                                pos += 4;
                                if pos + len <= payload.len() {
                                    acc.push(&payload[pos..pos + len]);
                                    pos += len;
                                } else {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    acc.push(&[]);
                                }
                            } else {
                                null_bitmaps[field_idx][row_idx] = true;
                                acc.push(&[]);
                            }
                        } else if pos < payload.len() {
                            let (cv, sz) = decode_value_from_bytes(&payload[pos..])
                                .unwrap_or((CompactValue::Null, 0));
                            pos += sz;
                            match cv {
                                CompactValue::String(s) => acc.push_string(s),
                                CompactValue::SmallStr(s) => {
                                    acc.push(s.as_str().as_bytes())
                                }
                                CompactValue::Json(val) => {
                                    acc.push_string(val.to_string())
                                }
                                _ => {
                                    null_bitmaps[field_idx][row_idx] = true;
                                    acc.push(&[]);
                                }
                            }
                        } else {
                            null_bitmaps[field_idx][row_idx] = true;
                            acc.push(&[]);
                        }
                    }
                }
            }
        }

        // Finalize: move typed buffers into block + bloom + fuse zone_map（B7: 零 compute_zone_map 重扫）
        for col_idx in 0..num_cols {
            let col = &mut block.columns[col_idx];
            col.row_count = num_rows;
            col.null_bitmap = std::mem::take(&mut null_bitmaps[col_idx]);
            let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");

            match std::mem::replace(&mut accs[col_idx], ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)) {
                ColAcc::I64(v, min_v, max_v) => {
                    // B10: min/max 已在 decode 阶段 fuse，此处只统计 null_count（不再二次扫描）
                    let mut null_count = 0usize;
                    for &is_null in col.null_bitmap.iter() {
                        if is_null {
                            null_count += 1;
                        }
                    }
                    let (zmin, zmax) = if null_count < num_rows {
                        (ColumnValue::I64(min_v), ColumnValue::I64(max_v))
                    } else {
                        (ColumnValue::Null, ColumnValue::Null)
                    };
                    col.zone_map = Some(ZoneMap { min: zmin, max: zmax, null_count, distinct_count: 0 });
                    col.data = TypedColumn::I64(v);
                }
                ColAcc::F64(v, min_v, max_v) => {
                    let mut null_count = 0usize;
                    for &is_null in col.null_bitmap.iter() {
                        if is_null {
                            null_count += 1;
                        }
                    }
                    let (zmin, zmax) = if null_count < num_rows {
                        (ColumnValue::F64(min_v), ColumnValue::F64(max_v))
                    } else {
                        (ColumnValue::Null, ColumnValue::Null)
                    };
                    col.zone_map = Some(ZoneMap { min: zmin, max: zmax, null_count, distinct_count: 0 });
                    col.data = TypedColumn::F64(v);
                }
                ColAcc::Bool(v) => {
                    col.data = TypedColumn::Bool(v);
                    // Bool 无 zone_map（语义上 min/max 无意义）
                }
                ColAcc::Str(buf) => {
                    let bf = bloom.get_or_create(field_name, num_rows as u32);
                    for s in buf.iter_str() {
                        bf.insert_str(s);
                    }
                    col.data = TypedColumn::Str(buf);
                    // Str zone_map 用 ColumnValue::Str，需遍历——保持延迟（compute_zone_map 会在首次查询时触发）
                }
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

    /// 注册已构建的 block 到表（join 阶段：串行，&mut self）
    ///
    /// 负责 push blocks + key_index 注册 + aeris 范围更新 + tiered 热层注册
    /// + 脏块标记 + 自动再平衡。
    pub(super) fn register_block(&mut self, block: super::pax_blocks::PaxBlock) {
        let block_idx = self.blocks.len();

        // W6: min/max 单遍扫描（替代 iter().min() + iter().max() 双遍）
        let mut min_key = i64::MAX;
        let mut max_key = i64::MIN;
        for (offset, &key) in block.keys.iter().enumerate() {
            self.key_index.insert(key, (block_idx, offset));
            if key < min_key {
                min_key = key;
            }
            if key > max_key {
                max_key = key;
            }
        }

        if !block.keys.is_empty() {
            self.aeris.add_block(min_key, max_key);
        }

        self.total_rows += block.row_count;
        self.block_dirty.mark_block_dirty(block_idx);

        // M2: 算一次缓存到 block 上，避免 estimate_block_size 每次全列扫描
        let col_size: usize = block
            .columns
            .iter()
            .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
            .sum();
        let est_size = col_size + block.keys.len() * 8 + block.deleted.len();
        let mut block = block;
        block.estimated_size = est_size;

        self.tiered.register_hot(block_idx, est_size);
        self.blocks.push(block);
        self.maybe_rebalance();
    }

    /// P9+R1+R2+B8: register 只做 O(blocks) 的 aeris/dirty/push
    /// B8: 大批量（≥8192 行）跳过 register_hot + maybe_rebalance，数据默认 cold tier
    ///     不进 hot LRU，避免百万行瞬间撑爆 hot 后又被 demote 回来
    pub(super) fn register_blocks_batch(&mut self, blocks: Vec<super::pax_blocks::PaxBlock>) {
        let total_rows: usize = blocks.iter().map(|b| b.row_count).sum();
        let skip_hot = total_rows >= 8192;

        for (rel_idx, block) in blocks.iter().enumerate() {
            let block_idx = self.blocks.len() + rel_idx;

            // W6: min/max 单遍 + R2: aeris 批量化
            if !block.keys.is_empty() {
                let mut min_key = i64::MAX;
                let mut max_key = i64::MIN;
                for &k in &block.keys {
                    if k < min_key { min_key = k; }
                    if k > max_key { max_key = k; }
                }
                self.aeris.add_block(min_key, max_key);
            }

            self.total_rows += block.row_count;
            self.block_dirty.mark_block_dirty(block_idx);

            // B8: 大批量跳过 hot tier（数据在 blocks 数组中，查询通过 key_index 直接定位）
            if !skip_hot {
                let col_size: usize = block
                    .columns
                    .iter()
                    .map(|c| c.data.len() * 12 + c.null_bitmap.len() + 64)
                    .sum();
                let est_size = col_size + block.keys.len() * 8 + block.deleted.len();
                self.tiered.register_hot(block_idx, est_size);
            }
        }

        // push blocks（设置 estimated_size）
        let mut blocks = blocks;
        // B11: estimated_size 已在 build 阶段 fuse，此处无需重算
        self.blocks.append(&mut blocks);

        // R1: rebalance 只调一次（B8: 大批量跳过 rebalance，因为没进 hot 就不需要 demote）
        if !skip_hot {
            self.maybe_rebalance();
        }
    }

    /// Flush compact buffer → column block（CompactValue 直通 typed buffer）
    pub fn flush_buffer_compact(&mut self) {
        if self.buffer_compact.is_empty() {
            return;
        }
        let rows = std::mem::take(&mut self.buffer_compact);
        let block = Self::build_block_from_compact_values(&rows, &self.field_names, &self.field_types);
        self.register_block(block);
    }

    /// 批量插入并一次性旋转（百万级快速路径，fork-join 并行构建）
    ///
    /// 满载 chunk 直接从 CompactValue 构建二进制（零 ColumnValue），
    /// 剩余 < BLOCK_SIZE 行转 ColumnValue 存入 buffer_compact（查询路径需要）。
    pub fn insert_compact_batch(&mut self, rows: Vec<(i64, Vec<CompactValue>)>) {
        if rows.is_empty() {
            return;
        }
        self.dirty.mark_all_dirty();

        // 满载 chunk 直接构建二进制（跳过 ColumnValue，跳过 buffer_compact）
        let mut chunks: Vec<Vec<(i64, Vec<CompactValue>)>> = Vec::new();
        let mut rows = rows;
        while rows.len() >= BLOCK_SIZE {
            chunks.push(rows.drain(..BLOCK_SIZE).collect());
        }
        // rows 里只剩 < BLOCK_SIZE 的 remainder

        // fork-join：chunk 数超阈值时并行构建，再串行注册
        if !chunks.is_empty() {
            let threshold = adaptive_threshold();
            if chunks.len() >= threshold {
                let field_names = &self.field_names;
                let field_types = &self.field_types;
                let built: Vec<_> = chunks
                    .par_iter()
                    .map(|chunk| Self::build_block_from_compact_values(chunk, field_names, field_types))
                    .collect();
                for block in built {
                    self.register_block(block);
                }
            } else {
                for chunk in &chunks {
                    let block = Self::build_block_from_compact_values(chunk, &self.field_names, &self.field_types);
                    self.register_block(block);
                }
            }
        }

        // 剩余 < BLOCK_SIZE 行：直接存入 buffer_compact（零转换）
        for (key, values) in rows {
            self.buffer_compact.push((key, values));
        }
    }

    /// Flush JSON buffer → column block（复用 register_block，消除重复逻辑）
    pub fn flush_buffer(&mut self) {
        if self.buffer.is_empty() {
            return;
        }
        let block = Self::build_block_from_values(&self.buffer, &self.field_names, &self.field_types);
        self.register_block(block);
        self.buffer.clear();
    }
}
