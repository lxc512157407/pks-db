//! PAX 存储引擎工具函数模块

mod filter;
mod pax_io;
mod pax_io_column;
mod pax_io_read;
mod pax_io_table;
mod type_convert;
mod zone_map;

// 类型转换
pub use type_convert::{
    column_value_to_compact, column_value_to_json, compact_to_column_value, compact_values_to_row,
    json_to_column_value, values_to_row,
};

// Zone Map
pub use zone_map::{block_may_match, compute_zone_map};

// 过滤
pub use filter::{
    apply_atomic_op, column_value_to_f64, extract_key_range, parse_filter_op, row_matches_filters,
    simd_filter_i64_eq,
};

// PAX 持久化 - 写入
pub(crate) use pax_io::{flush_table_to_file, write_pax_block};

// PAX 持久化 - 块级读取
pub use pax_io_read::{read_pax_block, read_pax_block_from_slice};

// PAX 持久化 - 列级读取
pub use pax_io_column::{
    read_column_block, read_column_block_from_slice, read_cv, read_cv_from_slice,
};

// PAX 持久化 - 表级加载
pub use pax_io_table::load_table_from_file;
