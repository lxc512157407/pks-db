//! Arrow 类型转换层（纯函数，无副作用）
//!
//! 把 PKS 存储类型（`FieldType` / `CompactValue` / `Row`）映射到 Arrow 内存格式。
//! 建立在 `datafusion::arrow` re-export 之上，**不单独依赖 arrow crate**，杜绝版本错配。
//!
//! 设计：ColumnValue/CompactValue 与 Arrow 类型一一对应，按 `EntityDef` 字段类型选 builder。

use crate::entity::{EntityDef, FieldDef, FieldType};
use crate::storage::pks_backend::decimal::parse_decimal_to_i128;
use crate::storage::pks_backend::{ChunkColumn, CompactValue, Row};
use datafusion::arrow::array::{
    Array, ArrayDataBuilder, ArrayRef, BinaryArray, BooleanArray, Decimal128Array, Float64Array,
    Int64Array, StringArray, make_array,
};
use datafusion::arrow::buffer::{BooleanBuffer, Buffer, NullBuffer};
use datafusion::arrow::datatypes::{DataType, Field, Fields, Schema, SchemaRef};
use datafusion::arrow::error::Result as ArrowResult;
use datafusion::arrow::record_batch::RecordBatch;
use std::collections::HashMap;
use std::sync::Arc;

/// `FieldType` → Arrow `DataType`
pub fn field_type_to_arrow(ft: &FieldType) -> DataType {
    match ft {
        // 原有基础类型
        FieldType::I64 => DataType::Int64,
        FieldType::F64 => DataType::Float64,
        FieldType::String => DataType::Utf8,
        FieldType::Bool => DataType::Boolean,
        FieldType::Bytes => DataType::Binary,
        FieldType::Json => DataType::Utf8, // JSON 序列化为字符串存储

        // 🎯 新增类型的 Arrow 映射
        FieldType::Date => DataType::Date32, // Date 类型映射到 Arrow Date32
        FieldType::Timestamp => {
            DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Second, None)
        } // 秒级时间戳
        FieldType::Decimal { precision, scale } => {
            // Decimal 类型映射到 Arrow Decimal128
            DataType::Decimal128(*precision as u8, *scale as i8)
        }
        FieldType::Enum { .. } => DataType::Utf8, // Enum 作为字符串存储
        FieldType::Array { .. } => DataType::List(
            Arc::new(datafusion::arrow::datatypes::Field::new(
                "item",
                DataType::Utf8,
                true,
            )), // 简化：数组字段
        ),
        FieldType::Struct { .. } => DataType::Struct(
            Fields::empty(), // 简化：空字段集合
        ),
        FieldType::Uuid => DataType::FixedSizeBinary(16), // UUID 固定16字节
        FieldType::Serial => DataType::Int64,             // Serial 映射到 Int64
    }
}

/// `&[FieldDef]` → Arrow `Schema`（字段顺序、nullability 对齐）。
/// 支持任意列子集，便于投影下推（#2）。
///
/// **hidden 列排除**：`FieldDef.hidden` 的列不进 Arrow schema——DataFusion 路径
/// 的 `SELECT *` 不暴露 hidden 列（与 DSQP 路径 field_security 语义对齐；
/// 归属列 `_pks_owner` 依赖此机制对用户不可见）。显式引用 hidden 列会因
/// schema 中不存在而报"列不存在"（与 PG 对系统目录列的处理相当）。
/// 批量构建路径（`columnar_chunk_to_record_batch`）传"全字段"作为投影目标，
/// 因此同样受益于此过滤。
pub fn fields_to_schema(fields: &[FieldDef]) -> SchemaRef {
    let arrow_fields: Vec<Field> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| Field::new(&f.name, field_type_to_arrow(&f.field_type), f.nullable))
        .collect();
    Arc::new(Schema::new(arrow_fields))
}

/// `EntityDef` → Arrow `Schema`（全字段）。
pub fn entity_to_arrow_schema(entity: &EntityDef) -> SchemaRef {
    fields_to_schema(&entity.fields)
}

/// `ColumnarChunk`（存储层列直出块）→ `RecordBatch`（P0 改造）。
///
/// 与 `rows_to_record_batch` 等价性：同一 `build_column` 按字段类型构建列，
/// Null 语义一致（`CompactValue::Null` → Arrow null）。
/// 列序对齐：按 `fields`（投影 FieldDef，含类型）顺序取 chunk 中同名列；
/// chunk 中缺失的列输出全 null（与行路径 field_names 缺失语义一致）。
/// 返回 `None` 当且仅当 chunk 行数为 0（DataFusion 空 batch 无意义）。
pub fn columnar_chunk_to_record_batch(
    chunk: &crate::storage::pks_backend::ColumnarChunk,
    fields: &[FieldDef],
) -> ArrowResult<RecordBatch> {
    // chunk.field_names → 列索引（chunk 自身列序与 fields 可能不同）
    let col_index: HashMap<&str, usize> = chunk
        .field_names
        .iter()
        .map(|n| n.as_str())
        .enumerate()
        .map(|(i, n)| (n, i))
        .collect();

    let columns: Vec<ArrayRef> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            match col_index.get(f.name.as_str()).copied() {
                Some(ci) => build_column_from_chunk(&f.field_type, &chunk.columns[ci]),
                None => {
                    // chunk 无此列（投影不匹配的兜底）→ 全 null 列
                    let n = chunk.num_rows();
                    let nulls: Vec<Option<&CompactValue>> = vec![None; n];
                    build_column(&f.field_type, &nulls)
                }
            }
        })
        .collect();

    RecordBatch::try_new(fields_to_schema(fields), columns)
}

/// 预计算 chunk 列名→索引映射（避免每 chunk 重建 HashMap）。
pub struct ColumnMapping {
    index: HashMap<String, usize>,
}

impl ColumnMapping {
    pub fn build(field_names: &[String]) -> Self {
        let mut index = HashMap::with_capacity(field_names.len());
        for (i, name) in field_names.iter().enumerate() {
            index.insert(name.clone(), i);
        }
        Self { index }
    }

    pub fn get(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }
}

/// 消费型零拷贝转换：`ColumnarChunk`（所有权移交）→ `RecordBatch`（plan27 W1）。
///
/// 与 [`columnar_chunk_to_record_batch`] 逐值等价（单测对拍保证），区别在列数据走
/// Arrow `Buffer::from_vec` 所有权移交——Vec 的堆分配直接成为 Arrow buffer，
/// 消灭中间 `Vec<Option<T>>` 与二次拷贝：
/// - 数值族（I64/F64/Timestamp）：values 零拷贝移交 + nulls 位打包；
/// - VarStr → StringArray：bytes 缓冲移交 + offsets 单遍 u32→i32（预检整块 UTF-8，
///   无效则该列回落借用版逐值路径，保持"坏值→null"旧语义）；
/// - Bool：一次位打包；
/// - Decimal(VarStr)：单遍切片直解 i128 + 位打包（null/坏 UTF-8/parse 失败均 → null，
///   与借用版一致）。
///
/// 不可移交的组合（Compact 回退列 / FieldType 与 ChunkColumn 类型不匹配 /
/// chunk 缺列）逐列回落 [`build_column_from_chunk`] / [`build_column`] 借用路径。
/// 调用方须在转换后不再使用 chunk（消费语义）；fields 中同名列重复属
/// EntityDef 层已排除的非法输入，本函数按"第二次出现视为缺列"处理。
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
                    columns[idx].take()
                } else {
                    col_index
                        .get(f.name.as_str())
                        .copied()
                        .and_then(|ci| columns[ci].take())
                };
                match (&f.field_type, taken) {
                (FieldType::I64 | FieldType::Serial, Some(ChunkColumn::I64 { values, nulls })) => {
                    primitive_i64_from_parts(DataType::Int64, values, nulls)
                }
                (
                    FieldType::Timestamp,
                    Some(ChunkColumn::I64 { values, nulls }),
                ) => primitive_i64_from_parts(
                    DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Second, None),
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
                                .with_precision_and_scale(*precision, s_i8)
                                .expect("precision/scale within FieldType::Decimal constraints"),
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
                    DataType::Timestamp(datafusion::arrow::datatypes::TimeUnit::Second, None),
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
                                .with_precision_and_scale(*precision, s_i8)
                                .expect("precision/scale within FieldType::Decimal constraints"),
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

/// 基础类型列（Int64/Float64/Date32/Timestamp…）零拷贝组装（plan27 W2）。
///
/// `values` 经 `Buffer::from_vec` 移交（Vec 堆分配直接成为 Arrow buffer）；
/// `nulls` 全 false 时省略 validity buffer（Arrow 无 null 语义）。
/// 注：arrow 门面未转出 `ArrowNativeType` trait，故按用到的具体类型
/// （i64/i32/f64）各写一个薄封装，共享本组装逻辑。
fn primitive_data_builder(
    dt: DataType,
    len: usize,
    values_buf: Buffer,
    nulls: Vec<bool>,
) -> ArrowResult<ArrayRef> {
    let mut b = ArrayDataBuilder::new(dt).len(len).add_buffer(values_buf);
    if nulls.iter().any(|&x| x) {
        // ChunkColumn.nulls：true = NULL；Arrow validity：true = 有效 → 取反
        let validity: Vec<bool> = nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Ok(make_array(b.build()?))
}

fn primitive_i64_from_parts(dt: DataType, values: Vec<i64>, nulls: Vec<bool>) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

fn primitive_i32_from_parts(dt: DataType, values: Vec<i32>, nulls: Vec<bool>) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

fn primitive_f64_from_parts(dt: DataType, values: Vec<f64>, nulls: Vec<bool>) -> ArrowResult<ArrayRef> {
    primitive_data_builder(dt, values.len(), Buffer::from_vec(values), nulls)
}

// ===== plan32 G2：干净块共享列的 Arc→Arrow 零拷贝包装 =====

/// `ArrowNativeType` 的内部替身（arrow 门面未 re-export 该 trait）。
/// 约束覆盖 `Allocation` blanket impl（`RefUnwindSafe + Send + Sync`）所需。
trait SharedNative: std::panic::RefUnwindSafe + Send + Sync + 'static {}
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
fn primitive_shared<T: SharedNative>(
    dt: DataType,
    values: Arc<Vec<T>>,
    nulls: &Arc<Vec<bool>>,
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
    if nulls.iter().any(|&x| x) {
        let validity: Vec<bool> = nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Ok(make_array(b.build()?))
}

/// SharedVarStr → Utf8 `StringArray`：bytes 缓冲零拷贝（owner = Arc<VarLenBuffer>），
/// offsets 单遍 u32→i32、nulls 位打包（与 owned 路径 `utf8_from_parts` 同构）。
/// 整块 UTF-8 预检失败返回 None（调用方回落借用版逐值路径，坏值→null 旧语义）。
fn utf8_shared_from_parts(
    buf: Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: Vec<bool>,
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
    if nulls.iter().any(|&x| x) {
        let validity: Vec<bool> = nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Some(make_array(b.build().expect("offsets monotonic + UTF-8 pre-checked")))
}

/// SharedVarStr → 借用版 VarStr（整块 UTF-8 预检失败的回落路径用）。
fn shared_varstr_to_borrowed(
    buf: &Arc<crate::storage::columnar_store::types::VarLenBuffer>,
    nulls: &Arc<Vec<bool>>,
) -> ChunkColumn {
    ChunkColumn::VarStr {
        bytes: buf.raw_bytes().to_vec(),
        offsets: buf.offsets().to_vec(),
        nulls: nulls.as_ref().clone(),
    }
}

/// 布尔列一次位打包（plan27 W4）。
fn boolean_from_parts(values: Vec<bool>, nulls: Vec<bool>) -> ArrowResult<ArrayRef> {
    let bits = BooleanBuffer::from(values);
    let mut b = ArrayDataBuilder::new(DataType::Boolean)
        .len(bits.len())
        .add_buffer(bits.into_inner());
    if nulls.iter().any(|&x| x) {
        // 语义反转同 primitive_data_builder（nulls: true=NULL → validity: true=有效）
        let validity: Vec<bool> = nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Ok(make_array(b.build()?))
}

/// VarStr → Utf8 `StringArray` 结构零拷贝（plan27 W3）。
///
/// `bytes` 缓冲整体移交；offsets 单遍 u32→i32（N+1 个元素，纳秒级）；
/// 调用方须先预检 bytes 整体 UTF-8 有效。`build()` 的 `validate_data()`
/// 自带 offsets 单调性与 UTF-8 复检（safe 路径，无 unsafe）。
fn utf8_from_parts(bytes: Vec<u8>, offsets: Vec<u32>, nulls: Vec<bool>) -> ArrowResult<ArrayRef> {
    debug_assert!(
        bytes.len() <= i32::MAX as usize,
        "chunk-level VarStr bytes exceed i32 offset domain (guaranteed by chunking)"
    );
    let offs: Vec<i32> = offsets.into_iter().map(|o| o as i32).collect();
    let mut b = ArrayDataBuilder::new(DataType::Utf8)
        .len(nulls.len())
        .add_buffer(Buffer::from_vec(offs))
        .add_buffer(Buffer::from_vec(bytes));
    if nulls.iter().any(|&x| x) {
        // 语义反转（nulls: true=NULL → validity: true=有效）
        let validity: Vec<bool> = nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Ok(make_array(b.build()?))
}

/// VarStr → `Decimal128Array` 单遍直解（plan27 W4）。
///
/// null / 无效 UTF-8 / parse 失败均产 null（与借用版逐值语义一致）；
/// i128 值经 `Buffer::from_vec` 移交。类型声明携带 FieldType 的 p/s。
fn decimal_from_parts(
    bytes: Vec<u8>,
    offsets: Vec<u32>,
    nulls: Vec<bool>,
    precision: u8,
    scale: i8,
) -> ArrowResult<ArrayRef> {
    let mut values: Vec<i128> = Vec::with_capacity(nulls.len());
    let mut out_nulls: Vec<bool> = Vec::with_capacity(nulls.len());
    for i in 0..nulls.len() {
        let parsed = if nulls[i] {
            None
        } else {
            let (s, e) = (offsets[i] as usize, offsets[i + 1] as usize);
            std::str::from_utf8(&bytes[s..e])
                .ok()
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
        // out_nulls: true=无效 → validity: true=有效（取反）
        let validity: Vec<bool> = out_nulls.iter().map(|x| !x).collect();
        b = b.nulls(Some(NullBuffer::from(validity)));
    }
    Ok(make_array(b.build()?))
}

/// 单列 typed 载体 → Arrow 数组。
///
/// 匹配的 (FieldType, ChunkColumn) 组合走 typed 快路径（无逐值枚举分派）；
/// 其余组合逐值 `get_compact` 还原后走 [build_column]——与旧逐值路径语义等价
/// （含 U64→I64 的越界转 null、VarStr 无效 UTF-8 → null 等边界）。
fn build_column_from_chunk(ft: &FieldType, col: &crate::storage::pks_backend::ChunkColumn) -> ArrayRef {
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
            Arc::new(datafusion::arrow::array::TimestampSecondArray::from(v))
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
                    if nulls[i] {
                        return None;
                    }
                    let (s, e) = (offsets[i] as usize, offsets[i + 1] as usize);
                    std::str::from_utf8(&bytes[s..e]).ok()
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
            Arc::new(
                Decimal128Array::from(v)
                    .with_precision_and_scale(p, s_i8)
                    .expect("precision/scale within FieldType::Decimal constraints"),
            )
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
                    if nulls[i] {
                        return None;
                    }
                    let (s, e) = (offsets[i] as usize, offsets[i + 1] as usize);
                    std::str::from_utf8(&bytes[s..e])
                        .ok()
                        .and_then(|txt| parse_decimal_to_i128(txt, *scale))
                })
                .collect();
            Arc::new(
                Decimal128Array::from(v)
                    .with_precision_and_scale(p, s_i8)
                    .expect("precision/scale within FieldType::Decimal constraints"),
            )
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

/// 从一组 `Row` 构建 `RecordBatch`，列由 `fields` 显式指定（支持投影子集，#2）。
///
/// - schema 取自 `fields_to_schema(fields)`。
/// - 同表所有行共享同一份 `Arc<Vec<String>> field_names`（见 `Row` 文档），
///   因此字段名→值索引的映射只构建一次；即便 `Row.field_names` 顺序与 `fields` 不同也能正确对齐。
/// - 某字段在某行缺失或为 `CompactValue::Null` → 写入 Arrow null。
pub fn rows_to_record_batch(rows: &[Row], fields: &[FieldDef]) -> ArrowResult<RecordBatch> {
    let schema = fields_to_schema(fields);

    // 字段名 → 值索引（同表行共享 field_names，取首行建立一次即可）
    let index_map: HashMap<&str, usize> = rows
        .first()
        .map(|r| {
            r.field_names
                .iter()
                .map(|n| n.as_str())
                .enumerate()
                .map(|(i, n)| (n, i))
                .collect()
        })
        .unwrap_or_default();

    let columns: Vec<ArrayRef> = fields
        .iter()
        .filter(|f| !f.hidden)
        .map(|f| {
            let idx = index_map.get(f.name.as_str()).copied();
            // 收集该列所有行（按 fields 顺序）
            let col_vals: Vec<Option<&CompactValue>> = rows
                .iter()
                .map(|row| idx.and_then(|i| row.values.get(i)).filter(|v| !v.is_null()))
                .collect();
            build_column(&f.field_type, &col_vals)
        })
        .collect();

    RecordBatch::try_new(schema, columns)
}

/// 解析十进制字符串为 i128 unscaled integer。
///
/// 输入如 `"1234.56"`，scale=2 → 返回 `Some(123456)`。
/// `"1234"` scale=2 → 返回 `Some(123400)`（末尾补 scale 个 0）。
/// `"-12.3"` scale=2 → 返回 `Some(-1230)`。
///
/// - 小数位不足 scale → 右补 0
/// - 小数位超出 scale → 截断（TPC-H / 金融数据正常使用不会触发）
/// - 解析失败 → None（写入 Arrow null）
///
/// plan27 W4：手写逐字节累加（零 String 分配）。旧实现为每次 parse 分配
/// 1-2 个中间 String（to_string + repeat），lineitem 4 个 Decimal 列 × 60 万行
/// = 240 万次分配，是转换税大头。
///
/// 现在委托给 `crate::storage::pks_backend::decimal::parse_decimal_to_i128`，
/// 存储层不能依赖 `datafusion` feature，所以实现住在那里。

/// 将 i128 unscaled integer 按 scale 还原为可读十进制字符串。
///
/// `format_decimal_from_i128(123456, 2)` → `"1234.56"`
/// `format_decimal_from_i128(123400, 2)` → `"1234.00"`
/// `format_decimal_from_i128(-1230, 1)` → `"-123.0"`
///
/// 现在委托给 `crate::storage::pks_backend::decimal::format_decimal_i128`。
fn format_decimal_from_i128(raw: i128, scale: i8) -> String {
    crate::storage::pks_backend::decimal::format_decimal_i128(raw, scale as u8)
}

/// 按字段类型把一列 `CompactValue` 引用构建成 Arrow `ArrayRef`。
fn build_column(ft: &FieldType, values: &[Option<&CompactValue>]) -> ArrayRef {
    // 🎯 辅助函数：解析UUID字符串为字节
    let parse_uuid_from_string = |hex_str: &str| -> Option<Vec<u8>> {
        let hex_str: String = hex_str.chars().filter(|c| *c != '-').collect();
        if hex_str.len() != 32 {
            return None;
        }
        let mut bytes = [0u8; 16];
        for i in 0..16 {
            let byte_str = &hex_str[i * 2..i * 2 + 2];
            bytes[i] = u8::from_str_radix(byte_str, 16).ok()?;
        }
        Some(bytes.to_vec())
    };

    match ft {
        FieldType::I64 => {
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
        FieldType::F64 => {
            let v: Vec<Option<f64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_f64()))
                .collect();
            Arc::new(Float64Array::from(v))
        }
        FieldType::String | FieldType::Json => {
            // arrow 55 移除了 StringArray::From<Vec<...>>，改用 FromIterator（collect）。
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| match c {
                        CompactValue::SmallStr(s) => s.as_str().to_string(),
                        CompactValue::String(s) => s.clone(),
                        CompactValue::Json(j) => j.to_string(),
                        other => other.to_string(),
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Bool => {
            let v: Vec<Option<bool>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_bool()))
                .collect();
            Arc::new(BooleanArray::from(v))
        }
        FieldType::Bytes => {
            // CompactValue 无原生二进制变体，字符串类型按 UTF-8 字节退化处理。
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.map(|c| match c {
                        CompactValue::SmallStr(s) => s.as_bytes().to_vec(),
                        CompactValue::String(s) => s.clone().into_bytes(),
                        other => other.to_string().into_bytes(),
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }

        // 🎯 新增类型的 Arrow 数组构建（简化处理）
        FieldType::Date => {
            // Date 类型作为 Int32 存储
            let v: Vec<Option<i32>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64().map(|d| d as i32)))
                .collect();
            Arc::new(datafusion::arrow::array::Date32Array::from(v))
        }
        FieldType::Timestamp => {
            // Timestamp 类型作为 Int64 存储
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(datafusion::arrow::array::TimestampSecondArray::from(v))
        }
        FieldType::Decimal { precision, scale } => {
            // CompactValue 无 Decimal 变体——decimal 存为 CompactValue::String（如 "1234.56"）。
            // 需解析为 i128 unscaled integer（去掉小数点，按 scale 补齐位数），
            // 再构建 Decimal128Array，与 schema 声明的 DataType::Decimal128(p, s) 对齐。
            // 注意：Arrow 的 scale 参数是 i8（可负，虽然 TPC-H 不用），需从 u8 转换。
            let p = *precision;
            let s_i8: i8 = *scale as i8;
            let v: Vec<Option<i128>> = values
                .iter()
                .map(|opt| opt.and_then(|c| parse_decimal_to_i128(&c.to_string(), *scale)))
                .collect();
            Arc::new(
                Decimal128Array::from(v)
                    .with_precision_and_scale(p, s_i8)
                    .expect("precision/scale within FieldType::Decimal constraints"),
            )
        }
        FieldType::Enum { .. } => {
            // Enum 类型作为字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Array { .. } => {
            // Array 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| format!("{:?}", c)))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Struct { .. } => {
            // Struct 类型暂时作为 JSON 字符串存储
            let v: Vec<Option<String>> = values
                .iter()
                .map(|opt| opt.map(|c| c.to_string()))
                .collect();
            Arc::new(v.into_iter().collect::<StringArray>())
        }
        FieldType::Uuid => {
            // UUID 类型作为 16字节固定二进制存储
            let v: Vec<Option<Vec<u8>>> = values
                .iter()
                .map(|opt| {
                    opt.and_then(|c| {
                        let hex_str = c.to_string();
                        // 尝试解析为UUID字符串
                        parse_uuid_from_string(&hex_str)
                    })
                })
                .collect();
            Arc::new(v.into_iter().collect::<BinaryArray>())
        }
        FieldType::Serial => {
            // Serial 类型作为 Int64 存储
            let v: Vec<Option<i64>> = values
                .iter()
                .map(|opt| opt.and_then(|c| c.as_i64()))
                .collect();
            Arc::new(Int64Array::from(v))
        }
    }
}

// ===== Arrow → JSON 行（用于 HTTP/外部响应）=====

/// 把 `RecordBatch` 列表转为 JSON 对象行（与 `rows_to_record_batch` 互逆）。
/// 支持基础标量类型（Int64/Float64/Utf8/Boolean/Binary）+ null；未知类型取字符串形式。
pub fn record_batches_to_rows(batches: &[RecordBatch]) -> Vec<serde_json::Value> {
    let mut rows = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        for i in 0..batch.num_rows() {
            let mut obj = serde_json::Map::new();
            for (j, field) in fields.iter().enumerate() {
                obj.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            rows.push(serde_json::Value::Object(obj));
        }
    }
    rows
}

/// `RecordBatch` → `Vec<(主键 i64, 行 HashMap)>`（供 `TableProvider::insert_into` 写入 PKS 后端）。
///
/// 与 [`record_batches_to_rows`] 的区别：本函数同时提取主键（按 `pk_field_name`），
/// 返回 `insert_many` 直接消费的 `(i64, HashMap<String, Value>)` 格式。
///
/// - 主键字段存在且为整数：取出作为返回元组的 key；同时**保留**在 HashMap 里（与 DSQP insert 行为一致）。
/// - 主键字段缺失或非整数：返回 `Err`（调用方决定是否回退 auto_increment——
///   PKS 的 auto_increment 在 executor 层，storage 层 insert_many 不做，故这里要求显式主键）。
pub fn record_batches_to_pk_rows(
    batches: &[RecordBatch],
    pk_field_name: &str,
) -> Result<Vec<(i64, HashMap<String, serde_json::Value>)>, String> {
    let mut out = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let fields = schema.fields();
        // 主键列下标
        let pk_idx = fields
            .iter()
            .position(|f| f.name() == pk_field_name)
            .ok_or_else(|| {
                format!("batch is missing primary key column '{pk_field_name}' (cannot convert, check schema)")
            })?;
        let pk_array = batch.column(pk_idx);
        for i in 0..batch.num_rows() {
            // 提取主键 i64
            let pk = extract_i64(pk_array.as_ref(), i)?;
            // 组装整行
            let mut row_map: HashMap<String, serde_json::Value> = HashMap::new();
            for (j, field) in fields.iter().enumerate() {
                row_map.insert(
                    field.name().clone(),
                    array_value_to_json(batch.column(j), i),
                );
            }
            out.push((pk, row_map));
        }
    }
    Ok(out)
}

/// 从 Arrow Array 第 `i` 行提取 `i64`（主键用）。支持 Int64/Int32/UInt32 等整数类型。
fn extract_i64(col: &dyn Array, i: usize) -> Result<i64, String> {
    use datafusion::arrow::array::{
        Int8Array, Int16Array, Int32Array, Int64Array, UInt8Array, UInt16Array, UInt32Array,
        UInt64Array,
    };
    if col.is_null(i) {
        return Err("primary key field is NULL".into());
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        Ok(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Int32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<Int8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt32Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt16Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt8Array>() {
        Ok(a.value(i) as i64)
    } else if let Some(a) = any.downcast_ref::<UInt64Array>() {
        // u64 → i64 可能溢出，但 PKS 主键是 i64，超大 u64 本就不该作主键
        Ok(a.value(i) as i64)
    } else {
        Err(format!(
            "primary key column type {:?} is not an integer (cannot serve as i64 primary key)",
            col.data_type()
        ))
    }
}

/// 取 Arrow `Array` 第 `i` 行的 JSON 值。
fn array_value_to_json(col: &dyn Array, i: usize) -> serde_json::Value {
    if col.is_null(i) {
        return serde_json::Value::Null;
    }
    let any = col.as_any();
    if let Some(a) = any.downcast_ref::<Int64Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Float64Array>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<StringArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BooleanArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<BinaryArray>() {
        serde_json::json!(a.value(i))
    } else if let Some(a) = any.downcast_ref::<Decimal128Array>() {
        // i128 unscaled → 按 scale 还原为可读字符串，保持精度（不走 f64 避免浮点误差）
        let raw = a.value(i);
        let scale = a.scale();
        serde_json::json!(format_decimal_from_i128(raw, scale))
    } else {
        // 未覆盖的类型（Date32/TimestampSecond/Enum/List/Struct 等）：
        // 兜底用 DataType 的 Debug 字符串，避免丢列。
        // Decimal128 已在上方单独处理（还原为精度安全的字符串）。
        serde_json::json!(format!("{:?}", col.data_type()))
    }
}

// ===== Arrow → PKS 类型（反向映射，用于推断外部表 schema）=====

/// `Arrow DataType` → `PKS FieldType`（反向推断，用于导入时从源数据自动推断目标类型）。
///
/// # 映射规则
///
/// | Arrow DataType | PKS FieldType | 说明 |
/// |---------------|---------------|------|
/// | `Int64/Int32/UInt32` | `I64` | 整数统一映射 |
/// | `Float64/Float32` | `F64` | 浮点数统一映射 |
/// | `Boolean` | `Bool` | 布尔 |
/// | `Utf8/Utf8View/LargeUtf8` | `String` | 文本统一映射 |
/// | `Binary/LargeBinary` | `Bytes` | 二进制 |
/// | `Date32/Date64` | `Date` | 日期 |
/// | `Timestamp(_, _)` | `Timestamp` | 时间戳（精度信息丢失，统一为秒级） |
/// | `Decimal128(p, s)` | `Decimal { precision, scale }` | 精度标度保留 |
/// | `FixedSizeBinary(16)` | `Uuid` | UUID |
/// | `List(_)` | `Array { element_type, length: None }` | 递归推断元素类型 |
/// | `Struct(_)` | `Struct { fields }` | 递归推断字段 |
/// | 其余 | `String` | 兜底为字符串 |
pub fn arrow_to_pks(dt: &DataType) -> FieldType {
    use datafusion::arrow::datatypes::DataType;
    match dt {
        DataType::Int64 | DataType::Int32 | DataType::UInt32 => FieldType::I64,
        DataType::Float64 | DataType::Float32 => FieldType::F64,
        DataType::Boolean => FieldType::Bool,
        DataType::Utf8 | DataType::Utf8View | DataType::LargeUtf8 => FieldType::String,
        DataType::Binary | DataType::LargeBinary => FieldType::Bytes,
        DataType::Date32 | DataType::Date64 => FieldType::Date,
        DataType::Timestamp(_, _) => FieldType::Timestamp,
        DataType::Decimal128(p, s) => FieldType::Decimal {
            precision: *p as u8,
            scale: *s as i8 as u8,
        },
        DataType::FixedSizeBinary(16) => FieldType::Uuid,
        DataType::List(f) => {
            let elem = arrow_to_pks(f.data_type());
            FieldType::Array {
                element_type: Box::new(elem),
                length: None,
            }
        }
        DataType::Struct(fields) => {
            let pks_fields: Vec<FieldDef> = fields
                .iter()
                .map(|f| FieldDef {
                    name: f.name().clone(),
                    field_type: arrow_to_pks(f.data_type()),
                    nullable: f.is_nullable(),
                    ..Default::default()
                })
                .collect();
            FieldType::Struct { fields: pks_fields }
        }
        _ => FieldType::String, // 兜底
    }
}

/// 从推断出的 Arrow Schema 构建 PKS `EntityDef`。
///
/// 用于导入时自动创建 PKS 目标表：源文件/外部库的 schema 经 DataFusion 推断为 Arrow Schema 后，
/// 通过此函数转为 PKS 的 EntityDef，可直接 `create_table`。
pub fn arrow_schema_to_entity(schema: &SchemaRef, table_name: &str) -> EntityDef {
    let fields: Vec<FieldDef> = schema
        .fields()
        .iter()
        .map(|f| FieldDef {
            name: f.name().clone(),
            field_type: arrow_to_pks(f.data_type()),
            nullable: f.is_nullable(),
            ..Default::default()
        })
        .collect();
    EntityDef {
        table_name: table_name.into(),
        fields,
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::{EntityDef, FieldDef, FieldType};
    use crate::storage::pks_backend::{CompactValue, Row};
    use datafusion::arrow::array::Array;
    use std::sync::Arc;

    fn demo_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                FieldDef {
                    name: "age".into(),
                    field_type: FieldType::I64,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    fn row(key: i64, field_names: Arc<Vec<String>>, values: Vec<CompactValue>) -> Row {
        Row {
            key,
            field_names,
            values: smallvec::SmallVec::from_vec(values),
        }
    }

    fn small_str(s: &str) -> CompactValue {
        CompactValue::SmallStr(crate::storage::pks_backend::types::SmallStr::new(s).unwrap())
    }

    #[test]
    fn builds_schema_from_entity() {
        let entity = demo_entity();
        let schema = entity_to_arrow_schema(&entity);
        assert_eq!(schema.fields().len(), 3);
        assert_eq!(schema.field(0).data_type(), &DataType::Int64);
        assert_eq!(schema.field(2).data_type(), &DataType::Utf8);
    }

    #[test]
    fn converts_rows_to_batch_with_nulls() {
        let entity = demo_entity();
        let names = Arc::new(vec!["id".into(), "age".into(), "name".into()]);
        let rows = vec![
            row(
                1,
                Arc::clone(&names),
                vec![
                    CompactValue::I64(1),
                    CompactValue::I64(30),
                    small_str("Alice"),
                ],
            ),
            row(
                2,
                Arc::clone(&names),
                vec![
                    CompactValue::I64(2),
                    CompactValue::Null, // null → Arrow null
                    small_str("Bob"),
                ],
            ),
        ];
        let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
        assert_eq!(batch.num_rows(), 2);
        assert_eq!(batch.num_columns(), 3);
        // age 列第 2 行应为 null
        let age = batch
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(age.value(0), 30);
        // arrow 55：通过 nulls() 取 NullBuffer 判空
        assert!(age.nulls().map(|n| n.is_null(1)).unwrap_or(false));
    }

    #[test]
    fn empty_rows_produces_zero_row_batch() {
        let entity = demo_entity();
        let batch = rows_to_record_batch(&[], &entity.fields).unwrap();
        assert_eq!(batch.num_rows(), 0);
        assert_eq!(batch.num_columns(), 3);
    }

    #[test]
    fn missing_field_becomes_null_column() {
        // EntityDef 有 3 字段，但行里只有 2 字段 → 缺失列全 null
        let entity = demo_entity();
        let names = Arc::new(vec!["id".into(), "age".into()]);
        let rows = vec![row(
            1,
            names,
            vec![CompactValue::I64(1), CompactValue::I64(30)],
        )];
        let batch = rows_to_record_batch(&rows, &entity.fields).unwrap();
        let name_col = batch
            .column(2)
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap();
        assert!(name_col.nulls().map(|n| n.is_null(0)).unwrap_or(false));
    }

    // ── Decimal 解析/格式化单元测试 ──────────────────────────────

    #[test]
    fn parse_decimal_basic_with_fraction() {
        // "1234.56" scale=2 → 123456
        assert_eq!(parse_decimal_to_i128("1234.56", 2), Some(123456));
    }

    #[test]
    fn parse_decimal_no_fraction_pads_zeros() {
        // "1234" scale=2 → 123400（末尾补 2 个 0）
        assert_eq!(parse_decimal_to_i128("1234", 2), Some(123400));
    }

    #[test]
    fn parse_decimal_fraction_too_short_pads() {
        // "12.3" scale=2 → 1230（小数位不足，右补 0）
        assert_eq!(parse_decimal_to_i128("12.3", 2), Some(1230));
    }

    #[test]
    fn parse_decimal_fraction_too_long_truncates() {
        // "12.345" scale=2 → 1234（截断超出部分）
        assert_eq!(parse_decimal_to_i128("12.345", 2), Some(1234));
    }

    #[test]
    fn parse_decimal_negative() {
        // "-12.30" scale=2 → -1230
        assert_eq!(parse_decimal_to_i128("-12.30", 2), Some(-1230));
    }

    #[test]
    fn parse_decimal_positive_sign() {
        // "+12.30" scale=2 → 1230
        assert_eq!(parse_decimal_to_i128("+12.30", 2), Some(1230));
    }

    #[test]
    fn parse_decimal_scale_zero() {
        // scale=0 时纯整数
        assert_eq!(parse_decimal_to_i128("99999", 0), Some(99999));
        assert_eq!(parse_decimal_to_i128("-99999", 0), Some(-99999));
    }

    #[test]
    fn parse_decimal_empty_returns_none() {
        assert_eq!(parse_decimal_to_i128("", 2), None);
        assert_eq!(parse_decimal_to_i128("   ", 2), None);
    }

    #[test]
    fn parse_decimal_just_dot_returns_none() {
        assert_eq!(parse_decimal_to_i128(".", 2), None);
    }

    #[test]
    fn parse_decimal_leading_dot() {
        // ".50" scale=2 → 50
        assert_eq!(parse_decimal_to_i128(".50", 2), Some(50));
        // ".5" scale=2 → 50（补 0）
        assert_eq!(parse_decimal_to_i128(".5", 2), Some(50));
    }

    #[test]
    fn parse_decimal_trailing_dot() {
        // "1234." scale=2 → 123400
        assert_eq!(parse_decimal_to_i128("1234.", 2), Some(123400));
    }

    #[test]
    fn parse_decimal_invalid_chars_returns_none() {
        assert_eq!(parse_decimal_to_i128("abc", 2), None);
        assert_eq!(parse_decimal_to_i128("12.3.4", 2), None);
    }

    #[test]
    fn parse_decimal_tpch_typical_values() {
        // TPC-H 典型金融值
        assert_eq!(parse_decimal_to_i128("4567.89", 2), Some(456789));
        assert_eq!(parse_decimal_to_i128("0.05", 2), Some(5));
        assert_eq!(parse_decimal_to_i128("1000000.00", 2), Some(100000000));
        assert_eq!(parse_decimal_to_i128("0.00", 2), Some(0));
    }

    #[test]
    fn format_decimal_roundtrip() {
        // parse → format 往返保持可读值
        let cases = &[
            ("1234.56", 2),
            ("1234.00", 2),
            ("0.05", 2),
            ("-12.30", 2),
            ("1000000.00", 2),
        ];
        for (input, scale) in cases {
            let raw = parse_decimal_to_i128(input, *scale).unwrap();
            let formatted = format_decimal_from_i128(raw, *scale as i8);
            assert_eq!(&formatted, input, "roundtrip failed: {} → {} → {}", input, raw, formatted);
        }
    }

    #[test]
    fn format_decimal_scale_zero() {
        assert_eq!(format_decimal_from_i128(99999, 0), "99999");
        assert_eq!(format_decimal_from_i128(-99999, 0), "-99999");
    }

    #[test]
    fn decimal_column_builds_correct_arrow_array() {
        // 端到端：CompactValue::String → Decimal128Array（验证 build_column 不再 panic/mismatch）
        let ft = FieldType::Decimal {
            precision: 15,
            scale: 2,
        };
        let v0 = CompactValue::String("1234.56".into());
        let v1 = CompactValue::String("0.05".into());
        let v3 = CompactValue::String("-99.99".into());
        let values: Vec<Option<&CompactValue>> = vec![Some(&v0), Some(&v1), None, Some(&v3)];
        let arr = build_column(&ft, &values);
        let decimal_arr = arr
            .as_any()
            .downcast_ref::<Decimal128Array>()
            .expect("应为 Decimal128Array");
        assert_eq!(decimal_arr.value(0), 123456);
        assert_eq!(decimal_arr.value(1), 5);
        assert!(decimal_arr.is_null(2));
        assert_eq!(decimal_arr.value(3), -9999);
    }
}
