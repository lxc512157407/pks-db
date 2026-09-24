//! 二十六期：DSQP Arrow 直拼出口——chunk 层薄转换器。
//!
//! 动机（BATCH-15 二十六期）：DSQP 投影分支出口是 `Vec<HashMap<String,
//! Value>>` 行式 JSON（列存解出 → 逐行 HashMap 装箱 → JSON 序列化），
//! 列存优势在出口段被亲手扔掉——每行一次 HashMap 分配 + 每值一次装箱
//! clone。本转换器在谓词求值后直接把（chunk × 活行掩码）拼成 Arrow
//! RecordBatch，走协议层已有的 `data_arrow` 通道（v1.6 S4 建好，此前
//! 由行式数据二次组装——高速公路修好了进口还是土路）。
//!
//! 依赖形态：executor 不依赖 pks-datafusion（依赖方向禁止），Arrow 侧
//! 只用 arrow-array / arrow-schema / arrow-ipc（payload_formats feature
//! 已有）。与 pks-datafusion::arrow_conv 的 columnar_chunk_into_record_batch
//! 是**同型不同层**的两份实现：那份吃 owned chunk 全列（scan 直出），
//! 这份吃活行掩码（谓词后子集行），职责不重叠。
//!
//! 语义对齐：与行式路径（`get_compact(i).to_json_value()`）逐值一致——
//! typed 变体按 Arrow 原生类型直搬，Compact 回退变体逐值装箱（该形态
//! 本就要逐值，无白费税）；Shared 变体 Arc→箭头缓冲零拷贝移交。

use std::sync::Arc;

use arrow_array::builder::{ArrayBuilder, BooleanBuilder, Float64Builder, Int64Builder, StringBuilder};
use arrow_array::{ArrayRef, RecordBatch};
use arrow_schema::{DataType, Field, Schema};
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};

use super::pax_query::LiveBits;

/// chunk × 活行 → RecordBatch。`fields` 是出口列序（用户投影序，
/// chunk 缺列跳过——与行式路径 proj 的 filter_map 语义一致）。
/// 返回 None = 无可拼列或零活行（调用方回退行式路径，老语义）。
pub(crate) fn chunk_live_to_record_batch(
    chunk: &ColumnarChunk,
    live: &LiveBits,
    fields: &[String],
) -> Option<RecordBatch> {
    let n = chunk.num_rows();
    let live_count = (0..n).filter(|&i| live.get(i)).count();
    if live_count == 0 || fields.is_empty() {
        return None;
    }
    // 出口投影：用户列序（fields 空 = 全列，与行式路径同语义）
    let proj: Vec<(usize, &String)> = if fields.is_empty() {
        chunk
            .field_names
            .iter()
            .enumerate()
            .map(|(i, name)| (i, name))
            .collect()
    } else {
        fields
            .iter()
            .filter_map(|f| {
                chunk
                    .field_names
                    .iter()
                    .position(|name| name == f)
                    .map(|i| (i, f))
            })
            .collect()
    };
    if proj.is_empty() {
        return None;
    }
    // 逐列：typed 变体直搬（null bitmap + 值切片），Compact 装箱
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(proj.len());
    let mut schema_fields: Vec<Field> = Vec::with_capacity(proj.len());
    for &(ci, name) in &proj {
        let (arr, dt) = column_live_to_arrow(&chunk.columns[ci], live, live_count)?;
        schema_fields.push(Field::new(name, dt, true));
        arrays.push(arr);
    }
    let schema = Arc::new(Schema::new(schema_fields));
    RecordBatch::try_new(schema, arrays).ok()
}

/// 单列活行直搬。返回 (ArrayRef, DataType)；不可支持变体返回 None
/// （调用方整批回退行式路径——保语义完整优先于部分加速）。
fn column_live_to_arrow(
    col: &ChunkColumn,
    live: &LiveBits,
    live_count: usize,
) -> Option<(ArrayRef, DataType)> {
    use arrow_array::{BooleanArray, Float64Array, Int64Array, StringArray};
    use arrow_buffer::{NullBufferBuilder, OffsetBuffer};
    use pks_common::storage_backend::ChunkColumn as CC;

    match col {
        CC::I64 { values, nulls } => {
            let mut v = Vec::with_capacity(live_count);
            let mut nb = NullBufferBuilder::new(live_count);
            for i in 0..values.len() {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    v.push(0);
                } else {
                    nb.append_non_null();
                    v.push(values[i]);
                }
            }
            let dt = DataType::Int64;
            Some((
                Arc::new(Int64Array::new(v.into(), nb.finish())),
                dt,
            ))
        }
        CC::U64 { values, nulls } => {
            // U64 域超 Int64 时整批回退行式（保逐值 JSON 精度语义——
            // u64 > i64::MAX 在 JSON 侧是 Number 直存，Arrow 侧 Int64 装不下）
            let mut v: Vec<i64> = Vec::with_capacity(live_count);
            let mut nb = NullBufferBuilder::new(live_count);
            for i in 0..values.len() {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    v.push(0);
                } else {
                    let u = values[i];
                    if u > i64::MAX as u64 {
                        return None;
                    }
                    nb.append_non_null();
                    v.push(u as i64);
                }
            }
            Some((
                Arc::new(Int64Array::new(v.into(), nb.finish())),
                DataType::Int64,
            ))
        }
        CC::F64 { values, nulls } => {
            let mut v = Vec::with_capacity(live_count);
            let mut nb = NullBufferBuilder::new(live_count);
            for i in 0..values.len() {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    v.push(f64::NAN);
                } else {
                    nb.append_non_null();
                    v.push(values[i]);
                }
            }
            Some((Arc::new(Float64Array::new(v.into(), nb.finish())), DataType::Float64))
        }
        CC::Bool { values, nulls } => {
            let mut v = Vec::with_capacity(live_count);
            let mut nb = NullBufferBuilder::new(live_count);
            for i in 0..values.len() {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    v.push(false);
                } else {
                    nb.append_non_null();
                    v.push(values[i]);
                }
            }
            Some((Arc::new(BooleanArray::new(v.into(), nb.finish())), DataType::Boolean))
        }
        CC::VarStr { bytes, offsets, nulls } => {
            // 切片直搬：valueOffsets 域同 u32（无转换——区别于 json 出口的
            // 逐值 to_json_value clone）
            let mut offs: Vec<u32> = Vec::with_capacity(live_count + 1);
            let mut vals: Vec<u8> = Vec::new();
            let mut nb = NullBufferBuilder::new(live_count);
            offs.push(0);
            for i in 0..offsets.len().saturating_sub(1) {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    offs.push(vals.len() as u32);
                } else {
                    let s = offsets[i] as usize;
                    let e = offsets[i + 1] as usize;
                    vals.extend_from_slice(&bytes[s..e]);
                    nb.append_non_null();
                    offs.push(vals.len() as u32);
                }
            }
            let dt = DataType::Utf8;
            let offs_i32: Vec<i32> = offs.into_iter().map(|o| o as i32).collect();
            let arr = StringArray::new(
                OffsetBuffer::new(offs_i32.into()),
                vals.into(),
                nb.finish(),
            );
            Some((Arc::new(arr), dt))
        }
        CC::SharedI64 { values, nulls } => {
            // Arc 共享列：活行子集仍需 gather（无零拷贝子集语义），走同款
            // 逐行循环（共享的收益在 chunk 层已兑现，此处仅 gather）
            column_live_to_arrow(
                &CC::I64 {
                    values: values.as_ref().clone(),
                    nulls: nulls.as_ref().clone(),
                },
                live,
                live_count,
            )
        }
        CC::SharedF64 { values, nulls } => column_live_to_arrow(
            &CC::F64 {
                values: values.as_ref().clone(),
                nulls: nulls.as_ref().clone(),
            },
            live,
            live_count,
        ),
        CC::SharedBool { values, nulls } => column_live_to_arrow(
            &CC::Bool {
                values: values.as_ref().clone(),
                nulls: nulls.as_ref().clone(),
            },
            live,
            live_count,
        ),
        CC::SharedVarStr { buf, nulls } => {
            // 共享 VarStr：iter_bytes 逐元素重排（活行子集无零拷贝语义；
            // 共享收益在 chunk 层已兑现）
            let mut offs: Vec<u32> = Vec::with_capacity(live_count + 1);
            let mut vals: Vec<u8> = Vec::new();
            let mut nb = NullBufferBuilder::new(live_count);
            offs.push(0);
            for (i, b) in buf.iter_bytes().enumerate() {
                if !live.get(i) {
                    continue;
                }
                if nulls.get(i).copied().unwrap_or(false) {
                    nb.append_null();
                    offs.push(vals.len() as u32);
                } else {
                    vals.extend_from_slice(b);
                    nb.append_non_null();
                    offs.push(vals.len() as u32);
                }
            }
            let offs_i32: Vec<i32> = offs.into_iter().map(|o| o as i32).collect();
            Some((
                Arc::new(StringArray::new(
                    OffsetBuffer::new(offs_i32.into()),
                    vals.into(),
                    nb.finish(),
                )),
                DataType::Utf8,
            ))
        }
        // Decimal128 / SharedDecimal128 / Compact：JSON 语义有 decimal 精度/
        // 装箱特殊性，v1 走回退（行式路径保语义），二期再直搬
        CC::Decimal128 { .. } | CC::SharedDecimal128 { .. } | CC::Compact(_) => None,
    }
}

/// 二十六期：聚合/全局结果行 → RecordBatch（组表小、量级 O(组数)，
/// builder 建列即可——聚合出口本就不是行式税的重灾区）。
pub(crate) fn rows_to_record_batch(
    rows: &[std::collections::HashMap<String, serde_json::Value>],
) -> Option<RecordBatch> {
    if rows.is_empty() {
        return None;
    }
    let mut keys: Vec<String> = rows.first()?.keys().cloned().collect();
    keys.sort();
    let mut builders: Vec<Box<dyn ArrayBuilder>> = Vec::new();
    let mut types: Vec<DataType> = Vec::new();
    for k in &keys {
        // 类型推断：String > Float64 > Int64 > Boolean（与 arrow_util
        // encode_data_arrow 的 infer_column_type 同序——双出口类型稳定）
        let t = infer_type(rows, k);
        types.push(t.clone());
        builders.push(match t {
            DataType::Utf8 => Box::new(StringBuilder::with_capacity(rows.len(), rows.len() * 16)),
            DataType::Float64 => Box::new(Float64Builder::with_capacity(rows.len())),
            DataType::Int64 => Box::new(Int64Builder::with_capacity(rows.len())),
            DataType::Boolean => Box::new(BooleanBuilder::with_capacity(rows.len())),
            _ => return None,
        });
    }
    for row in rows {
        for (bi, k) in keys.iter().enumerate() {
            let v = row.get(k).unwrap_or(&serde_json::Value::Null);
            match types[bi] {
                DataType::Utf8 => {
                    let b = builders[bi]
                        .as_any_mut()
                        .downcast_mut::<StringBuilder>()
                        .unwrap();
                    match v {
                        serde_json::Value::Null => b.append_null(),
                        serde_json::Value::String(s) => b.append_value(s),
                        other => b.append_value(&other.to_string()),
                    }
                }
                DataType::Float64 => {
                    let b = builders[bi]
                        .as_any_mut()
                        .downcast_mut::<Float64Builder>()
                        .unwrap();
                    match v.as_f64() {
                        Some(f) => b.append_value(f),
                        None => b.append_null(),
                    }
                }
                DataType::Int64 => {
                    let b = builders[bi]
                        .as_any_mut()
                        .downcast_mut::<Int64Builder>()
                        .unwrap();
                    match v.as_i64() {
                        Some(i) => b.append_value(i),
                        None => b.append_null(),
                    }
                }
                DataType::Boolean => {
                    let b = builders[bi]
                        .as_any_mut()
                        .downcast_mut::<BooleanBuilder>()
                        .unwrap();
                    match v.as_bool() {
                        Some(x) => b.append_value(x),
                        None => b.append_null(),
                    }
                }
                _ => unreachable!(),
            }
        }
    }
    let schema = Arc::new(Schema::new(
        keys.iter()
            .zip(types.iter())
            .map(|(k, t)| Field::new(k, t.clone(), true))
            .collect::<Vec<Field>>(),
    ));
    let arrays: Vec<ArrayRef> = builders.into_iter().map(|mut b| b.finish()).collect();
    RecordBatch::try_new(schema, arrays).ok()
}

fn infer_type(
    rows: &[std::collections::HashMap<String, serde_json::Value>],
    key: &str,
) -> DataType {
    let mut saw_str = false;
    let mut saw_f = false;
    let mut saw_i = false;
    let mut saw_b = false;
    for r in rows {
        match r.get(key) {
            Some(serde_json::Value::String(_)) => saw_str = true,
            Some(serde_json::Value::Number(nn)) => {
                if nn.is_f64() {
                    saw_f = true;
                } else {
                    saw_i = true;
                }
            }
            Some(serde_json::Value::Bool(_)) => saw_b = true,
            _ => {}
        }
    }
    if saw_str {
        DataType::Utf8
    } else if saw_f {
        DataType::Float64
    } else if saw_i {
        DataType::Int64
    } else if saw_b {
        DataType::Boolean
    } else {
        DataType::Utf8
    }
}
