/// PAX 存储引擎工具函数模块

mod type_convert;
mod zone_map;
mod filter;
mod pax_io;
mod pax_io_read;
mod pax_io_column;
mod pax_io_table;

// 类型转换
pub use type_convert::{
    compact_to_column_value,
    json_to_column_value,
    column_value_to_compact,
    column_value_to_json,
    values_to_row,
};

// Zone Map
pub use zone_map::{
    compute_zone_map,
    block_may_match,
};

// 过滤
pub use filter::{
    simd_filter_i64_eq,
    extract_key_range,
    column_value_to_f64,
    parse_filter_op,
    row_matches_filters,
    apply_atomic_op,
};

// PAX 持久化 - 写入
pub(crate) use pax_io::{
    flush_table_to_file,
    write_pax_block,
};

// PAX 持久化 - 块级读取
pub use pax_io_read::{
    read_pax_block,
    read_pax_block_from_slice,
};

// PAX 持久化 - 列级读取
pub use pax_io_column::{
    read_column_block,
    read_cv,
    read_column_block_from_slice,
    read_cv_from_slice,
};

// PAX 持久化 - 表级加载
pub use pax_io_table::{
    load_table_from_file,
};
