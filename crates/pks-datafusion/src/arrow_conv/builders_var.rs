//! 变长列构造（自 zero_copy.rs 1:1 下沉）：utf8/bool/decimal/build_column。

use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{ChunkColumn, CompactValue, NullMask};
use datafusion::arrow::array::{
    ArrayDataBuilder, ArrayRef, BinaryArray, BooleanArray, Date32Array, Decimal128Array,
    Float32Array, Float64Array, Int64Array, StringArray, Time64MicrosecondArray,
    TimestampMicrosecondArray, UInt16Array, UInt32Array, UInt64Array, UInt8Array, make_array,
};
use datafusion::arrow::buffer::{BooleanBuffer, Buffer, NullBuffer};
use datafusion::arrow::datatypes::{DataType, SchemaRef};
use std::collections::HashMap;
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::sync::Arc;

/// SharedVarStr → Utf8 `StringArray`：bytes 缓冲零拷贝（owner = Arc<VarLenBuffer>），
/// offsets 单遍 u32→i32、nulls 位打包（与 owned 路径 `utf8_from_parts` 同构）。
/// 整块 UTF-8 预检失败返回 None（调用方回落借用版逐值路径，坏值→null 旧语义）。
#[allow(clippy::expect_used)] // NonNull::new 永远 Some（Vec 指针永不 null）
pub(super) fn utf8_shared_from_parts(
    buf: Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: NullMask,
) -> Option<ArrayRef> {
    if simdutf8::basic::from_utf8(buf.raw_bytes()).is_err() {
        return None;
    }
    debug_assert!(
        buf.raw_bytes().len() <= i32::MAX as usize,
        "chunk-level VarStr bytes exceed i32 offset domain (guaranteed by chunking)"
    );
    let offs: Vec<i32> = buf.offsets().iter().map(|&o| o as i32).collect();
    let byte_len = buf.raw_bytes().len();
    let ptr = buf.raw_bytes().as_ptr() as *mut u8;
    // SAFETY：ptr/len 来自 owner（Arc<VarLenBuffer>）持有的 bytes Vec；owner
    // clone 移交 Buffer 后由 Custom deallocation 保管，VarLenBuffer 不可变
    // （干净块才共享）。先绑定再传参，让 Arc<VarLenBuffer>→Arc<dyn Allocation>
    // 的 unsized coercion 落在函数参数位置。
    let owner: Arc<crate::storage::columnar_store::types::VarLenBuffer> = Arc::clone(&buf);
    let bytes_buf = unsafe {
        datafusion::arrow::buffer::Buffer::from_custom_allocation(
            std::ptr::NonNull::new(ptr).expect("VarLenBuffer bytes allocation is non-null"),
            byte_len,
            owner,
        )
    };
    let mut b = ArrayDataBuilder::new(DataType::Utf8)
        .len(nulls.len())
        .add_buffer(Buffer::from_vec(offs))
        .add_buffer(bytes_buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Some(make_array(b.build().ok()?))
}

/// SharedVarStr → 借用版 VarStr（整块 UTF-8 预检失败的回落路径用）。
pub(super) fn shared_varstr_to_borrowed(
    buf: &Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: &Arc<NullMask>,
) -> ChunkColumn {
    ChunkColumn::VarStr {
        bytes: buf.raw_bytes().to_vec(),
        offsets: buf.offsets().to_vec(),
        nulls: nulls.as_ref().clone(),
    }
}

/// 布尔列一次位打包（plan27 W4）。
pub(super) fn boolean_from_parts(values: Vec<bool>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    let bits = BooleanBuffer::from(values);
    let mut b = ArrayDataBuilder::new(DataType::Boolean)
        .len(bits.len())
        .add_buffer(bits.into_inner());
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

/// VarStr → Utf8 `StringArray` 结构零拷贝（plan27 W3）。
///
/// `bytes` 缓冲整体移交；offsets 单遍 u32→i32（N+1 个元素，纳秒级）；
/// 调用方须先预检 bytes 整体 UTF-8 有效。`build()` 的 `validate_data()`
/// 自带 offsets 单调性与 UTF-8 复检（safe 路径，无 unsafe）。
pub(super) fn utf8_from_parts(bytes: Vec<u8>, offsets: Vec<u32>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    debug_assert!(
        bytes.len() <= i32::MAX as usize,
        "chunk-level VarStr bytes exceed i32 offset domain (guaranteed by chunking)"
    );
    let offs: Vec<i32> = offsets.into_iter().map(|o| o as i32).collect();
    let mut b = ArrayDataBuilder::new(DataType::Utf8)
        .len(nulls.len())
        .add_buffer(Buffer::from_vec(offs))
        .add_buffer(Buffer::from_vec(bytes));
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

/// VarStr → `Decimal128Array` 单遍直解（plan27 W4）。
///
/// null / 无效 UTF-8 / parse 失败均产 null（与借用版逐值语义一致）；
/// i128 值经 `Buffer::from_vec` 移交。类型声明携带 FieldType 的 p/s。
pub(super) fn decimal_from_parts(
    bytes: Vec<u8>,
    offsets: Vec<u32>,
    nulls: NullMask,
    precision: u8,
    scale: i8,
) -> ArrowResult<ArrayRef> {
    let mut values: Vec<i128> = Vec::with_capacity(nulls.len());
    let mut out_nulls: Vec<bool> = Vec::with_capacity(nulls.len());
    for i in 0..nulls.len() {
        let parsed = if nulls.get(i).copied().unwrap_or(true) {
            None
        } else {
            let (s, e) = (
                offsets.get(i).copied().unwrap_or(0) as usize,
                offsets.get(i + 1).copied().unwrap_or(0) as usize,
            );
            bytes
                .get(s..e)
                .and_then(|seg| std::str::from_utf8(seg).ok())
                .and_then(|txt| parse_decimal_to_i128(txt, scale.max(0) as u8))
        };
        match parsed {
            Some(v) => {
                values.push(v);
                out_nulls.push(false);
            }
            None => {
                values.push(0);
                out_nulls.push(true);
            }
        }
    }
    let mut b = ArrayDataBuilder::new(DataType::Decimal128(precision, scale))
        .len(values.len())
        .add_buffer(Buffer::from_vec(values));
    if out_nulls.iter().any(|&x| x) {
        let mut builder = datafusion::arrow::array::builder::NullBufferBuilder::new(out_nulls.len());
        for &nl in &out_nulls {
            builder.append(!nl);
        }
        b = b.nulls(builder.finish());
        }
    Ok(make_array(b.build()?))
}

/// 单列 typed 载体 → Arrow 数组。
///
/// 匹配的 (FieldType, ChunkColumn) 组合走 typed 快路径（无逐值枚举分派）；
/// 其余组合逐值 `get_compact` 还原后走 [build_column]——与旧逐值路径语义等价
/// （含 U64→I64 的越界转 null、VarStr 无效 UTF-8 → null 等边界）。
pub(super) fn build_column_from_chunk(ft: &FieldType, col: &crate::storage::pks_backend::ChunkColumn) -> ArrayRef {
    use crate::storage::pks_backend::ChunkColumn;

    match (ft, col) {
        // Int64/Serial ← I64 chunk：纯 zip，无枚举分派
        (FieldType::I64 | FieldType::Serial, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(Int64Array::from(v))
        }
        // Date ← I64 chunk：as i32 与 build_column 的 Date 分支一致
        (FieldType::Date, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i32>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x as i32) })
                .collect();
            Arc::new(datafusion::arrow::array::Date32Array::from(v))
        }
        // Timestamp ← I64 chunk（naive：无 tz 串；timestamptz 见下一臂）
        (FieldType::Timestamp, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            // D4（2026-09-22）：物理值恒微秒——TimestampSecondArray 使亚秒
            // 丢失且与 schema 侧 Microsecond 不符（wide_schema 测试实锤）。
            // plan65 S1：naive 列 schema 为 Timestamp(µs, None)，数组不带 tz。
            Arc::new(datafusion::arrow::array::TimestampMicrosecondArray::from(v))
        }
        // TimestampTz ← I64 chunk（schema 侧 Timestamp(µs, Some("+00:00"))）
        (FieldType::TimestampTz, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(
                datafusion::arrow::array::TimestampMicrosecondArray::from(v)
                    .with_timezone_utc(),
            )
        }
        // Float64 ← F64 chunk
        (FieldType::F64, ChunkColumn::F64 { values, nulls }) => {
            let v: Vec<Option<f64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(Float64Array::from(v))
        }
        // Boolean ← Bool chunk
        (FieldType::Bool, ChunkColumn::Bool { values, nulls }) => {
            let v: Vec<Option<bool>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            Arc::new(BooleanArray::from(v))
        }
        // Utf8 ← VarStr chunk：借引 slices 零逐值 String 分配
        (
            FieldType::String | FieldType::Json | FieldType::Enum { .. },
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            },
        ) => {
            let v: Vec<Option<&str>> = (0..nulls.len())
                .map(|i| {
                    if nulls.get(i).copied().unwrap_or(true) {
                        return None;
                    }
                    let (s, e) = (
                        offsets.get(i).copied().unwrap_or(0) as usize,
                        offsets.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    bytes.get(s..e).and_then(|seg| std::str::from_utf8(seg).ok())
                })
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        // Decimal ← Decimal128 chunk：借引 i128 slice，逐值构造（ borrowed 路径不能零拷贝）
        (
            FieldType::Decimal { precision, scale },
            ChunkColumn::Decimal128 {
                values,
                scale: col_scale,
                nulls,
            },
        ) => {
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&raw, &nl)| {
                    if nl {
                        None
                    } else if *col_scale as i8 == s_i8 {
                        Some(raw)
                    } else {
                        Some(
                            crate::storage::pks_backend::decimal::rescale_i128(
                                raw, *col_scale, *scale,
                            )
                            .unwrap_or(raw),
                        )
                    }
                })
                .collect();
            // 真不变量：p/s 已由 FieldType::Decimal 构造校验，恒在 Decimal128 域内
            #[allow(clippy::unwrap_used)] // 真不变量：p/s 已由 FieldType::Decimal 构造校验
            let arr = Decimal128Array::from(v).with_precision_and_scale(p, s_i8).unwrap();
            Arc::new(arr)
        }
        // Decimal ← VarStr chunk：从 &str 切片直解 i128，无中间 String
        (
            FieldType::Decimal { precision, scale },
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            },
        ) => {
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = (0..nulls.len())
                .map(|i| {
                    if nulls.get(i).copied().unwrap_or(true) {
                        return None;
                    }
                    let (s, e) = (
                        offsets.get(i).copied().unwrap_or(0) as usize,
                        offsets.get(i + 1).copied().unwrap_or(0) as usize,
                    );
                    bytes
                        .get(s..e)
                        .and_then(|seg| std::str::from_utf8(seg).ok())
                        .and_then(|txt| parse_decimal_to_i128(txt, *scale))
                })
                .collect();
            // 真不变量：p/s 已由 FieldType::Decimal 构造校验，恒在 Decimal128 域内
            #[allow(clippy::unwrap_used)] // 真不变量：p/s 已由 FieldType::Decimal 构造校验
            let arr = Decimal128Array::from(v).with_precision_and_scale(p, s_i8).unwrap();
            Arc::new(arr)
        }
        // 其余组合（类型不匹配 / Compact 回退列）：逐值还原走旧路径，语义零偏差
        _ => {
            let owned: Vec<CompactValue> = (0..col.len()).map(|i| col.get_compact(i)).collect();
            let col_vals: Vec<Option<&CompactValue>> = owned
                .iter()
                .map(|cv| if cv.is_null() { None } else { Some(cv) })
                .collect();
            build_column(ft, &col_vals)
        }
    }
}
