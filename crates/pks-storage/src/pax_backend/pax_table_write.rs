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

use pks_common::entity::FieldType;
use pks_bitcask::bloom::FieldBloomFilters;
use crate::columnar_store::BLOCK_SIZE;
use crate::columnar_store::types::{ColumnValue, TypedColumn, VarLenBuffer};
use crate::columnar_store::zone_map::ZoneMap;
use crate::pax_parallel::adaptive_threshold;
use crate::pax_backend::sharded_key_index::ShardedKeyIndex;
use pks_common::value::CompactValue;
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
#[derive(Clone, Copy, PartialEq, Debug)]
/// 列物理类型（plan33 起对 rotation_cluster 可见：提键器按此镜像布局）
pub(crate) enum ColKind {
    I64,
    F64,
    Bool,
    Str,
}

/// Date/Timestamp 列的字符串边界转换目标（build_gen_col_temporal 用）。
#[derive(Clone, Copy)]
pub(crate) enum TemporalKind {
    Date,
    /// Time 列（当天微秒整型存储；字符串字面量按 time_str_to_us 边界转换）
    Time,
    Timestamp,
}

/// 列累加器：在 build_block_from_raw 的单遍扫描中按列收集 typed buffer + min/max
enum ColAcc {
    I64(Vec<i64>, i64, i64),
    F64(Vec<f64>, f64, f64),
    Bool(Vec<bool>),
    Str(VarLenBuffer),
}

impl ColKind {
    /// 从 schema 的 FieldType 推断（零扫描，直接 match）
    #[inline]
    pub(crate) fn from_field_type(ft: &FieldType) -> Self {
        match ft {
            FieldType::F64 => ColKind::F64,
            FieldType::Bool => ColKind::Bool,
            FieldType::String
            | FieldType::Bytes
            | FieldType::Json
            | FieldType::Enum { .. }
            | FieldType::Array { .. }
            | FieldType::Struct { .. } => ColKind::Str,
            // Decimal → Str 列：decimal 全链路以字符串形态流转（JSON 写入 "1234.56" /
            // DSQP 读回字符串 / arrow_conv VarStr→parse_decimal_to_i128→Decimal128Array）。
            // 若归 I64 列，"250.00".parse::<i64>() 失败 → unwrap_or(0) 静默清零（2026-08-21 TPC-H 实锤）。
            FieldType::Decimal { .. } => ColKind::Str,
            // I64/Serial/Date/Timestamp/Uuid → 整数存储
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

// ========================================================================
// Vec<Value> → typed buffer 列构建器（schema 驱动，零 ColumnValue 中转）
// ========================================================================

/// 单列构建分发：按 schema 推断的 ColKind 调用对应 typed 构建器（零推断一遍扫描）。
fn build_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    field_name: &str,
    field_types: &[FieldType],
    bloom: &mut FieldBloomFilters,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let kind = if let Some(ft) = field_types.get(col_idx) {
        ColKind::from_field_type(ft)
    } else {
        ColKind::I64
    };
    // D9（plan54 v3.4）专属 TypedColumn 直通：Date/Time/Timestamp/Uuid/Vector
    // 不再压进 ColKind 漏斗（此前产物 I64(0)/抹掉专属物理标签）。帧写侧
    // typed_fixed_raw 的专属分派（Date→PHYS_DATE 4B / Time→PHYS_TIME 8B /
    // Timestamp→PHYS_TIMESTAMP 8B / Uuid→PHYS_UUID 16B）与读回臂本就闭环，
    // 本分派只把漏斗抹掉的标签还原。转换函数与原 ColKind::I64 temporal
    // 特例同源（ExtendedValue），值字节零漂移；脏值标 null 不静默清零。
    // 注意：ColKind::from_field_type 保持原语义不扩变体——V2/V3 二进制
    // 载荷路径（build_block_from_raw）按 ColKind 宽度表解码存量数据，
    // 枚举扩变体属线格式耦合改动，随 batch-4 版本门控一并做（plan54 D9
    // 第二阶段）。
    if let Some(ft) = field_types.get(col_idx) {
        match ft {
            FieldType::Date | FieldType::Time | FieldType::Timestamp => {
                let temporal = match ft {
                    FieldType::Date => TemporalKind::Date,
                    FieldType::Time => TemporalKind::Time,
                    _ => TemporalKind::Timestamp,
                };
                return build_typed_temporal_value_column(rows, col_idx, temporal, null_bitmap);
            }
            FieldType::Uuid => {
                return build_uuid_value_column(rows, col_idx, null_bitmap);
            }
            FieldType::Vector { .. } => {
                return build_vector_value_column(rows, col_idx, null_bitmap);
            }
            _ => {}
        }
    }
    match kind {
        ColKind::I64 => {
            // （D9 后 Date/Time/Timestamp 已在前置分派走 build_typed_temporal_
            // value_column，本臂仅剩真正的整数列：I64/Serial/数字兜底）
            build_i64_value_column(rows, col_idx, null_bitmap)
        }
        ColKind::F64 => build_f64_value_column(rows, col_idx, null_bitmap),
        ColKind::Bool => build_bool_value_column(rows, col_idx, null_bitmap),
        ColKind::Str => {
            // Decimal 列特殊处理：parse 一次存 i128（不走 Str 文本管道）
            let is_decimal = field_types
                .get(col_idx)
                .is_some_and(|ft| matches!(ft, FieldType::Decimal { .. }));
            if is_decimal {
                let scale = match field_types.get(col_idx) {
                    Some(FieldType::Decimal { scale, .. }) => *scale,
                    _ => 0,
                };
                build_decimal_value_column(rows, col_idx, scale, null_bitmap)
            } else {
                build_str_value_column(rows, col_idx, field_name, bloom, null_bitmap)
            }
        }
    }
}

/// I64 列：Number→i64，String→parse，Bool→0/1，Null/缺省置 0 并标 null。
fn build_i64_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        match values.get(col_idx) {
            Some(Value::Number(n)) => buf.push(n.as_i64().unwrap_or(0)),
            Some(Value::Null) | None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(0);
            }
            Some(Value::String(s)) => buf.push(s.parse::<i64>().unwrap_or(0)),
            Some(Value::Bool(b)) => buf.push(if *b { 1 } else { 0 }),
            _ => buf.push(0),
        }
    }
    TypedColumn::I64(std::sync::Arc::new(buf))
}

/// JSON 路径 I64 列的 temporal 边界转换（第 56 轮 cranlogs 实锤修复）。
///
/// Date/Time/Timestamp 列在 ColKind 映射下归 I64 列，但 JSON 写入携带的是
/// ISO 字符串（"2013-06-15"）——`build_i64_value_column` 的
/// `s.parse::<i64>().unwrap_or(0)` 会把解析失败静默清零（1970-01-01 根因）。
/// CompactValue 路径已有 `build_gen_col_temporal`（2026-09-13 qualify power
/// 修复），本函数补齐 JSON 路径的同构转换：ISO 串 → days/us/secs。
/// 解析失败的脏值与 CompactValue 路径同语义：标 null 位（不静默清零）。
fn build_i64_temporal_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    kind: TemporalKind,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    use pks_common::entity::extended_types::ExtendedValue;
    let parse = |s: &str| -> Option<i64> {
        match kind {
            TemporalKind::Date => ExtendedValue::iso_date_to_days(s).map(|d| d as i64),
            TemporalKind::Time => ExtendedValue::time_str_to_us(s),
            TemporalKind::Timestamp => ExtendedValue::iso_ts_to_secs(s),
        }
    };
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        match values.get(col_idx) {
            Some(Value::Number(n)) => buf.push(n.as_i64().unwrap_or(0)),
            Some(Value::Null) | None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(0);
            }
            Some(Value::String(s)) => match parse(s) {
                Some(v) => buf.push(v),
                None => {
                    // 脏值（非法 ISO 形态）标 null——与 CompactValue 路径
                    // build_gen_col_temporal 的 to_i64→None 同语义
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    buf.push(0);
                }
            },
            Some(Value::Bool(b)) => buf.push(if *b { 1 } else { 0 }),
            _ => buf.push(0),
        }
    }
    TypedColumn::I64(std::sync::Arc::new(buf))
}

/// D9（plan54 v3.4）：JSON 行写路径 temporal 专属 TypedColumn 构建。
/// 与 [build_i64_temporal_value_column]（I64 承载时期）转换同源——Date→
/// epoch days（i32）/ Time→当天微秒（i64）/ Timestamp→epoch 秒（i64），
/// 仅产物从 TypedColumn::I64 升级为专属变体（落盘 PHYS 5/6/7 专属标签，
/// 对齐旋转路径 typed_fixed_raw 分派）。值转换逻辑保持逐行复制（含
/// Number 透传 / ISO 串边界转换 / 脏值标 null），避免 in-place 重写引入
/// 行为漂移。
fn build_typed_temporal_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    kind: TemporalKind,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    use pks_common::entity::extended_types::ExtendedValue;
    let parse = |s: &str| -> Option<i64> {
        match kind {
            TemporalKind::Date => ExtendedValue::iso_date_to_days(s).map(|d| d as i64),
            TemporalKind::Time => ExtendedValue::time_str_to_us(s),
            TemporalKind::Timestamp => ExtendedValue::iso_ts_to_secs(s),
        }
    };
    let mut days: Vec<i32> = Vec::new();
    let mut i64s: Vec<i64> = Vec::new();
    let want_days = matches!(kind, TemporalKind::Date);
    if want_days {
        days.reserve(rows.len());
    } else {
        i64s.reserve(rows.len());
    }
    for (i, (_, values)) in rows.iter().enumerate() {
        let v: Option<i64> = match values.get(col_idx) {
            Some(Value::Number(n)) => n.as_i64(),
            Some(Value::Null) | None => None,
            Some(Value::String(s)) => parse(s),
            Some(Value::Bool(b)) => Some(if *b { 1 } else { 0 }),
            _ => None,
        };
        match (v, want_days) {
            (Some(x), true) => days.push(x as i32),
            (Some(x), false) => i64s.push(x),
            (None, _) => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                if want_days {
                    days.push(0);
                } else {
                    i64s.push(0);
                }
            }
        }
    }
    match kind {
        TemporalKind::Date => TypedColumn::Date(std::sync::Arc::new(days)),
        TemporalKind::Time => TypedColumn::Time(std::sync::Arc::new(i64s)),
        TemporalKind::Timestamp => TypedColumn::Timestamp(std::sync::Arc::new(i64s)),
    }
}

/// D9（plan54 v3.4）：JSON 行写路径 UUID 专属构建（u128 承载）。
/// 字符串形态（"xxxxxxxx-xxxx-..."/无连字符 32 hex）经 ExtendedValue::uuid
/// 解析 [u8;16] → u128（大端序读，与读侧 `{:032x}` 格式化互逆）；数字形态
/// 不合法（JSON number 承载不了 128 位）标 null；与旧行为（I64 列 +
/// `parse::<i64>` 失败清零）相比：合法 UUID 不再被清零，脏值从静默 0 变
/// null 标记。
fn build_uuid_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    use pks_common::entity::extended_types::ExtendedValue;
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        let v: Option<u128> = match values.get(col_idx) {
            Some(Value::String(s)) => match ExtendedValue::uuid(s) {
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
                buf.push(0);
            }
        }
    }
    TypedColumn::Uuid(buf)
}

/// D9（plan54 v3.4）：JSON 行写路径向量专属构建。
/// JSON 数组形态（[0.1, 0.2, …]）逐元素 as_f64→f32；维度不齐/元素非法/
/// 非数组脏值整行标 null（与 from_values::fill_vector 的"响亮失败留给
/// 上游 schema 校验"口径一致：列内不静默填充）。此前 Vector 列落
/// `_ => ColKind::I64`——JSON 直写向量列被当 I64 列处理（垃圾路径，
/// plan54 §4.1 D9 实锤）。
fn build_vector_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf: Vec<Box<[f32]>> = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        let v: Option<Box<[f32]>> = match values.get(col_idx) {
            Some(Value::Array(arr)) => {
                let dims_ok = arr.iter().all(|e| e.as_f64().is_some());
                if dims_ok {
                    Some(arr.iter().map(|e| e.as_f64().unwrap_or(0.0) as f32).collect())
                } else {
                    None
                }
            }
            _ => None,
        };
        match v {
            Some(f32s) => buf.push(f32s),
            None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(Box::from([] as [f32; 0]));
            }
        }
    }
    TypedColumn::Vector(std::sync::Arc::new(buf))
}
fn build_f64_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        match values.get(col_idx) {
            Some(Value::Number(n)) => buf.push(n.as_f64().unwrap_or(0.0)),
            Some(Value::Null) | None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(0.0);
            }
            Some(Value::String(s)) => buf.push(s.parse::<f64>().unwrap_or(0.0)),
            Some(Value::Bool(b)) => buf.push(if *b { 1.0 } else { 0.0 }),
            _ => buf.push(0.0),
        }
    }
    TypedColumn::F64(std::sync::Arc::new(buf))
}

/// Bool 列：Bool→bool，Number→!=0，String→"true"/"1"，Null/缺省置 false 并标 null。
fn build_bool_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        match values.get(col_idx) {
            Some(Value::Bool(b)) => buf.push(*b),
            Some(Value::Null) | None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(false);
            }
            Some(Value::Number(n)) => buf.push(n.as_i64().map(|x| x != 0).unwrap_or(false)),
            Some(Value::String(s)) => buf.push(s == "true" || s == "1"),
            _ => buf.push(false),
        }
    }
    TypedColumn::Bool(std::sync::Arc::new(buf))
}

/// Str 列：写入 VarLenBuffer + bloom 过滤器，Null/缺省标 null 并写空字节。
fn build_str_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    field_name: &str,
    bloom: &mut FieldBloomFilters,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = VarLenBuffer::with_capacity(rows.len());
    let bf = bloom.get_or_create(field_name, rows.len() as u32);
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
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(&[]);
            }
            Some(other) => {
                let s = other.to_string();
                bf.insert_str(&s);
                buf.push_string(s);
            }
        }
    }
    TypedColumn::Str(std::sync::Arc::new(buf))
}

/// Decimal 列：从 Vec<Value> 解析一次存 i128（schema 驱动，零推断）。
fn build_decimal_value_column(
    rows: &[(i64, Vec<Value>)],
    col_idx: usize,
    scale: u8,
    null_bitmap: &mut [bool],
) -> TypedColumn {
    let mut buf = Vec::with_capacity(rows.len());
    for (i, (_, values)) in rows.iter().enumerate() {
        // 统一取文本形态 parse（Number 不走 as_f64 保精度）；
        // 脏值（parse 失败）置 null 位而非静默 0.00（与 Arrow 出口语义一致）
        let text: Option<std::borrow::Cow<'_, str>> = match values.get(col_idx) {
            Some(Value::String(s)) => Some(std::borrow::Cow::Borrowed(s.as_str())),
            Some(v @ (Value::Number(_) | Value::Bool(_))) => {
                Some(std::borrow::Cow::Owned(v.to_string()))
            }
            _ => None, // Null / 缺列 / Array / Object 等非数值形态
        };
        match text.and_then(|t| {
            pks_common::decimal::parse_decimal_to_i128(&t, scale)
        }) {
            Some(raw) => buf.push(raw),
            None => {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                buf.push(0);
            }
        }
    }
    TypedColumn::Decimal128(std::sync::Arc::new(buf), scale)
}

// ========================================================================
// TypedColumnSlice → typed buffer 列构建器（零 CompactValue，纯 memcpy + min/max）
// ========================================================================

/// I64 列 fuse 构建：memcpy + 单遍 min/max；非空时附 zone_map。
fn build_typed_i64_column(data: &[i64]) -> (TypedColumn, Option<ZoneMap>) {
    let mut buf = Vec::with_capacity(data.len());
    let mut min_v = i64::MAX;
    let mut max_v = i64::MIN;
    for &x in data {
        buf.push(x);
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
    }
    let zone_map = if data.is_empty() {
        None
    } else {
        Some(ZoneMap {
            min: ColumnValue::I64(min_v),
            max: ColumnValue::I64(max_v),
            null_count: 0,
            distinct_count: 0,
        })
    };
    (TypedColumn::I64(std::sync::Arc::new(buf)), zone_map)
}

/// F64 列 fuse 构建：memcpy + 单遍 min/max；非空时附 zone_map。
fn build_typed_f64_column(data: &[f64]) -> (TypedColumn, Option<ZoneMap>) {
    let mut buf = Vec::with_capacity(data.len());
    let mut min_v = f64::INFINITY;
    let mut max_v = f64::NEG_INFINITY;
    for &x in data {
        buf.push(x);
        if x < min_v {
            min_v = x;
        }
        if x > max_v {
            max_v = x;
        }
    }
    let zone_map = if data.is_empty() {
        None
    } else {
        Some(ZoneMap {
            min: ColumnValue::F64(min_v),
            max: ColumnValue::F64(max_v),
            null_count: 0,
            distinct_count: 0,
        })
    };
    (TypedColumn::F64(std::sync::Arc::new(buf)), zone_map)
}

/// Str 列构建：写入 VarLenBuffer + bloom 过滤器。
fn build_typed_str_column(
    data: &[&str],
    field_names: &[String],
    col_idx: usize,
    num_rows: usize,
    bloom: &mut FieldBloomFilters,
) -> TypedColumn {
    let mut buf = VarLenBuffer::with_capacity(num_rows);
    let field_name = field_names.get(col_idx).map(|s| s.as_str()).unwrap_or("");
    let bf = bloom.get_or_create(field_name, num_rows as u32);
    for &s in data {
        bf.insert_str(s);
        buf.push(s.as_bytes());
    }
    TypedColumn::Str(std::sync::Arc::new(buf))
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
                        let (data, _zmin, _zmax) =
                            Self::build_gen_col_vector(rows, col_idx, &mut null_bitmap, &mut null_count);
                        col.data = data;
                        col.null_bitmap = null_bitmap;
                        continue;
                    }
                    FieldType::Uuid => {
                        let (data, _zmin, _zmax) =
                            Self::build_gen_col_uuid(rows, col_idx, &mut null_bitmap, &mut null_count);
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
                        None => {
                            Self::build_gen_col_i64(rows, col_idx, &mut null_bitmap, &mut null_count, n)
                        }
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

    /// build_block_generic 辅助：Decimal 列构建（parse 一次存 i128 + 数值 zone map + bloom canonical）。
    fn build_gen_col_decimal<C: AsRef<[CompactValue]>>(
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
        (TypedColumn::Decimal128(std::sync::Arc::new(buf), scale), zone_min, zone_max)
    }

    /// build_block_generic 辅助：Str 列构建（全类型 to_string + bloom fuse；无 zone_map）。
    /// build_block_generic 辅助：Str 列构建 + fuse 字典序 zone map（plan30 补产
    /// ——原返回 Null/Null，generic 旋转路径的块 Str 剪枝静默失效）。null 推空
    /// bytes 占位保行对齐，min/max 按 null_bitmap 跳 null；与 finalize_column
    /// ColAcc::Str 分支同构（两路产出的 zone map 语义一致）。
    #[allow(clippy::type_complexity)]
    fn build_gen_col_str<C: AsRef<[CompactValue]>>(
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
                CompactValue::Decimal128(v, scale) => as_str = Some(
                    std::borrow::Cow::Owned(
                        pks_common::decimal::format_decimal_i128(*v, *scale),
                    ),
                ),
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
    fn build_gen_col_bool<C: AsRef<[CompactValue]>>(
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
        (TypedColumn::Bool(std::sync::Arc::new(buf)), ColumnValue::Null, ColumnValue::Null)
    }

    /// build_block_generic 辅助：F64 列构建（含 B9 fast-path：首非Null为 F64 则纯 F64 提取）。
    fn build_gen_col_f64<C: AsRef<[CompactValue]>>(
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
    fn build_gen_f64_fast<C: AsRef<[CompactValue]>>(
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
    fn build_gen_f64_slow<C: AsRef<[CompactValue]>>(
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

    /// build_block_generic 辅助：I64 列构建（含 B9 fast-path：首非Null为 I64 则纯 I64 提取）。
    /// Date/Timestamp 列构建：I64 直通 + 字符串字面量按 ISO 解析
    /// （Date→days、Timestamp→secs，`ExtendedValue::iso_date_to_days`/
    /// `iso_ts_to_secs`；非法格式标 null 位，与 Decimal 脏值同语义）。
    #[allow(clippy::type_complexity)]
    fn build_gen_col_temporal<C: AsRef<[CompactValue]>>(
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
                        pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s).map(|d| d as i64)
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
                        pks_common::entity::extended_types::ExtendedValue::iso_date_to_days(s.as_str())
                            .map(|d| d as i64)
                    }
                    TemporalKind::Time => {
                        pks_common::entity::extended_types::ExtendedValue::time_str_to_us(s.as_str())
                    }
                    TemporalKind::Timestamp => {
                        pks_common::entity::extended_types::ExtendedValue::iso_ts_to_secs(s.as_str())
                    }
                },
                _ => None,
            }
        };
        let mut min_v = i64::MAX;
        let mut max_v = i64::MIN;
        let (has_data, days, i64s) = {
            // 同一 buffer 逻辑分两个物化面（Date→i32 days；Time/Timestamp→i64）
            let mut days: Vec<i32> = Vec::with_capacity(if matches!(kind, TemporalKind::Date) { n } else { 0 });
            let mut i64s: Vec<i64> = Vec::with_capacity(if matches!(kind, TemporalKind::Date) { 0 } else { n });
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
                TemporalKind::Time => (
                    ColumnValue::Time(min_v),
                    ColumnValue::Time(max_v),
                ),
                TemporalKind::Timestamp => (
                    ColumnValue::Timestamp(min_v),
                    ColumnValue::Timestamp(max_v),
                ),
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
    fn build_gen_col_vector<C: AsRef<[CompactValue]>>(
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
    fn build_gen_col_uuid<C: AsRef<[CompactValue]>>(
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
        (
            TypedColumn::Uuid(buf),
            ColumnValue::Null,
            ColumnValue::Null,
        )
    }

    fn build_gen_col_i64<C: AsRef<[CompactValue]>>(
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
    fn build_gen_i64_fast<C: AsRef<[CompactValue]>>(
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
    fn build_gen_i64_slow<C: AsRef<[CompactValue]>>(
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
    fn build_block_from_raw(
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
                let ColAcc::Str(buf) = acc else { unreachable!() };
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
                let zone_min = min_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
                let zone_max = max_v.map_or(ColumnValue::Null, |v| ColumnValue::Decimal128(v, scale));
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
    fn alloc_accs(num_cols: usize, num_rows: usize, col_kinds: &[ColKind]) -> Vec<ColAcc> {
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
    fn fill_null_row(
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
    fn push_null(acc: &mut ColAcc) {
        match acc {
            ColAcc::I64(a, _, _) => a.push(0),
            ColAcc::F64(a, _, _) => a.push(0.0),
            ColAcc::Bool(a) => a.push(false),
            ColAcc::Str(a) => a.push(&[]),
        }
    }

    /// Finalize: 将累加器写入列，fuse zone_map + bloom（build_block_from_raw 辅助）
    fn finalize_column(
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
                        (Some(a), Some(b)) => (ColumnValue::Str(a.into()), ColumnValue::Str(b.into())),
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

    /// 快路径：全字段 present + 全定长 → unsafe 裸读（build_block_from_raw 辅助）
    /// 返回 true 表示已处理该行（调用方应 continue），false 表示降级 slow path。
    /// 复杂度来自 8 参数的列解码分发（tag_off/plen/null_bitmaps/accs 强关联）。
    #[allow(clippy::too_many_arguments)]
    fn try_fast_path_decode(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        col_kinds: &[ColKind],
        max_fields: usize,
        tagged: bool,
    ) -> bool {
        let tag_off = if tagged { 1 } else { 0 };
        let expected_payload_len: usize = 8
            + (0..max_fields)
                .map(|fi| match col_kinds[fi] {
                    ColKind::I64 => tag_off + 8,
                    ColKind::F64 => tag_off + 8,
                    ColKind::Bool => tag_off + 1,
                    ColKind::Str => unreachable!(),
                })
                .sum::<usize>();
        if payload.len() < expected_payload_len {
            return false; // 降级 slow path
        }
        let plen = payload.len();
        for (field_idx, &kind) in col_kinds.iter().enumerate().take(max_fields) {
            match kind {
                ColKind::I64 => Self::fast_decode_i64(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::F64 => Self::fast_decode_f64(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::Bool => Self::fast_decode_bool(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::Str => unreachable!(),
            }
        }
        true
    }

    /// 快路径 I64 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x02][8B XOR 编码] → XOR 0x8000000000000000 解码
    /// V3(tag_off=0): [8B raw LE] → 直读
    /// 8 参数均为列解码的强关联状态（accs/null_bitmaps/pos），不打包。
    #[allow(clippy::too_many_arguments)]
    fn fast_decode_i64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 8;
        if *pos + field_sz <= plen {
            let encoded =
                unsafe { (payload.as_ptr().add(*pos + tag_off) as *const u64).read_unaligned() };
            // V2: XOR 解码; V3: raw LE 直读
            let val = if tag_off == 1 {
                (encoded ^ 0x8000000000000000) as i64
            } else {
                encoded as i64
            };
            if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] {
                a.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::I64(a, _, _) = &mut accs[field_idx] {
                a.push(0);
            }
        }
    }

    /// 快路径 F64 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x04][8B sign-flip 编码] → XOR sign-flip 解码
    /// V3(tag_off=0): [8B raw IEEE 754] → 直读
    #[allow(clippy::too_many_arguments)]
    fn fast_decode_f64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 8;
        if *pos + field_sz <= plen {
            let raw =
                unsafe { (payload.as_ptr().add(*pos + tag_off) as *const u64).read_unaligned() };
            // V2: XOR sign-flip; V3: raw IEEE 754 bits
            let val = if tag_off == 1 {
                let bits = raw ^ (((raw >> 63).wrapping_sub(1)) | 0x8000000000000000);
                f64::from_bits(bits)
            } else {
                f64::from_bits(raw)
            };
            if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] {
                a.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::F64(a, _, _) = &mut accs[field_idx] {
                a.push(0.0);
            }
        }
    }

    /// 快路径 Bool 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x01][1B value] → skip tag + read 1B
    /// V3(tag_off=0): [1B raw] → 直读
    #[allow(clippy::too_many_arguments)]
    fn fast_decode_bool(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 1;
        if *pos + field_sz <= plen {
            if let ColAcc::Bool(a) = &mut accs[field_idx] {
                a.push(payload[*pos + tag_off] != 0);
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::Bool(a) = &mut accs[field_idx] {
                a.push(false);
            }
        }
    }

    /// 慢路径：逐字段解码（有 null 或变长列），build_block_from_raw 辅助
    /// 复杂度来自 7 参数的字段级解码分发。
    #[allow(clippy::too_many_arguments)]
    fn decode_slow_path_field(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        kind: ColKind,
        tagged: bool,
    ) {
        match kind {
            ColKind::I64 => {
                Self::decode_slow_i64(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::F64 => {
                Self::decode_slow_f64(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::Bool => {
                Self::decode_slow_bool(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::Str => {
                Self::decode_slow_str(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
        }
    }

    /// 慢路径 I64 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [8B raw LE] → 直读
    /// V2(tagged): [tag 0x02][8B XOR 编码] → XOR 0x8000000000000000 解码; 否则回退 CompactValue
    fn decode_slow_i64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        let (acc, min_v, max_v) = if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] {
            (a, min_v, max_v)
        } else {
            unreachable!()
        };
        if !tagged {
            // V3: raw LE 直读，8B
            if let Some(val) = payload
                .get(*pos..*pos + 8)
                .and_then(|s| s.try_into().ok())
                .map(i64::from_le_bytes)
            {
                acc.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
                *pos += 8;
            } else {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                acc.push(0);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x02) && *pos + 9 <= payload.len() {
            // V2: tag 0x02 + 8B XOR 编码
            let encoded = payload
                .get(*pos + 1..*pos + 9)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            let val = (encoded ^ 0x8000000000000000) as i64;
            acc.push(val);
            if val < *min_v {
                *min_v = val;
            }
            if val > *max_v {
                *max_v = val;
            }
            *pos += 9;
        } else if *pos < payload.len() {
            Self::decode_i64_from_compact(
                payload,
                pos,
                acc,
                min_v,
                max_v,
                null_bitmaps,
                field_idx,
                row_idx,
            );
        } else {
            if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                *nb = true;
            }
            acc.push(0);
        }
    }

    /// CompactValue 回退解码 i64（decode_slow_i64 辅助）
    /// 复杂度来自 8 参数的 CompactValue 解析分发。
    #[allow(clippy::too_many_arguments)]
    fn decode_i64_from_compact(
        payload: &[u8],
        pos: &mut usize,
        acc: &mut Vec<i64>,
        min_v: &mut i64,
        max_v: &mut i64,
        null_bitmaps: &mut [Vec<bool>],
        field_idx: usize,
        row_idx: usize,
    ) {
        let (cv, sz) = payload
            .get(*pos..)
            .and_then(pks_common::binary_codec::decode_value_from_bytes)
            .unwrap_or((CompactValue::Null, 0));
        *pos += sz;
        let val = match cv {
            CompactValue::I64(x) => x,
            CompactValue::U64(x) => x as i64,
            CompactValue::F64(x) => x as i64,
            _ => {
                if let Some(nb) =
                    null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                0
            }
        };
        acc.push(val);
        if val < *min_v {
            *min_v = val;
        }
        if val > *max_v {
            *max_v = val;
        }
    }

    /// 慢路径 F64 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [8B raw IEEE 754] → 直读
    /// V2(tagged): [tag 0x04][8B sign-flip 编码] → XOR sign-flip 解码; 否则回退 CompactValue
    /// 复杂度来自 7 参数的多路径解码分发。
    #[allow(clippy::too_many_arguments)]
    fn decode_slow_f64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        let (acc, min_v, max_v) = if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] {
            (a, min_v, max_v)
        } else {
            unreachable!()
        };
        if !tagged {
            // V3: raw IEEE 754 bits，8B
            if let Some(val) = payload
                .get(*pos..*pos + 8)
                .and_then(|s| s.try_into().ok())
                .map(f64::from_le_bytes)
            {
                acc.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
                *pos += 8;
            } else {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                acc.push(0.0);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x04) && *pos + 9 <= payload.len() {
            // V2: tag 0x04 + 8B sign-flip 编码
            let signed_bits = payload
                .get(*pos + 1..*pos + 9)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            let bits = signed_bits ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
            let val = f64::from_bits(bits);
            acc.push(val);
            if val < *min_v {
                *min_v = val;
            }
            if val > *max_v {
                *max_v = val;
            }
            *pos += 9;
        } else if *pos < payload.len() {
            Self::decode_f64_from_compact(
                payload,
                pos,
                acc,
                min_v,
                max_v,
                null_bitmaps,
                field_idx,
                row_idx,
            );
        } else {
            if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                *nb = true;
            }
            acc.push(0.0);
        }
    }

    /// CompactValue 回退解码 f64（decode_slow_f64 辅助）
    #[allow(clippy::too_many_arguments)]
    fn decode_f64_from_compact(
        payload: &[u8],
        pos: &mut usize,
        acc: &mut Vec<f64>,
        min_v: &mut f64,
        max_v: &mut f64,
        null_bitmaps: &mut [Vec<bool>],
        field_idx: usize,
        row_idx: usize,
    ) {
        let (cv, sz) = payload
            .get(*pos..)
            .and_then(pks_common::binary_codec::decode_value_from_bytes)
            .unwrap_or((CompactValue::Null, 0));
        *pos += sz;
        let val = match cv {
            CompactValue::F64(x) => x,
            CompactValue::I64(x) => x as f64,
            CompactValue::U64(x) => x as f64,
            _ => {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                0.0
            }
        };
        acc.push(val);
        if val < *min_v {
            *min_v = val;
        }
        if val > *max_v {
            *max_v = val;
        }
    }

    /// 慢路径 Bool 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [1B raw] → 直读
    /// V2(tagged): [tag 0x01][1B value]; 否则回退 CompactValue
    fn decode_slow_bool(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        use pks_common::binary_codec::decode_value_from_bytes;
        let acc = if let ColAcc::Bool(a) = &mut accs[field_idx] {
            a
        } else {
            return; // 类型不匹配时静默跳过（编码错误无法恢复）
        };
        if !tagged {
            if let Some(&b) = payload.get(*pos) {
                acc.push(b != 0);
                *pos += 1;
            } else {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                acc.push(false);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x01) && *pos + 2 <= payload.len() {
            // V2: tag 0x01 + 1B value
            if let Some(&b) = payload.get(*pos + 1) {
                acc.push(b != 0);
                *pos += 2;
            } else {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                acc.push(false);
            }
        } else if *pos < payload.len() {
            let (cv, sz) = payload
                .get(*pos..)
                .and_then(decode_value_from_bytes)
                .unwrap_or((CompactValue::Null, 0));
            *pos += sz;
            match cv {
                CompactValue::Bool(b) => acc.push(b),
                _ => {
                    if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                        *nb = true;
                    }
                    acc.push(false);
                }
            }
        } else {
            if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                *nb = true;
            }
            acc.push(false);
        }
    }

    /// 慢路径 Str 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [4B len][raw bytes] → 直读
    /// V2(tagged): 回退 CompactValue（String/SmallStr/Json）
    fn decode_slow_str(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        use pks_common::binary_codec::decode_value_from_bytes;
        let acc = if let ColAcc::Str(a) = &mut accs[field_idx] {
            a
        } else {
            return; // 类型不匹配时静默跳过（编码错误无法恢复）
        };
        if !tagged {
            if let Some(len) = payload
                .get(*pos..*pos + 4)
                .and_then(|s| s.try_into().ok())
                .map(u32::from_le_bytes)
                .map(|l| l as usize)
            {
                *pos += 4;
                if let Some(bytes) = payload.get(*pos..*pos + len) {
                    acc.push(bytes);
                    *pos += len;
                } else {
                    if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                        *nb = true;
                    }
                    acc.push(&[]);
                }
            } else {
                if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                    *nb = true;
                }
                acc.push(&[]);
            }
        } else if *pos < payload.len() {
            let (cv, sz) = payload
                .get(*pos..)
                .and_then(decode_value_from_bytes)
                .unwrap_or((CompactValue::Null, 0));
            *pos += sz;
            match cv {
                CompactValue::String(s) => acc.push_string(s),
                CompactValue::SmallStr(s) => acc.push(s.as_str().as_bytes()),
                CompactValue::Json(val) => acc.push_string(val.to_string()),
                _ => {
                    if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                        *nb = true;
                    }
                    acc.push(&[]);
                }
            }
        } else {
            if let Some(nb) = null_bitmaps.get_mut(field_idx).and_then(|nb| nb.get_mut(row_idx)) {
                *nb = true;
            }
            acc.push(&[]);
        }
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
                    if k < min_key {
                        min_key = k;
                    }
                    if k > max_key {
                        max_key = k;
                    }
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
        let block =
            Self::build_block_from_compact_values(&rows, &self.field_names, &self.field_types);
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
                    .map(|chunk| {
                        Self::build_block_from_compact_values(chunk, field_names, field_types)
                    })
                    .collect();
                for block in built {
                    self.register_block(block);
                }
            } else {
                for chunk in &chunks {
                    let block = Self::build_block_from_compact_values(
                        chunk,
                        &self.field_names,
                        &self.field_types,
                    );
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
        let block =
            Self::build_block_from_values(&self.buffer, &self.field_names, &self.field_types);
        self.register_block(block);
        self.buffer.clear();
    }

    /// plan33 W2：按聚类键全表重排（列级，不走行解码）。
    ///
    /// 两遍内存受界重建（2026-08-24 改版，TPCH SF=0.5 实锤教训）：
    /// ① 只物化**键列**生成排序索引（每行 ~32B 定位元组，30M 行 ≈ 1GB）；
    /// ② 旧块/buffer 移交本地 → 按排序序逐行 gather，攒满 BLOCK_SIZE 即建块
    ///    注册。行物化窗口恒为单块（1024 行），峰值内存 = 旧表 + 新表 ≈ 2×。
    /// 首版整表 CompactValue 物化（30M × 16 列 ≈ 16GB+ 额外峰值）在 SF=0.5
    /// 把机器压进换页（B#1 recluster 3454s，orders 7.5M 行仅 93s）乃至直接
    /// OOM 无声死亡（B#3），不可用于生产规模。
    ///
    /// 调用前必须已设 `self.cluster_by`（backend 层 recluster_table 负责
    /// 验证键合法 + 设键）；键为 None 时调用 = 仅按现有键重排（无键则
    /// 无操作）。表锁由调用方持有（独占，backend 层保证）。
    ///
    /// 返回重排存活行数（deleted 行在 gather 处跳过 = 全表压实语义）。
    pub fn recluster_sorted(&mut self) -> usize {
        let Some(key_name) = self.cluster_by.clone() else {
            return 0;
        };
        let Some(key_col) = self.field_index.get(&key_name).copied() else {
            return 0;
        };

        // 1. 键索引：只读键列 + 行定位（内存受界的核心）。
        //    键值 → 可比序（null 尾部稳定；F64/I64/U64 统一 f64 域比较——
        //    重排只求聚类不求精确全序，等值相邻即可）。
        #[derive(Clone, Copy)]
        enum Loc {
            Block(u32, u32),
            Buf(u32),
            BufC(u32),
        }
        let key_of = |v: &CompactValue| -> Option<f64> {
            match v {
                CompactValue::I64(x) => Some(*x as f64),
                CompactValue::U64(x) => Some(*x as f64),
                CompactValue::F64(x) => Some(*x),
                _ => None, // Null/Str/其它 → null 键尾部
            }
        };
        let mut keyed: Vec<(Option<f64>, Loc)> = Vec::new();
        for (bi, block) in self.blocks.iter().enumerate() {
            for off in 0..block.row_count {
                let cv = block
                    .columns
                    .get(key_col)
                    .map(|cb| super::pax_blocks::column_get_compact(cb, off))
                    .unwrap_or(CompactValue::Null);
                keyed.push((key_of(&cv), Loc::Block(bi as u32, off as u32)));
            }
        }
        // buffer（JSON）与 buffer_compact 尾行
        for (i, (_, vals)) in self.buffer.iter().enumerate() {
            let cv = vals
                .get(key_col)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null);
            keyed.push((key_of(&cv), Loc::Buf(i as u32)));
        }
        for (i, (_, cvs)) in self.buffer_compact.iter().enumerate() {
            let cv = cvs.get(key_col).cloned().unwrap_or(CompactValue::Null);
            keyed.push((key_of(&cv), Loc::BufC(i as u32)));
        }
        if keyed.is_empty() {
            return 0;
        }
        // 稳定排序：null 键排尾部（键值相等保持原物理序）
        keyed.sort_by(|a, b| match (&a.0, &b.0) {
            (Some(x), Some(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        });

        // 2. 源移交 + 清旧状态。旧块/buffer 先 take 到本地（gather 仍要读，
        //    函数结束 drop）。tiered/aeris 必须一并重置：旧块的 warm/cold 副本
        //    与 min/max 统计按 block_idx 组织，重排后新块占用相同 idx——若残留，
        //    后续淘汰回提（promote_block/warm_blocks、get_cold_handle→旧文件）
        //    会捞回重排前的旧数据（数据回退）。cold 持久化后端挂在
        //    PaxTable.persistence（不在 TieredStore 内），整替不断链。
        let old_blocks = std::mem::take(&mut self.blocks);
        let old_buffer = std::mem::take(&mut self.buffer);
        let old_buffer_compact = std::mem::take(&mut self.buffer_compact);
        self.key_index = ShardedKeyIndex::new();
        self.total_rows = 0;
        self.block_dirty = crate::pax_incremental::BlockDirtyMap::new();
        self.tiered = crate::tiered_store::TieredStore::with_default();
        self.aeris = crate::aeris_filter::AerisFilter::new();
        self.dirty.mark_all_dirty();

        // 3. 受界重建：按排序序逐行 gather（deleted 行跳过 = 压实不复活），
        //    攒满 BLOCK_SIZE 建块注册；尾批 < BLOCK_SIZE 落 buffer_compact
        //    （与 insert_compact_batch 尾部语义一致）。
        let field_names = self.field_names.clone();
        let field_types = self.field_types.clone();
        let mut batch: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(BLOCK_SIZE);
        let mut live = 0usize;
        for (_, loc) in &keyed {
            let row = match loc {
                Loc::Block(bi, off) => {
                    let block = &old_blocks[*bi as usize];
                    if block.deleted.get(*off as usize).copied().unwrap_or(false) {
                        continue;
                    }
                    let values: Vec<CompactValue> = (0..field_names.len())
                        .map(|ci| {
                            block
                                .columns
                                .get(ci)
                                .map(|cb| {
                                    super::pax_blocks::column_get_compact(cb, *off as usize)
                                })
                                .unwrap_or(CompactValue::Null)
                        })
                        .collect();
                    (block.keys[*off as usize], values)
                }
                Loc::Buf(i) => {
                    let (key, vals) = &old_buffer[*i as usize];
                    let values: Vec<CompactValue> = (0..field_names.len())
                        .map(|ci| {
                            vals.get(ci)
                                .map(|v| CompactValue::from_json_value(v.clone()))
                                .unwrap_or(CompactValue::Null)
                        })
                        .collect();
                    (*key, values)
                }
                Loc::BufC(i) => {
                    let (key, cvs) = &old_buffer_compact[*i as usize];
                    let values: Vec<CompactValue> = (0..field_names.len())
                        .map(|ci| cvs.get(ci).cloned().unwrap_or(CompactValue::Null))
                        .collect();
                    (*key, values)
                }
            };
            batch.push(row);
            live += 1;
            if batch.len() == BLOCK_SIZE {
                let block =
                    Self::build_block_from_compact_values(&batch, &field_names, &field_types);
                self.register_block(block);
                batch.clear();
            }
        }
        self.buffer_compact = batch;
        live
    }
}

#[cfg(test)]
mod pax_write_buffer_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn table_with_rows(n: i64) -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "w".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        let rows: Vec<(i64, Vec<CompactValue>)> = (1..=n)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::I64(i * 10)]))
            .collect();
        t.insert_compact_batch(rows);
        t
    }

    #[test]
    fn flush_buffer_moves_rows_to_blocks() {
        let mut t = table_with_rows(50);
        assert!(!t.buffer.is_empty() || t.blocks.is_empty(), "插入后行在 buffer");
        t.flush_buffer();
        // flush 后行进块（小批量可能并块）
        assert!(t.scan_all().len() >= 50, "flush 不丢行");
    }

    #[test]
    fn flush_empty_buffer_noop() {
        let mut t = table_with_rows(3);
        t.flush_buffer();
        let before = t.blocks.len();
        t.flush_buffer(); // 二次 flush：空 buffer 无操作
        assert_eq!(t.blocks.len(), before);
    }

    #[test]
    fn recluster_without_key_zero() {
        // 无 cluster_by：返回 0 无操作
        let mut t = table_with_rows(5);
        t.flush_buffer();
        assert_eq!(t.recluster_sorted(), 0, "无键 0");
    }

    #[test]
    fn insert_flush_roundtrip_count() {
        let mut t = table_with_rows(100);
        t.flush_buffer();
        assert_eq!(t.scan_all().len(), 100, "百行往返");
        assert_eq!(t.aggregate_count(), 100);
    }
}

#[cfg(test)]
mod pax_write_block_build_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn schema() -> (Vec<String>, Vec<FieldType>) {
        (
            vec!["id".to_string(), "v".to_string()],
            vec![FieldType::I64, FieldType::F64],
        )
    }

    #[test]
    fn build_block_only_shapes() {
        let (names, types) = schema();
        let rows = vec![
            (1, vec![CompactValue::I64(1), CompactValue::F64(1.5)]),
            (2, vec![CompactValue::I64(2), CompactValue::F64(2.5)]),
        ];
        let b = crate::pax_backend::PaxTable::build_block_only(rows, &names, &types);
        assert_eq!(b.row_count, 2);
        assert_eq!(b.keys, vec![1, 2]);
        assert!(b.deleted.iter().all(|d| !d));
    }

    #[test]
    fn build_block_empty_rows_ok() {
        let (names, types) = schema();
        let b = crate::pax_backend::PaxTable::build_block_only(vec![], &names, &types);
        assert_eq!(b.row_count, 0);
        assert!(b.keys.is_empty());
    }

    #[test]
    fn v3_roundtrip_via_raw() {
        // v3（raw LE）与 v2（tag+XOR）双格式：块内数据可读回
        let (names, types) = schema();
        let rows: Vec<(i64, Vec<CompactValue>)> = (1..=5)
            .map(|i| (i, vec![CompactValue::I64(i), CompactValue::F64(i as f64)]))
            .collect();
        let b = crate::pax_backend::PaxTable::build_block_only(rows, &names, &types);
        assert_eq!(b.row_count, 5);
        // scan_rows 全行读回（覆盖 build 正确性）
        let back = b.scan_rows(&names);
        assert_eq!(back.len(), 5);
        assert_eq!(back[0].key, 1);
        assert_eq!(back[4].key, 5);
    }

    #[test]
    fn flush_buffer_compact_noop_on_empty() {
        let entity = EntityDef {
            table_name: "fc".into(),
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        t.flush_buffer_compact(); // 空 compact buffer：无操作不 panic
        assert!(t.scan_all().is_empty());
    }
}

// ═══════════════════════════════════════════════════════════════════════
// plan54 D9 回归（v3.4，2026-09-22）：JSON 行写 / CompactValue 直写两路的
// temporal/Uuid/Vector 专属 TypedColumn 收口。此前两类路径产物均为
// TypedColumn::I64（PHYS_I64(0) 落盘），同列与旋转路径的 PHYS 5/6/7/18 分叉。
// 断言三面：①产物 TypedColumn 变体（帧写侧 typed_fixed_raw 按此分派专属
// PHYS）；②scan_rows 往返值不变（值字节零漂移——D9 只升标签不改值）；
// ③脏值/缺列标 null 不静默清零；④存量 I64(0) 块（升级前写入）仍可读
// （读侧 typed_get_compact 对 I64 列本就解，兼容不破坏）。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod pax_write_d9_typed_column_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn json_block(
        rows: Vec<(i64, Vec<Value>)>,
        names: &[&str],
        types: &[FieldType],
    ) -> super::super::pax_blocks::PaxBlock {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        crate::pax_backend::PaxTable::build_block_from_values(&rows, &names, types)
    }

    fn compact_block(
        rows: Vec<(i64, Vec<CompactValue>)>,
        names: &[&str],
        types: &[FieldType],
    ) -> super::super::pax_blocks::PaxBlock {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        crate::pax_backend::PaxTable::build_block_only(rows, &names, types)
    }

    fn col0(b: &super::super::pax_blocks::PaxBlock) -> &TypedColumn {
        &b.columns[0].data
    }

    fn nulls0(b: &super::super::pax_blocks::PaxBlock) -> &[bool] {
        &b.columns[0].null_bitmap
    }

    /// JSON 路径：Date 列 ISO 串 → TypedColumn::Date（days），脏值标 null。
    #[test]
    fn d9_json_date_typed_column() {
        let b = json_block(
            vec![
                (1, vec![serde_json::json!("2013-06-15")]),
                (2, vec![serde_json::json!("2024-02-29")]),
                (3, vec![serde_json::json!("not-a-date")]),
                (4, vec![serde_json::Value::Null]),
            ],
            &["d"],
            &[FieldType::Date],
        );
        match col0(&b) {
            TypedColumn::Date(v) => {
                // epoch days 口径（node Date.UTC 实证，与既有 temporal 测试同源）
                assert_eq!(v[0], 15_871);
                assert_eq!(v[1], 19_782); // 2024-02-29
                assert_eq!(v[2], 0);
                assert_eq!(v[3], 0);
            }
            other => panic!("期望 Date 列，实际 {other:?}"),
        }
        assert_eq!(nulls0(&b), &[false, false, true, true], "脏值/缺省标 null");
    }

    /// JSON 路径：Time/Timestamp 列 → 专属 TypedColumn（us / secs）。
    #[test]
    fn d9_json_time_timestamp_typed_column() {
        let b = json_block(
            vec![
                (1, vec![serde_json::json!("12:30:00")]),
                (2, vec![serde_json::json!("23:59:59.5")]),
            ],
            &["t"],
            &[FieldType::Time],
        );
        match col0(&b) {
            TypedColumn::Time(v) => {
                assert_eq!(v[0], 45_000_000_000, "12:30:00 → us");
                assert_eq!(v[1], 86_399_500_000, "23:59:59.5 → us（%.f 毫秒，node 实证）");
            }
            other => panic!("期望 Time 列，实际 {other:?}"),
        }
        let b2 = json_block(
            vec![
                (1, vec![serde_json::json!("2019-01-02 03:04:05")]),
                (2, vec![serde_json::json!(1_546_000_000)]),
            ],
            &["ts"],
            &[FieldType::Timestamp],
        );
        match col0(&b2) {
            TypedColumn::Timestamp(v) => {
                assert_eq!(v[0], 1_546_398_245, "ISO 串 → epoch secs（与旧口径同值）");
                assert_eq!(v[1], 1_546_000_000, "Number 直通");
            }
            other => panic!("期望 Timestamp 列，实际 {other:?}"),
        }
    }

    /// JSON 路径：Uuid 列 → TypedColumn::Uuid（u128），非法串标 null。
    #[test]
    fn d9_json_uuid_typed_column() {
        let b = json_block(
            vec![
                (1, vec![serde_json::json!("550e8400-e29b-41d4-a716-446655440000")]),
                (2, vec![serde_json::json!("zzz")]),
            ],
            &["u"],
            &[FieldType::Uuid],
        );
        match col0(&b) {
            TypedColumn::Uuid(v) => {
                assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128);
                assert_eq!(v[1], 0);
            }
            other => panic!("期望 Uuid 列，实际 {other:?}"),
        }
        assert!(nulls0(&b)[1], "非法 UUID 标 null");
    }

    /// JSON 路径：Vector 列 JSON 数组 → TypedColumn::Vector（f32），
    /// 非数组脏值标 null（不再落 I64 垃圾路径）。
    #[test]
    fn d9_json_vector_typed_column() {
        let b = json_block(
            vec![
                (1, vec![serde_json::json!([0.5, -1.0, 2.0])]),
                (2, vec![serde_json::json!([1.0, 2.0, 3.0])]),
                (3, vec![serde_json::json!("garbage")]),
            ],
            &["v"],
            &[FieldType::Vector { dim: 3 }],
        );
        match col0(&b) {
            TypedColumn::Vector(v) => {
                assert_eq!(&*v[0], &[0.5f32, -1.0, 2.0]);
                assert_eq!(&*v[1], &[1.0f32, 2.0, 3.0]);
                assert!(v[2].is_empty(), "脏值空 Box 占位");
            }
            other => panic!("期望 Vector 列，实际 {other:?}"),
        }
        assert_eq!(nulls0(&b), &[false, false, true]);
    }

    /// CompactValue 路径：temporal 列 → 专属 TypedColumn + zone_map 专属变体
    /// （signed_int_of 已覆盖三族，剪枝从 rank 放行变 i128 精确比）。
    #[test]
    fn d9_compact_temporal_typed_column_and_zone() {
        let rows = vec![
            (1, vec![CompactValue::SmallStr(pks_common::value::SmallStr::new("2019-01-02").unwrap())]),
            (2, vec![CompactValue::SmallStr(pks_common::value::SmallStr::new("2020-03-04").unwrap())]),
        ];
        let b = compact_block(rows, &["d"], &[FieldType::Date]);
        match col0(&b) {
            TypedColumn::Date(v) => {
                assert_eq!(v[0], 17_898); // 2019-01-02
                assert_eq!(v[1], 18_325); // 2020-03-04
            }
            other => panic!("期望 Date 列，实际 {other:?}"),
        }
        let zm = b.columns[0].zone_map.as_ref().expect("Date 列应有 zone_map");
        match (&zm.min, &zm.max) {
            (pks_common::column_value::ColumnValue::Date(lo), pks_common::column_value::ColumnValue::Date(hi)) => {
                assert_eq!((*lo, *hi), (17_898, 18_325), "zone 专属变体 Date");
            }
            (lo, hi) => panic!("期望 Date zone 变体，实际 {lo:?}/{hi:?}"),
        }
    }

    /// CompactValue 路径：Vector 直通 + Uuid 字符串解析 + 非法值标 null。
    #[test]
    fn d9_compact_vector_uuid_typed_column() {
        let rows = vec![
            (
                1,
                vec![CompactValue::Vector(Box::new([1.0f32, 2.0]))],
            ),
            (2, vec![CompactValue::I64(999)]), // 类型错位 → null（不静默转）
        ];
        let b = compact_block(rows, &["v"], &[FieldType::Vector { dim: 2 }]);
        match col0(&b) {
            TypedColumn::Vector(v) => {
                assert_eq!(&*v[0], &[1.0f32, 2.0]);
                assert!(v[1].is_empty());
            }
            other => panic!("期望 Vector 列，实际 {other:?}"),
        }
        assert!(nulls0(&b)[1], "类型错位标 null");

        let rows2 = vec![(
            1,
            // UUID 文本 36 字符（带连字符）> SmallStr 22B 内联上限——bitcask
            // scan 物化产出的是 CompactValue::String（堆串），本测试同构。
            // SmallStr 形态（≤22B，如无连字符 32hex 也 32>22 装不下）实际
            // 装不下合法 UUID，build_gen_col_uuid 的 SmallStr 臂按防御保留。
            vec![CompactValue::String(
                "550e8400-e29b-41d4-a716-446655440000".to_string(),
            )],
        )];
        let b2 = compact_block(rows2, &["u"], &[FieldType::Uuid]);
        match col0(&b2) {
            TypedColumn::Uuid(v) => assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128),
            other => panic!("期望 Uuid 列，实际 {other:?}"),
        }
    }

    /// scan_rows 往返：值语义零漂移（Date 读回 I64(days)，与升级前 JSON
    /// 路径的 temporal 值同口径——typed_get_compact 对专属变体产 I64）。
    #[test]
    fn d9_scan_roundtrip_value_semantics_unchanged() {
        let b = json_block(
            vec![
                (1, vec![serde_json::json!("2019-01-02")]),
                (2, vec![serde_json::json!("2020-03-04")]),
            ],
            &["d"],
            &[FieldType::Date],
        );
        let names = vec!["d".to_string()];
        let back = b.scan_rows(&names);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].values[0], CompactValue::I64(17_898));
        assert_eq!(back[1].values[0], CompactValue::I64(18_325));
    }

    /// 存量兼容：升级前写入的 I64 承载 Date 列（手构 TypedColumn::I64 +
    /// FieldType::Date schema）读回仍解——读侧 typed_get_compact 按
    /// TypedColumn 变体分派，I64 列照旧产 CompactValue::I64。
    #[test]
    fn d9_legacy_i64_date_block_still_readable() {
        let mut b = super::super::pax_blocks::PaxBlock::new(1);
        b.row_count = 2;
        b.keys = vec![1, 2];
        b.deleted = vec![false, false];
        b.columns[0].row_count = 2;
        b.columns[0].data =
            TypedColumn::I64(std::sync::Arc::new(vec![17_898, 18_325]));
        b.columns[0].null_bitmap = vec![false, false];
        let names = vec!["d".to_string()];
        let back = b.scan_rows(&names);
        assert_eq!(back[0].values[0], CompactValue::I64(17_898), "存量 I64 块读回不坏");
    }

    /// v5 落盘往返（D9 实锤"重启读回不坏"）：JSON 写产专属 TypedColumn →
    /// PaxBlock → build_v5_frame 走专属车道（Date→PHYS_DATE fixed / Vector→
    /// enc12 VECTOR）→ v5 列帧读回 → TypedColumn 变体 + 值级一致。
    /// Date 尾数丢失回归：D9 前 JSON 路径落 I64(0)，与旋转路径同列双 PHYS
    /// 分叉（plan54 §2.3 D7 表）；本测试钉死统一后的专属车道。
    #[test]
    fn d9_v5_frame_roundtrip_typed_columns() {
        use crate::pax_backend::utils::pax_io_v5::{build_v5_frame, read_column_block_v5_from_slice};

        // Date：JSON 写 → 专属 TypedColumn::Date → fixed 车道（PHYS_DATE 4B）
        let jb = json_block(
            vec![
                (1, vec![serde_json::json!("2019-01-02")]),
                (2, vec![serde_json::json!("2020-03-04")]),
            ],
            &["d"],
            &[FieldType::Date],
        );
        let mut col = crate::columnar_store::ColumnBlock::from_values(
            vec![pks_common::column_value::ColumnValue::Null; 0],
        );
        col.data = jb.columns[0].data.clone();
        col.row_count = 2;
        col.null_bitmap = jb.columns[0].null_bitmap.clone();
        col.finalize();
        let frame = build_v5_frame(&col).expect("date frame");
        let (back, _) = read_column_block_v5_from_slice(&frame).expect("date read back");
        match &back.data {
            TypedColumn::Date(v) => assert_eq!(&**v, &[17_898, 18_325], "Date 值级往返"),
            other => panic!("期望 Date，得到 {other:?}"),
        }

        // Vector：JSON 数组写 → TypedColumn::Vector → enc12 VECTOR 车道
        let vb = json_block(
            vec![
                (1, vec![serde_json::json!([1.0, 2.0, 3.0])]),
                (2, vec![serde_json::json!([4.0, 5.0, 6.0])]),
            ],
            &["v"],
            &[FieldType::Vector { dim: 3 }],
        );
        let mut vcol = crate::columnar_store::ColumnBlock::from_values(
            vec![pks_common::column_value::ColumnValue::Null; 0],
        );
        vcol.data = vb.columns[0].data.clone();
        vcol.row_count = 2;
        vcol.null_bitmap = vb.columns[0].null_bitmap.clone();
        vcol.finalize();
        let vframe = build_v5_frame(&vcol).expect("vector frame");
        let (vback, _) = read_column_block_v5_from_slice(&vframe).expect("vector read back");
        match &vback.data {
            TypedColumn::Vector(v) => {
                assert_eq!(&*v[0], &[1.0f32, 2.0, 3.0]);
                assert_eq!(&*v[1], &[4.0f32, 5.0, 6.0]);
            }
            other => panic!("期望 Vector，得到 {other:?}"),
        }

        // Uuid：JSON 写 → TypedColumn::Uuid → fixed 车道（PHYS_UUID 16B）
        let ub = json_block(
            vec![(1, vec![serde_json::json!("550e8400-e29b-41d4-a716-446655440000")])],
            &["u"],
            &[FieldType::Uuid],
        );
        let mut ucol = crate::columnar_store::ColumnBlock::from_values(
            vec![pks_common::column_value::ColumnValue::Null; 0],
        );
        ucol.data = ub.columns[0].data.clone();
        ucol.row_count = 1;
        ucol.null_bitmap = ub.columns[0].null_bitmap.clone();
        ucol.finalize();
        let uframe = build_v5_frame(&ucol).expect("uuid frame");
        let (uback, _) = read_column_block_v5_from_slice(&uframe).expect("uuid read back");
        match &uback.data {
            TypedColumn::Uuid(v) => assert_eq!(v[0], 0x550e8400e29b41d4a716446655440000u128),
            other => panic!("期望 Uuid，得到 {other:?}"),
        }
    }
}

#[cfg(test)]
mod pax_recluster_with_key_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn clustered_table() -> crate::pax_backend::PaxTable {
        let entity = EntityDef {
            table_name: "rc".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "k".into(), field_type: FieldType::I64, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        // 乱序插入：k 列 5,1,4,2,3
        let rows: Vec<(i64, Vec<CompactValue>)> = vec![
            (1, vec![CompactValue::I64(1), CompactValue::I64(5)]),
            (2, vec![CompactValue::I64(2), CompactValue::I64(1)]),
            (3, vec![CompactValue::I64(3), CompactValue::I64(4)]),
            (4, vec![CompactValue::I64(4), CompactValue::I64(2)]),
            (5, vec![CompactValue::I64(5), CompactValue::I64(3)]),
        ];
        t.insert_compact_batch(rows);
        t.flush_buffer();
        // 设聚类键（pub 字段直设）
        t.cluster_by = Some("k".to_string());
        t
    }

    #[test]
    fn recluster_sorts_by_cluster_key() {
        let mut t = clustered_table();
        let alive = t.recluster_sorted();
        assert_eq!(alive, 5, "全存活");
        // 重排后按 k 列升序扫描
        let rows = t.scan_all();
        let ks: Vec<i64> = rows
            .iter()
            .map(|r| r.values[1].to_json_value().as_i64().unwrap_or(-1))
            .collect();
        let mut sorted = ks.clone();
        sorted.sort();
        assert_eq!(ks, sorted, "k 列聚簇序: {ks:?}");
    }

    #[test]
    fn recluster_preserves_row_count_and_keys() {
        let mut t = clustered_table();
        let _ = t.recluster_sorted();
        let rows = t.scan_all();
        assert_eq!(rows.len(), 5);
        let mut keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        keys.sort();
        assert_eq!(keys, vec![1, 2, 3, 4, 5], "键集不变（只重排不丢行）");
    }

    #[test]
    fn recluster_unknown_key_zero() {
        let mut t = clustered_table();
        t.cluster_by = Some("ghost_col".to_string());
        assert_eq!(t.recluster_sorted(), 0, "未知键 0 无操作");
    }
}

// ═══════════════════════════════════════════════════════════════════════
// 深面补测批（plan41 五大洼地收敛轮，2026-09-17）：build_value_column 全类型
// 矩阵 / temporal 边界转换 / adaptive_block_size 档位 / ColKind 分类表 /
// insert_compact_batch→flush_buffer_compact 生命周期。
// 断言全部经 scan_rows 往返锚定（产品行为实锤后才锁定，非臆断契约）。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod pax_write_deep_value_column_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    fn build_block_json(
        rows: Vec<(i64, Vec<Value>)>,
        names: &[&str],
        types: &[FieldType],
    ) -> super::super::pax_blocks::PaxBlock {
        let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        crate::pax_backend::PaxTable::build_block_from_values(&rows, &names, types)
    }

    fn rows_of(pairs: Vec<(i64, Value)>) -> Vec<(i64, Vec<Value>)> {
        pairs.into_iter().map(|(k, v)| (k, vec![v])).collect()
    }

    fn scan1(b: &super::super::pax_blocks::PaxBlock, name: &str) -> Vec<CompactValue> {
        b.scan_rows(&[name.to_string()])
            .into_iter()
            .map(|r| r.values[0].clone())
            .collect()
    }

    #[test]
    fn i64_column_number_string_bool_null_matrix() {
        // 四形态同列：Number / 数字字符串 / Bool / Null
        let rows = rows_of(vec![
            (1, serde_json::json!(42)),
            (2, serde_json::json!("777")),
            (3, serde_json::json!(true)),
            (4, serde_json::Value::Null),
        ]);
        let b = build_block_json(rows, &["v"], &[FieldType::I64]);
        assert_eq!(b.row_count, 4);
        let back = scan1(&b, "v");
        assert_eq!(back[0].to_json_value().as_i64(), Some(42));
        assert_eq!(back[1].to_json_value().as_i64(), Some(777), "数字字符串 parse");
        assert_eq!(back[2].to_json_value().as_i64(), Some(1), "true→1");
        assert_eq!(back[3], CompactValue::Null, "Null 直传");
    }

    #[test]
    fn i64_column_dirty_string_zero_not_null() {
        // 非 temporal I64 列的脏串：值 0 但不标 null（与 temporal 列脏值标 null
        // 的语义差异——两路径都按产品行为锁定）
        let rows = rows_of(vec![(1, serde_json::json!("not_a_num"))]);
        let b = build_block_json(rows, &["v"], &[FieldType::I64]);
        assert_eq!(b.columns[0].null_bitmap, vec![false], "普通 I64 列脏串不标 null");
        let back = scan1(&b, "v");
        assert_eq!(back[0].to_json_value().as_i64(), Some(0));
    }

    #[test]
    fn f64_column_all_forms_and_null() {
        let rows = rows_of(vec![
            (1, serde_json::json!(1.5)),
            (2, serde_json::json!("2.25")),
            (3, serde_json::json!(false)),
            (4, serde_json::Value::Null),
        ]);
        let b = build_block_json(rows, &["v"], &[FieldType::F64]);
        let back = scan1(&b, "v");
        assert_eq!(back[0].to_json_value().as_f64(), Some(1.5));
        assert_eq!(back[1].to_json_value().as_f64(), Some(2.25));
        assert_eq!(back[2].to_json_value().as_f64(), Some(0.0), "false→0.0");
        assert_eq!(back[3], CompactValue::Null);
    }

    #[test]
    fn bool_column_string_forms_precise() {
        // "true"/"1" → true；"yes" 不认（精确语义）；Number 按 !=0
        let rows = rows_of(vec![
            (1, serde_json::json!("true")),
            (2, serde_json::json!("1")),
            (3, serde_json::json!("yes")),
            (4, serde_json::json!(2)),
            (5, serde_json::json!(0)),
        ]);
        let b = build_block_json(rows, &["v"], &[FieldType::Bool]);
        let back = scan1(&b, "v");
        assert_eq!(back[0].to_json_value().as_bool(), Some(true));
        assert_eq!(back[1].to_json_value().as_bool(), Some(true));
        assert_eq!(back[2].to_json_value().as_bool(), Some(false), "yes 不认");
        assert_eq!(back[3].to_json_value().as_bool(), Some(true), "2!=0");
        assert_eq!(back[4].to_json_value().as_bool(), Some(false), "0==0");
    }

    #[test]
    fn str_column_coerces_non_str_to_text() {
        // Number/Bool 落 Str 列 → to_string 形态；Null → 空字节 + null 位
        let rows = rows_of(vec![
            (1, serde_json::json!("alpha")),
            (2, serde_json::json!(123)),
            (3, serde_json::json!(true)),
            (4, serde_json::Value::Null),
        ]);
        let b = build_block_json(rows, &["v"], &[FieldType::String]);
        let back = scan1(&b, "v");
        assert_eq!(back[0].to_json_value().as_str(), Some("alpha"));
        assert_eq!(back[1].to_json_value().as_str(), Some("123"));
        assert_eq!(back[2].to_json_value().as_str(), Some("true"));
        assert_eq!(back[3], CompactValue::Null);
    }

    #[test]
    fn date_column_iso_string_converted_not_zeroed() {
        // 第 56 轮修复回归锁：ISO 串不得静默清零（1970-01-01 = days 0）
        let rows = rows_of(vec![
            (1, serde_json::json!("2013-06-15")),
            (2, serde_json::json!("1970-01-02")),
            (3, serde_json::json!("garbage-date")),
        ]);
        let b = build_block_json(rows, &["d"], &[FieldType::Date]);
        let back = scan1(&b, "d");
        assert_eq!(back[0].to_json_value().as_i64(), Some(15871), "2013-06-15 距 epoch 天数");
        assert_eq!(back[1].to_json_value().as_i64(), Some(1), "1970-01-02 = 1 天");
        assert_eq!(back[2], CompactValue::Null, "脏日期标 null 不清零");
    }

    #[test]
    fn timestamp_column_iso_ts_to_secs() {
        // 三形态产品口径：空格分隔 / T 分隔 / 纯日期零点；Z 后缀不在支持面（naive 语义）
        let rows = rows_of(vec![
            (1, serde_json::json!("1970-01-01 00:00:30")),
            (2, serde_json::json!("not-a-ts")),
        ]);
        let b = build_block_json(rows, &["ts"], &[FieldType::Timestamp]);
        let back = scan1(&b, "ts");
        assert_eq!(back[0].to_json_value().as_i64(), Some(30));
        assert_eq!(back[1], CompactValue::Null);
    }

    #[test]
    fn decimal_column_parse_and_dirty_null() {
        // Decimal → i128(scale)；Number 走文本 parse 保精度；脏值标 null
        let rows = rows_of(vec![
            (1, serde_json::json!("12.34")),
            (2, serde_json::json!(7)),
            (3, serde_json::json!("abc")),
            (4, serde_json::Value::Null),
        ]);
        let b = build_block_json(rows, &["m"], &[FieldType::Decimal { precision: 10, scale: 2 }]);
        let back = scan1(&b, "m");
        assert_eq!(back[0].to_json_value().as_str(), Some("12.34"));
        assert_eq!(back[1].to_json_value().as_str(), Some("7.00"), "整数补 scale 位");
        assert_eq!(back[2], CompactValue::Null, "脏 decimal 标 null");
        assert_eq!(back[3], CompactValue::Null);
    }

    #[test]
    fn missing_column_marks_null() {
        // 行 values 比 schema 短：缺列位标 null（None 分支）
        let rows = vec![(1i64, vec![serde_json::json!(5)])];
        let b = build_block_json(rows, &["a", "b"], &[FieldType::I64, FieldType::I64]);
        let back = b.scan_rows(&["a".to_string(), "b".to_string()]);
        assert_eq!(back[0].values[0].to_json_value().as_i64(), Some(5));
        assert_eq!(back[0].values[1], CompactValue::Null, "缺列标 null");
    }

    #[test]
    fn adaptive_block_size_four_tiers() {
        assert_eq!(adaptive_block_size(0), 1024);
        assert_eq!(adaptive_block_size(9_999), 1024);
        assert_eq!(adaptive_block_size(10_000), 4096);
        assert_eq!(adaptive_block_size(99_999), 4096);
        assert_eq!(adaptive_block_size(100_000), 8192);
        assert_eq!(adaptive_block_size(999_999), 8192);
        assert_eq!(adaptive_block_size(1_000_000), 16384, "上限档");
    }

    #[test]
    fn col_kind_classification_matrix() {
        use pks_common::entity::FieldType as FT;
        assert_eq!(ColKind::from_field_type(&FT::F64), ColKind::F64);
        assert_eq!(ColKind::from_field_type(&FT::Bool), ColKind::Bool);
        for ft in [FT::String, FT::Bytes, FT::Json, FT::Enum { values: vec![] }] {
            assert_eq!(ColKind::from_field_type(&ft), ColKind::Str);
        }
        // Decimal→Str 关键防清零映射（TPC-H 2026-08-21 实锤：归 I64 会被
        // unwrap_or(0) 清零）——此断言是回归锚
        assert_eq!(
            ColKind::from_field_type(&FT::Decimal { precision: 38, scale: 4 }),
            ColKind::Str
        );
        for ft in [FT::I64, FT::Serial, FT::Date, FT::Timestamp, FT::Uuid] {
            assert_eq!(ColKind::from_field_type(&ft), ColKind::I64);
        }
        // from_compact_value（无 schema first-row-wins）
        assert_eq!(ColKind::from_compact_value(&CompactValue::I64(1)), ColKind::I64);
        assert_eq!(ColKind::from_compact_value(&CompactValue::F64(1.0)), ColKind::F64);
        assert_eq!(ColKind::from_compact_value(&CompactValue::Bool(true)), ColKind::Bool);
        let ss = pks_common::value::SmallStr::new("x").unwrap();
        assert_eq!(ColKind::from_compact_value(&CompactValue::SmallStr(ss)), ColKind::Str);
        assert_eq!(ColKind::from_compact_value(&CompactValue::Null), ColKind::I64, "Null→I64 兜底");
    }

    #[test]
    fn insert_compact_batch_flush_compact_lifecycle() {
        let entity = EntityDef {
            table_name: "cb".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "s".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        };
        let mut t = crate::pax_backend::PaxTable::new(&entity);
        let rows: Vec<(i64, Vec<CompactValue>)> = (1..=40)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::SmallStr(pks_common::value::SmallStr::new(&format!("s{i}")).unwrap()),
                    ],
                )
            })
            .collect();
        t.insert_compact_batch(rows);
        assert!(!t.buffer_compact.is_empty(), "<BLOCK_SIZE 行进 buffer_compact（满载 chunk 直接建块不落地）");
        t.flush_buffer_compact();
        assert_eq!(t.scan_all().len(), 40, "flush 后全行可扫");
        let blocks_before = t.blocks.len();
        t.flush_buffer_compact();
        assert_eq!(t.blocks.len(), blocks_before, "二次 flush 空 buffer 无操作");
    }
}

// ========================================================================
// 第十一批洼地清偿：慢路径解码（decode_slow_i64/f64/bool/str）直调面。
//
// 这些关联函数只被 delta 尾块的 V2/V3 双版本 payload 消费；lib 口径下
// 既有测试只走 V3 raw 快车道，V2 tagged / CompactValue 回退 / 截断 null
// 臂整片未覆盖。payload 字节手拼直调，逐臂钉死解码契约。
// ========================================================================
#[cfg(test)]
mod slow_decode_lib_tests {
    use super::*;
    use crate::pax_backend::pax_table::PaxTable;
    use pks_common::binary_codec::encode_value_to_bytes;
    use pks_common::storage_backend::VarLenBuffer;

    type Dec = (ColAcc, Vec<Vec<bool>>);

    fn nulls() -> Vec<Vec<bool>> {
        vec![vec![false; 4]]
    }
    fn compact(v: &CompactValue) -> Vec<u8> {
        let mut b = Vec::new();
        encode_value_to_bytes(v, &mut b);
        b
    }

    fn dec_i64(payload: &[u8], tagged: bool) -> Dec {
        let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
        let mut ns = nulls();
        PaxTable::decode_slow_i64(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
        (accs.pop().expect("acc"), ns)
    }
    fn dec_f64(payload: &[u8], tagged: bool) -> Dec {
        let mut accs = vec![ColAcc::F64(Vec::new(), f64::MAX, f64::MIN)];
        let mut ns = nulls();
        PaxTable::decode_slow_f64(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
        (accs.pop().expect("acc"), ns)
    }
    fn dec_bool(payload: &[u8], tagged: bool) -> Dec {
        let mut accs = vec![ColAcc::Bool(Vec::new())];
        let mut ns = nulls();
        PaxTable::decode_slow_bool(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
        (accs.pop().expect("acc"), ns)
    }
    fn dec_str(payload: &[u8], tagged: bool) -> Dec {
        let mut accs = vec![ColAcc::Str(VarLenBuffer::with_capacity(8))];
        let mut ns = nulls();
        PaxTable::decode_slow_str(payload, &mut 0, &mut accs, &mut ns, 0, 0, tagged);
        (accs.pop().expect("acc"), ns)
    }

    fn i64_of(d: &Dec) -> (Vec<i64>, i64, i64, bool) {
        match &d.0 {
            ColAcc::I64(v, min, max) => (v.clone(), *min, *max, d.1[0][0]),
            _ => panic!("acc 类型错"),
        }
    }
    fn f64_of(d: &Dec) -> (Vec<f64>, f64, f64, bool) {
        match &d.0 {
            ColAcc::F64(v, min, max) => (v.clone(), *min, *max, d.1[0][0]),
            _ => panic!("acc 类型错"),
        }
    }

    #[test]
    fn r22_slow_i64_all_arms() {
        // V3 raw：8B LE 直读 + min/max 收敛
        let (v, min, max, null) = i64_of(&dec_i64(&7i64.to_le_bytes(), false));
        assert_eq!((v.as_slice(), min, max, null), (&[7][..], 7, 7, false));

        // V2 tagged：tag 0x02 + XOR 符号翻转（负值还原）
        let mut payload = vec![0x02u8];
        payload.extend_from_slice(&((-5i64 as u64) ^ 0x8000000000000000).to_le_bytes());
        let (v, min, max, null) = i64_of(&dec_i64(&payload, true));
        assert_eq!((v.as_slice(), min, max, null), (&[-5][..], -5, -5, false));

        // CompactValue 回退（canonical tag 非 0x02 特例）：F64 降位 / U64 映射 /
        // 异型 → null。payload 直接用 canonical CV 编码（首字节即类型 tag）。
        let payload = compact(&CompactValue::F64(2.9));
        let (v, .., null) = i64_of(&dec_i64(&payload, true));
        assert_eq!(v.as_slice(), &[2]);
        assert!(!null);
        let payload = compact(&CompactValue::U64(9));
        let (v, .., null) = i64_of(&dec_i64(&payload, true));
        assert_eq!(v.as_slice(), &[9]);
        let payload = compact(&CompactValue::String("zz".into()));
        let (_, .., null) = i64_of(&dec_i64(&payload, true));
        assert!(null, "异型 CompactValue 应置 null");

        // 截断契约：!tagged 不足 8B / tagged 空 payload → null + 0 占位
        let (_, .., null) = i64_of(&dec_i64(&[1u8, 2], false));
        assert!(null);
        let (_, .., null) = i64_of(&dec_i64(&[], true));
        assert!(null);

        // decode_i64_from_compact 直调（I64/U64 映射 / 异型 null+0 占位三臂）
        for (cv, want, want_null) in [
            (CompactValue::I64(-8), Some(-8i64), false),
            (CompactValue::U64(9), Some(9), false),
            (CompactValue::String("x".into()), Some(0), true),
        ] {
            let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
            let mut ns = nulls();
            let payload = compact(&cv);
            let mut pos = 0;
            let val = match &mut accs[0] {
                ColAcc::I64(v, min, max) => {
                    PaxTable::decode_i64_from_compact(&payload, &mut pos, v, min, max, &mut ns, 0, 0);
                    v.last().copied()
                }
                _ => unreachable!(),
            };
            assert_eq!(val, want, "cv={cv:?}");
            assert_eq!(ns[0][0], want_null);
        }
    }

    #[test]
    fn r22_slow_f64_all_arms() {
        // 编码器 = 解码对合的逆：负数（符号位 1）→ 全翻；正数 → 翻符号位
        let flip = |b: u64| if b >> 63 == 1 { !b } else { b ^ (1 << 63) };
        // V3 raw IEEE 754
        let (v, min, max, null) = f64_of(&dec_f64(&1.5f64.to_le_bytes(), false));
        assert_eq!((v.as_slice(), min, max, null), (&[1.5][..], 1.5, 1.5, false));
        // V2 tagged sign-flip（负值经翻转可还原）
        let mut payload = vec![0x04u8];
        payload.extend_from_slice(&flip((-2.25f64).to_bits()).to_le_bytes());
        let (v, min, max, null) = f64_of(&dec_f64(&payload, true));
        assert_eq!((v.as_slice(), min, max, null), (&[-2.25][..], -2.25, -2.25, false));
        // CompactValue 回退：I64 升位 / 异型 → null
        let payload = compact(&CompactValue::I64(3));
        let (v, .., null) = f64_of(&dec_f64(&payload, true));
        assert_eq!(v.as_slice(), &[3.0]);
        let payload = compact(&CompactValue::String("x".into()));
        let (_, .., null) = f64_of(&dec_f64(&payload, true));
        assert!(null);
        // 截断契约
        let (_, .., null) = f64_of(&dec_f64(&[1u8], false));
        assert!(null);
        let (_, .., null) = f64_of(&dec_f64(&[], true));
        assert!(null);
        // decode_f64_from_compact 异型 null 臂
        let mut accs = vec![ColAcc::F64(Vec::new(), f64::MAX, f64::MIN)];
        let mut ns = nulls();
        let payload = compact(&CompactValue::Bool(true));
        let mut pos = 0;
        match &mut accs[0] {
            ColAcc::F64(v, min, max) => {
                PaxTable::decode_f64_from_compact(&payload, &mut pos, v, min, max, &mut ns, 0, 0)
            }
            _ => unreachable!(),
        }
        assert!(ns[0][0]);
    }

    #[test]
    fn r22_slow_bool_all_arms() {
        // V3 raw 1B
        let (acc, ns) = dec_bool(&[1u8], false);
        match &acc {
            ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[true]),
            _ => panic!("acc 类型错"),
        }
        assert!(!ns[0][0]);
        // V2 tagged 0x01 + 1B
        let (acc, _) = dec_bool(&[0x01, 0], true);
        match &acc {
            ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[false]),
            _ => panic!("acc 类型错"),
        }
        // CompactValue 回退：canonical Bool tag=0x01 恰落 V2 臂（同语义）/
        // I64 异型 → null
        let payload = compact(&CompactValue::Bool(true));
        let (acc, _) = dec_bool(&payload, true);
        match &acc {
            ColAcc::Bool(v) => assert_eq!(v.as_slice(), &[true]),
            _ => panic!("acc 类型错"),
        }
        let payload = compact(&CompactValue::I64(1));
        let (_, ns) = dec_bool(&payload, true);
        assert!(ns[0][0]);
        // 截断：!tagged 空 / tagged 0x01 无值字节 / tagged 空 payload
        for (payload, tagged) in [
            (&[][..], false),
            (&[0x01u8][..], true),
            (&[][..], true),
        ] {
            let (_, ns) = dec_bool(payload, tagged);
            assert!(ns[0][0], "payload={payload:?} 应置 null");
        }
        // 类型不匹配静默跳过（早退臂）
        let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
        let mut ns = nulls();
        PaxTable::decode_slow_bool(&[1u8], &mut 0, &mut accs, &mut ns, 0, 0, false);
        assert!(ns[0][0] == false && matches!(accs[0], ColAcc::I64(_, _, _)));
    }

    #[test]
    fn r22_slow_str_all_arms() {
        // V3 raw：[4B len][bytes]
        let mut payload = 5u32.to_le_bytes().to_vec();
        payload.extend_from_slice(b"hello");
        let (acc, ns) = dec_str(&payload, false);
        match &acc {
            ColAcc::Str(v) => assert_eq!(v.get_str(0), Some("hello")),
            _ => panic!("acc 类型错"),
        }
        assert!(!ns[0][0]);
        // len 越界 → null + 空串占位
        let mut payload = 10u32.to_le_bytes().to_vec();
        payload.extend_from_slice(b"ab");
        let (_, ns) = dec_str(&payload, false);
        assert!(ns[0][0]);
        // 头都不足 4B → null
        let (_, ns) = dec_str(&[1u8, 2], false);
        assert!(ns[0][0]);
        // tagged CompactValue：String / SmallStr / Json 解出；异型置 null
        let cases: Vec<CompactValue> = vec![
            CompactValue::String("full".into()),
            CompactValue::SmallStr(pks_common::value::SmallStr::new("sm").unwrap()),
            CompactValue::Json(serde_json::json!({"k": 1})),
            CompactValue::I64(3),
        ];
        for (i, cv) in cases.iter().enumerate() {
            let payload = compact(cv);
            let (_, ns) = dec_str(&payload, true);
            assert_eq!(ns[0][0], i == 3, "case {i} null 语义");
        }
        // tagged 空 payload → null
        let (_, ns) = dec_str(&[], true);
        assert!(ns[0][0]);
        // 类型不匹配静默跳过（早退臂）
        let mut accs = vec![ColAcc::I64(Vec::new(), i64::MAX, i64::MIN)];
        let mut ns = nulls();
        PaxTable::decode_slow_str(b"abc", &mut 0, &mut accs, &mut ns, 0, 0, false);
        assert!(!ns[0][0]);
    }
}
