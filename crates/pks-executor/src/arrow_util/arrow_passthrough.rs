//! 列存 chunk → Arrow 直通（plan51 A' 白名单面），自 arrow_util.rs 1:1 下沉。
#[cfg(feature = "payload_formats")]
/// 是字符串形态、复杂类型无稳定 Arrow 映射）一律 false，调用方整体降级。
#[cfg(feature = "payload_formats")]
pub fn arrow_passthrough_type(ft: &pks_common::entity::FieldType) -> bool {
    use pks_common::entity::FieldType;
    matches!(ft, FieldType::I64 | FieldType::F64 | FieldType::Bool | FieldType::String)
}

/// ColumnarChunk 列表 → Arrow IPC stream base64（plan51 P0 直通核心）。
///
/// 返回 `Ok(None)` = 前置条件之外的数据面原因**降级**（调用方走老路径）：
/// - 任一 chunk 含 `ChunkColumn::Compact`（行存尾块/待 finalize 块——
///   语义上仍是行形态，直通不承载）
/// - chunk 列的 FieldType 不在四类白名单（类型漂移，见模块注释）
/// - chunk 间 schema 不一致 / 空 chunk 列集（防御，正常不出现）
/// 返回 `Ok(Some(b64))` = 直通产物；`Err` = IPC writer 失败（内伤，上抛）。
///
/// 列名按字典序排序组装（对齐 encode_data_arrow 的 keys.sort() 确定性语义，
/// 按列位置取值的客户端不错位）。行序 = chunks 拼接序（scan_columns 升序 keys）。
#[cfg(feature = "payload_formats")]
pub fn chunks_to_arrow_b64(
    chunks: Vec<pks_common::storage_backend::ColumnarChunk>,
    entity: &pks_common::entity::EntityDef,
) -> Result<Option<String>, String> {
    use arrow_array::{ArrayRef, BooleanArray, Float64Array, Int64Array};
    use arrow_buffer::NullBuffer;
    use arrow_ipc::writer::StreamWriter;
    use arrow_schema::{DataType, Field, Schema};
    use base64::Engine;
    use pks_common::entity::FieldType;
    use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
    use std::sync::Arc;

    // ── 1. 归并各 chunk 的列集合：以首 chunk 为基准，后续必须同列集 ──
    let Some(first) = chunks.first() else {
        // 空结果集：老路径 encode_data_arrow 对空 data 返回 None（data_arrow
        // 缺省、data 空数组）。直通同语义——None 交调用方按空集处理。
        return Ok(None);
    };
    if first.field_names.is_empty() {
        return Ok(None); // 无列 chunk：防御降级
    }
    // 列名排序（列序契约）；后续 chunk 必须与此集合一致
    let mut sorted_names = first.field_names.clone();
    sorted_names.sort();
    for ch in &chunks {
        let mut names = ch.field_names.clone();
        names.sort();
        if names != sorted_names {
            return Ok(None); // chunk 间 schema 不一致（并发 DDL 中途换列）
        }
    }

    // ── 2. 类型白名单 + entity 字段定位（决定每列的 Arrow DataType）──
    let mut arrow_types: Vec<DataType> = Vec::with_capacity(sorted_names.len());
    for name in &sorted_names {
        let fd = entity
            .fields
            .iter()
            .find(|f| &f.name == name)
            .ok_or_else(|| format!("passthrough: column '{}' not in entity schema", name))?;
        if !arrow_passthrough_type(&fd.field_type) {
            return Ok(None); // 类型漂移面（时间族/Decimal/复杂型）→ 降级
        }
        arrow_types.push(match fd.field_type {
            FieldType::I64 => DataType::Int64,
            FieldType::F64 => DataType::Float64,
            FieldType::Bool => DataType::Boolean,
            _ => DataType::Utf8,
        });
    }

    // ── 3. 逐列拼接所有 chunk 同名列 → Arrow Array ──
    // 名→chunk 内下标（chunk.field_names 顺序与 sorted_names 不同）
    let total_rows: usize = chunks.iter().map(ColumnarChunk::num_rows).sum();
    let mut arrays: Vec<ArrayRef> = Vec::with_capacity(sorted_names.len());
    for (out_idx, name) in sorted_names.iter().enumerate() {
        let dt = &arrow_types[out_idx];
        let mut col_i64: Vec<i64> = Vec::with_capacity(total_rows);
        let mut col_f64: Vec<f64> = Vec::with_capacity(total_rows);
        let mut col_bool: Vec<bool> = Vec::with_capacity(total_rows);
        // Utf8 列收集 Option<&str> 切片，收尾 StringArray::from 一次组列
        //（VarLenBuffer offsets 是 u32，Arrow StringArray 要 i32 offsets，
        // 借 builder 语义转换而非手搬 offsets 防溢出语义分叉）
        let mut col_str: Vec<Option<std::borrow::Cow<'_, str>>> =
            Vec::with_capacity(total_rows);
        let mut col_nulls: Vec<bool> = Vec::with_capacity(total_rows); // true = null

        for ch in &chunks {
            let ci = ch
                .field_names
                .iter()
                .position(|n| n == name)
                .ok_or_else(|| format!("passthrough: chunk missing column '{}'", name))?;
            match &ch.columns[ci] {
                ChunkColumn::I64 { values, nulls } => {
                    if *dt != DataType::Int64 {
                        return Ok(None); // 列形态与 schema 类型不符（混型表）
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_i64.push(*v);
                    }
                }
                ChunkColumn::SharedI64 { values, nulls } => {
                    if *dt != DataType::Int64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_i64.push(*v);
                    }
                }
                ChunkColumn::F64 { values, nulls } => {
                    if *dt != DataType::Float64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_f64.push(*v);
                    }
                }
                ChunkColumn::SharedF64 { values, nulls } => {
                    if *dt != DataType::Float64 {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_f64.push(*v);
                    }
                }
                ChunkColumn::Bool { values, nulls } => {
                    if *dt != DataType::Boolean {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_bool.push(*v);
                    }
                }
                ChunkColumn::SharedBool { values, nulls } => {
                    if *dt != DataType::Boolean {
                        return Ok(None);
                    }
                    for (i, v) in values.iter().enumerate() {
                        col_nulls.push(nulls.bits()[i]);
                        col_bool.push(*v);
                    }
                }
                ChunkColumn::VarStr {
                    bytes,
                    offsets,
                    nulls,
                } => {
                    if *dt != DataType::Utf8 {
                        return Ok(None);
                    }
                    for i in 0..values_len(offsets, nulls) {
                        let is_null = nulls.bits()[i];
                        col_nulls.push(is_null);
                        if is_null {
                            col_str.push(None);
                        } else {
                            let s = &bytes[offsets[i] as usize..offsets[i + 1] as usize];
                            // 存储层 VarStr 按 UTF-8 写入；防御性校验失败按 null
                            //（与 arrow_conv 坏值→null 旧语义一致）
                            col_str.push(std::str::from_utf8(s).ok().map(std::borrow::Cow::Borrowed));
                        }
                    }
                }
                ChunkColumn::SharedVarStr { buf, nulls } => {
                    if *dt != DataType::Utf8 {
                        return Ok(None);
                    }
                    for i in 0..buf.len() {
                        let is_null = nulls.bits()[i];
                        col_nulls.push(is_null);
                        if is_null {
                            col_str.push(None);
                        } else {
                            let s = buf.get(i).unwrap_or(&[]);
                            col_str.push(std::str::from_utf8(s).ok().map(std::borrow::Cow::Borrowed));
                        }
                    }
                }
                // 热区尾块逐值回退列：CompactValue 按目标 Arrow 类型逐值转换
                //（值形态由 schema 白名单保证：I64 列只会有 I64/Null）。老路径
                // JSON 物化对这批行是 to_json/to_string——I64/F64/Bool/Str 原生
                // 值往返无损，逐值直转无漂移。
                ChunkColumn::Compact(vals) => match dt {
                    DataType::Int64 => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_i64.push(match v {
                                pks_common::value::CompactValue::I64(x) => *x,
                                _ => 0,
                            });
                        }
                    }
                    DataType::Float64 => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_f64.push(match v {
                                pks_common::value::CompactValue::F64(x) => *x,
                                _ => 0.0,
                            });
                        }
                    }
                    DataType::Boolean => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            col_bool.push(matches!(v, pks_common::value::CompactValue::Bool(true)));
                        }
                    }
                    _ => {
                        for (i, v) in vals.iter().enumerate() {
                            let is_null = v.is_null();
                            col_nulls.push(is_null);
                            match v {
                                pks_common::value::CompactValue::SmallStr(ss) => {
                                    col_str.push(Some(std::borrow::Cow::Borrowed(ss.as_str())))
                                }
                                pks_common::value::CompactValue::String(st) => {
                                    col_str.push(Some(std::borrow::Cow::Borrowed(st.as_str())))
                                }
                                _ => col_str.push(None),
                            }
                        }
                    }
                },
                // U64/Decimal128 数值族：老路径 JSON 物化后这些列可能落 Int64 或
                // Utf8（值而定），直通原生 U64/Decimal128 类型即漂移 → 降级
                _ => return Ok(None),
            }
        }

        // 组列（null 位图统一转 Arrow NullBuffer）
        let arr: ArrayRef = match dt {
            DataType::Int64 => Arc::new(Int64Array::new(
                col_i64.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            DataType::Float64 => Arc::new(Float64Array::new(
                col_f64.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            DataType::Boolean => Arc::new(BooleanArray::new(
                col_bool.into(),
                Some(NullBuffer::from(col_nulls)),
            )),
            _ => {
                // Utf8：Option<Cow<str>> 逐值追加（null 由 builder 语义承载）
                let mut sb = arrow_array::builder::StringBuilder::with_capacity(
                    col_str.len(),
                    col_str.len() * 16,
                );
                for v in col_str {
                    match v {
                        Some(s) => sb.append_value(s.as_ref()),
                        None => sb.append_null(),
                    }
                }
                Arc::new(sb.finish())
            }
        };
        arrays.push(arr);
    }

    // ── 4. RecordBatch → IPC stream → base64 ──
    let schema = Schema::new(
        sorted_names
            .iter()
            .zip(&arrow_types)
            .map(|(n, t)| Field::new(n.as_str(), t.clone(), true))
            .collect::<Vec<_>>(),
    );
    let batch = arrow_array::RecordBatch::try_new(std::sync::Arc::new(schema), arrays)
        .map_err(|e| format!("passthrough batch assemble: {e}"))?;
    let mut buf: Vec<u8> = Vec::with_capacity(batch.get_array_memory_size());
    let mut writer = StreamWriter::try_new(&mut buf, batch.schema().as_ref())
        .map_err(|e| format!("passthrough ipc init: {e}"))?;
    writer
        .write(&batch)
        .map_err(|e| format!("passthrough ipc write: {e}"))?;
    writer
        .finish()
        .map_err(|e| format!("passthrough ipc finish: {e}"))?;
    Ok(Some(base64::engine::general_purpose::STANDARD.encode(buf)))
}

/// VarStr 列行数（offsets.len()-1 与 nulls 长度取小——防御不一致输入）
#[cfg(feature = "payload_formats")]
fn values_len(offsets: &[u32], nulls: &pks_common::storage_backend::NullMask) -> usize {
    offsets.len().saturating_sub(1).min(nulls.bits().len())
}
