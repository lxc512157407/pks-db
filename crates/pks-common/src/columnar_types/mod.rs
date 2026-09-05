//! 列式类型系统——TypedColumn 物理列 / ColumnType 元数据 / 类型推断与转换
//! （原单文件 columnar_types.rs 1121 行拆分，对外路径经 pub use 零漂移）。

pub use crate::storage_backend::VarLenBuffer;
pub use column_type::{Aggregation, ColumnType, Encoding, compare_values, values_equal};
pub use i4_buffer::I4Buffer;
pub use typed_column::TypedColumn;

mod column_type;
mod conversion;
mod i4_buffer;
mod typed_column;
