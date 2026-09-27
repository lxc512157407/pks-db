//! 定宽列构造（自 zero_copy.rs 1:1 下沉）：primitive/nullmask/i系/f64/shared。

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
