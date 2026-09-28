use super::*;
/// 单列构建分发：按 schema 推断的 ColKind 调用对应 typed 构建器（零推断一遍扫描）。
pub(super) fn build_value_column(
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
pub(super) fn build_i64_value_column(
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
pub(super) fn build_i64_temporal_value_column(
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
pub(super) fn build_typed_temporal_value_column(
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
pub(super) fn build_uuid_value_column(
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
pub(super) fn build_vector_value_column(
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
                    Some(
                        arr.iter()
                            .map(|e| e.as_f64().unwrap_or(0.0) as f32)
                            .collect(),
                    )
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

pub(super) fn build_f64_value_column(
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
pub(super) fn build_bool_value_column(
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
