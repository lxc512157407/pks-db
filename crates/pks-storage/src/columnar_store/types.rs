//! 列存存储引擎 — 类型定义（Plan34 S1 #4 补刀后本文件为薄 re-export shim）
//!
//! 双层类型系统：
//! - `ColumnValue`：单值多态 enum（协议层 + 内存计算层）——pks_common::column_value
//! - `TypedColumn`：批量连续 typed buffer（存储层，SIMD ready）——pks_common::columnar_types
//!
//! 设计原则（"内存雾化时机"）：
//! - 物理层（磁盘 / mmap）是纯二进制连续内存，SIMD 友好
//! - 写入时通过 `TypedColumn::from_values` 归一化为单一变体
//! - 读取 / 过滤 / 聚合尽量在 TypedColumn 上直接做（零雾化）
//! - 只在最后组装 Row 返回用户时才把 typed buffer 解包成 ColumnValue
//!
//! Null 处理（双重表示，合理冗余）：
//! - `ColumnValue::Null`：单值传递、serde 序列化
//! - `ColumnBlock.null_bitmap`：按行快速过滤 IS NULL / IS NOT NULL
//!
//! 两者并存，互不替代。删任一都会导致全链路返工或语义退化。

pub use pks_common::column_value::ColumnValue;
pub use pks_common::columnar_types::{
    Aggregation, ColumnType, Encoding, I4Buffer, TypedColumn, compare_values, values_equal,
};
pub use pks_common::storage_backend::VarLenBuffer;
