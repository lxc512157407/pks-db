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
                    // D4 同步：值消费侧与 schema 侧同为微秒；plan65 S1 起
                    // naive = tz None、timestamptz = Some("+00:00")
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        None,
                    ),
                    values,
                    nulls,
                ),
                (
                    FieldType::TimestampTz,
                    Some(ChunkColumn::I64 { values, nulls }),
                ) => primitive_i64_from_parts(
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
                    // D4 同步：与 owned 路径同为微秒；plan65 S1 起 naive
                    // 无 tz 串（timestamptz 由下一臂承接）
                    DataType::Timestamp(
                        datafusion::arrow::datatypes::TimeUnit::Microsecond,
                        None,
                    ),
                    Arc::clone(&values),
                    &nulls,
                ),
                (
                    FieldType::TimestampTz,
                    Some(ChunkColumn::SharedI64 { values, nulls }),
                ) => primitive_shared(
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
