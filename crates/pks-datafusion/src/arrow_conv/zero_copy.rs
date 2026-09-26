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
pub fn columnar_chunk_into_record_batch(
    chunk: crate::storage::pks_backend::ColumnarChunk,
    visible_fields: &[FieldDef],
    schema: SchemaRef,
) -> ArrowResult<RecordBatch> {
    let n = chunk.num_rows();
    if n == 0 {
        return Ok(RecordBatch::new_empty(schema));
    }
    // 名 → chunk 列下标；列包成 Option 供逐列 take（消费后置 None）
    let mut col_index: HashMap<&str, usize> = HashMap::with_capacity(chunk.field_names.len());
    for (i, name) in chunk.field_names.iter().enumerate() {
        col_index.insert(name.as_str(), i);
    }
    let mut columns: Vec<Option<crate::storage::pks_backend::ChunkColumn>> =
        chunk.columns.into_iter().map(Some).collect();

    // Fast path：chunk.field_names 顺序与 visible_fields 一致时跳过 HashMap 查找
    let field_count = visible_fields.len();
    let chunk_name_count = chunk.field_names.len();
    let direct_match = field_count == chunk_name_count
        && visible_fields
            .iter()
            .zip(&chunk.field_names)
            .all(|(f, n)| f.name == *n);

    let out_cols: Vec<ArrayRef> = {
        let mut next_idx = 0usize;
        visible_fields
            .iter()
            .map(|f| {
                let taken = if direct_match {
                    // 顺序一致：直接按序 take（省 HashMap 查找）
                    let idx = next_idx;
                    next_idx += 1;
                    columns.get_mut(idx).and_then(|c| c.take())
                } else {
                    col_index
                        .get(f.name.as_str())
                        .copied()
                        .and_then(|ci| columns.get_mut(ci).and_then(|c| c.take()))
                };
                match (&f.field_type, taken) {
                (FieldType::I64 | FieldType::Serial, Some(ChunkColumn::I64 { values, nulls })) => {
                    primitive_i64_from_parts(DataType::Int64, values, nulls)
                }
                (
                    FieldType::Timestamp,
                    Some(ChunkColumn::I64 { values, nulls }),
                ) => primitive_i64_from_parts(
                    // D4 同步（2026-09-22）：值消费侧与 schema 侧同为微秒+UTC
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        Some("+00:00".into()),
                    ),
                    values,
                    nulls,
                ),
                (FieldType::Date, Some(ChunkColumn::I64 { values, nulls })) => {
                    // i64→i32 必须重表示（非零拷贝），但单遍转换仍省中间 Option 层
                    let vals: Vec<i32> = values.into_iter().map(|x| x as i32).collect();
                    primitive_i32_from_parts(DataType::Date32, vals, nulls)
                }
                (FieldType::F64, Some(ChunkColumn::F64 { values, nulls })) => {
                    primitive_f64_from_parts(DataType::Float64, values, nulls)
                }
                (FieldType::Bool, Some(ChunkColumn::Bool { values, nulls })) => {
                    boolean_from_parts(values, nulls)
                }
                (
                    FieldType::String | FieldType::Json | FieldType::Enum { .. },
                    Some(ChunkColumn::VarStr {
                        bytes,
                        offsets,
                        nulls,
                    }),
                ) => {
                    // SIMD 校验（simdjson 团队算法，AVX2/SSE4.2 运行时探测，safe API，
                    // drop-in 替换 std::str::from_utf8）：标量版 ~1-2GB/s，SIMD 版
                    // 十几 GB/s——60 万行字符串列的全块预检是大头之一。
                    // basic flavor 整块扫完才报错；本预检语义本就是"整体通过走
                    // 零拷贝 / 任一坏值整列回落逐值"，与 basic 的失败模型匹配。
                    if simdutf8::basic::from_utf8(&bytes).is_ok() {
                        utf8_from_parts(bytes, offsets, nulls)
                    } else {
                        // 整块含无效 UTF-8：回落借用版逐值路径（坏值→null 旧语义）
                        let col = ChunkColumn::VarStr {
                            bytes,
                            offsets,
                            nulls,
                        };
                        Ok(build_column_from_chunk(&f.field_type, &col))
                    }
                }
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::Decimal128 {
                        values,
                        scale: col_scale,
                        nulls,
                    }),
                ) => {
                    let s_i8: i8 = *scale as i8;
                    if col_scale as i8 == s_i8 {
                        // scale 一致：零拷贝（Buffer::from_vec 移交 Vec 堆分配，无需 clone）
                        primitive_data_builder(
                            DataType::Decimal128(*precision, s_i8),
                            values.len(),
                            Buffer::from_vec(values),
                            nulls,
                        )
                    } else {
                        // scale 不一致：逐值 rescale
                        let v: Vec<Option<i128>> = values
                            .iter()
                            .zip(nulls.iter())
                            .map(|(&raw, &nl)| {
                                if nl {
                                    None
                                } else {
                                    Some(
                                        crate::storage::pks_backend::decimal::rescale_i128(
                                            raw, col_scale, *scale,
                                        )
                                        .unwrap_or(raw),
                                    )
                                }
                            })
                            .collect();
                        let arr: ArrayRef = Arc::new(
                            Decimal128Array::from(v)
                                .with_precision_and_scale(*precision, s_i8)?,
                        );
                        Ok(arr)
                    }
                }
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::VarStr {
                        bytes,
                        offsets,
                        nulls,
                    }),
                ) => decimal_from_parts(bytes, offsets, nulls, *precision, *scale as i8),
                // ── plan32 G2：干净块共享列的零拷贝包装（Arc→Arrow，无 gather）──
                // values/nulls 直接 from_custom_allocation（Arc<dyn Allocation>
                // blanket impl），与 owned 路径逐值等价（对拍测试锁定）。
                (FieldType::I64 | FieldType::Serial, Some(ChunkColumn::SharedI64 { values, nulls })) => {
                    primitive_shared(DataType::Int64, Arc::clone(&values), &nulls)
                }
                (
                    FieldType::Timestamp,
                    Some(ChunkColumn::SharedI64 { values, nulls }),
                ) => primitive_shared(
                    // D4 同步（2026-09-22）：共享列零拷贝路径与 owned 路径同为微秒+UTC
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        Some("+00:00".into()),
                    ),
                    Arc::clone(&values),
                    &nulls,
                ),
                (FieldType::Date, Some(ChunkColumn::SharedI64 { values, nulls })) => {
                    // Date 语义：i64 域窄化为 i32 必须重表示（与 owned 路径一致）
                    let vals: Vec<i32> = values.iter().map(|&x| x as i32).collect();
                    primitive_i32_from_parts(DataType::Date32, vals, nulls.as_ref().clone())
                }
                (FieldType::F64, Some(ChunkColumn::SharedF64 { values, nulls })) => {
                    primitive_shared(DataType::Float64, Arc::clone(&values), &nulls)
                }
                (FieldType::Bool, Some(ChunkColumn::SharedBool { values, nulls })) => {
                    boolean_from_parts(values.as_ref().clone(), nulls.as_ref().clone())
                }
                (
                    FieldType::String | FieldType::Json | FieldType::Enum { .. },
                    Some(ChunkColumn::SharedVarStr { buf, nulls }),
                ) => Ok(utf8_shared_from_parts(Arc::clone(&buf), nulls.as_ref().clone())
                    .unwrap_or_else(|| {
                        // 整块含无效 UTF-8：回落借用版逐值路径（坏值→null 旧语义）
                        let col = shared_varstr_to_borrowed(&buf, &nulls);
                        build_column_from_chunk(&f.field_type, &col)
                    })),
                (
                    FieldType::Decimal { precision, scale },
                    Some(ChunkColumn::SharedDecimal128 {
                        values,
                        scale: col_scale,
                        nulls,
                    }),
                ) => {
                    let s_i8: i8 = *scale as i8;
                    if col_scale as i8 == s_i8 {
                        primitive_shared(
                            DataType::Decimal128(*precision, s_i8),
                            Arc::clone(&values),
                            &nulls,
                        )
                    } else {
                        // scale 不一致：逐值 rescale（与 owned 路径同构）
                        let v: Vec<Option<i128>> = values
                            .iter()
                            .zip(nulls.iter())
                            .map(|(&raw, &nl)| {
                                if nl {
                                    None
                                } else {
                                    Some(
                                        crate::storage::pks_backend::decimal::rescale_i128(
                                            raw, col_scale, *scale,
                                        )
                                        .unwrap_or(raw),
                                    )
                                }
                            })
                            .collect();
                        let arr: ArrayRef = Arc::new(
                            Decimal128Array::from(v)
                                .with_precision_and_scale(*precision, s_i8)?,
                        );
                        Ok(arr)
                    }
                }
                // 类型不匹配（如 I64 字段遇 U64/Compact 列）：借用回落，语义与旧路径一致
                (ft, Some(other)) => Ok(build_column_from_chunk(ft, &other)),
                // chunk 缺此列 → 全 null（与借用版 field_names 缺失语义一致）
                (_, None) => {
                    let nulls: Vec<Option<&CompactValue>> = vec![None; n];
                    Ok(build_column(&f.field_type, &nulls))
                }
            }
        })
        .collect::<ArrowResult<Vec<_>>>()?
    };

    RecordBatch::try_new(schema, out_cols)
}

pub(super) fn primitive_data_builder(
    dt: DataType,
    len: usize,
    values_buf: Buffer,
    nulls: NullMask,
) -> ArrowResult<ArrayRef> {
    let mut b = ArrayDataBuilder::new(dt).len(len).add_buffer(values_buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, len)));
    }
    Ok(make_array(b.build()?))
}

/// NullMask(true=NULL) → Arrow NullBuffer(validity=true 有效)
/// 零中转位图打包（单道压缩，免 Vec<bool> 中转）。
pub(super) fn nullmask_to_validity(nulls: &NullMask, len: usize) -> NullBuffer {
    let mut builder = datafusion::arrow::array::builder::NullBufferBuilder::new(len);
    for i in 0..len {
        builder.append(!nulls.get(i).copied().unwrap_or(true));
    }
    builder.finish().expect("NullBufferBuilder len>0 yields buffer")
}

pub(super) fn primitive_i64_from_parts(dt: DataType, values: Vec<i64>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

pub(super) fn primitive_i32_from_parts(dt: DataType, values: Vec<i32>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

pub(super) fn primitive_f64_from_parts(dt: DataType, values: Vec<f64>, nulls: NullMask) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

/// `ArrowNativeType` 的内部替身（arrow 门面未 re-export 该 trait）。
/// 约束覆盖 `Allocation` blanket impl（`RefUnwindSafe + Send + Sync`）所需。
pub(super) trait SharedNative: std::panic::RefUnwindSafe + Send + Sync + 'static {}
impl SharedNative for i64 {}
impl SharedNative for f64 {}
impl SharedNative for i128 {}

/// 共享列（`Arc<Vec<T>>`）→ Arrow 原生数组（values 零拷贝，nulls 位打包）。
///
/// SAFETY（`Buffer::from_custom_allocation` 契约）：ptr/len 来自 owner 持有的
/// `Vec<T>` 堆内存；owner（Arc 本体）移进 Buffer 的 Custom deallocation，
/// 引用计数保证 ptr 在 Buffer 存活期间有效。本函数之后无人通过原 Arc 改写
/// 该 Vec——共享仅发生在干净块（无删除/无热区覆盖/已 finalize），update 走
/// unfinalize→pending 整值替换，不原地改 Arc 内 Vec。
/// nulls 语义与 owned 路径一致（true=NULL → validity 取反）；全 false 省略。
#[allow(clippy::expect_used)] // NonNull::new 永远 Some（Vec 指针永不 null）
pub(super) fn primitive_shared<T: SharedNative>(
    dt: DataType,
    values: Arc<Vec<T>>,
    nulls: &Arc<NullMask>,
) -> ArrowResult<ArrayRef> {
    let byte_len = values.len() * std::mem::size_of::<T>();
    // 取元素数据指针：`Arc::as_ptr` 给的是 Vec 结构体（头三字）的地址，
    // 必须再 deref 一层拿 Vec 的堆缓冲（p0 e2e 曾在此翻车：头部字节当值读）。
    let ptr = values.as_ptr() as *const u8 as *mut u8;
    // SAFETY：见函数文档
    let buf = unsafe {
        datafusion::arrow::buffer::Buffer::from_custom_allocation(
            std::ptr::NonNull::new(ptr).expect("Vec allocation is non-null"),
            byte_len,
            values,
        )
    };
    let mut b = ArrayDataBuilder::new(dt).len(nulls.len()).add_buffer(buf);
    if nulls.null_count() > 0 {
        b = b.nulls(Some(nullmask_to_validity(&nulls, nulls.len())));
        }
    Ok(make_array(b.build()?))
}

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
        // Timestamp ← I64 chunk
        (FieldType::Timestamp, ChunkColumn::I64 { values, nulls }) => {
            let v: Vec<Option<i64>> = values
                .iter()
                .zip(nulls.iter())
                .map(|(&x, &nl)| if nl { None } else { Some(x) })
                .collect();
            // D4（2026-09-22）：物理值恒微秒——TimestampSecondArray 使亚秒
            // 丢失且与 schema 侧 Microsecond 不符（wide_schema 测试实锤）。
            // with_timezone_utc 对齐 schema 侧 Timestamp(Microsecond, "+00:00")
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
