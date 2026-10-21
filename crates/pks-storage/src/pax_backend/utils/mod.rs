//! PAX 存储引擎工具函数模块

mod filter;
mod pax_io;
mod pax_io_column;
pub mod snapshot_manifest;
pub mod pax_io_read;
#[cfg(test)]
mod pax_io_read_tests;
mod pax_io_table;
pub mod pax_io_v5;
pub mod pax_lazy;
pub mod pax_stream;
mod type_convert;
mod zone_map;
mod gin_prune;
#[cfg(test)]
mod zone_map_compute_tests;

#[cfg(test)]
mod pax_io_column_guards_tests;
#[cfg(test)]
mod pax_io_read_err_tests;
#[cfg(test)]
mod pax_io_write_tests;
#[cfg(test)]
mod pax_stream_column_tests;
#[cfg(test)]
mod two_phase_roundtrip_tests;
#[cfg(test)]
mod type_convert_tests;

// 类型转换
pub use type_convert::{
    column_value_to_compact, compact_slice_to_row, json_to_column_value, values_to_row,
    vec_values_to_row,
};

// GIN 候选率仪表
pub use gin_prune::{gin_prune_record, gin_prune_reset, gin_prune_snapshot};

// Zone Map
pub use zone_map::{
    block_may_match, compute_zone_map, zone_map_record_check, zone_map_record_skip, zone_map_reset,
    zone_map_snapshot, zone_overlaps_hint,
};

// 过滤
pub use filter::{
    SimdCmp, apply_atomic_op, column_value_to_f64, extract_key_range, parse_filter_op,
    row_matches_filters, simd_cmp_i64, simd_filter_i64, simd_filter_i64_eq,
};

// PAX 持久化 - 写入（write_pax_block 仅供 crate 内部使用）
pub(crate) use pax_io::PaxBlockWriter;
pub use pax_io::{CompressionAlgo, flush_table_to_file, flush_table_to_file_with};
// PAX 系统列旁车（`$vector*` 冷层耐久载体，docs/design/vector-durability.md §6.2）
pub(crate) use pax_io::{flush_system_values_to_file, load_system_values_from_file};

// PAX 持久化 - 块级读取
pub use pax_io_read::read_pax_block_v3_from_slice;

// PAX 持久化 - 列级读取
pub use pax_io_column::{
    read_column_block_from_slice, read_cv_from_slice, skip_column_block_from_slice,
};
// 测试需要 CV 往返编码侧（crate 内使用）
pub(crate) use pax_io::write_cv_to_vec;

// PAX 持久化 - 表级加载
pub use pax_io_table::load_table_from_file;
// batch-1：v5 编解码公开面（迁移工具/增量检查点 delta 消费）
pub use pax_io_v5::{
    BLOCK_BYTES_DEFAULT, read_header_any, read_pax_block_v5_from_slice, v5_decode_snapshot,
    v5_lane_decode_dump, v5_lane_decode_snapshot, v5_lane_dump, v5_lane_snapshot,
    v5_var_seg_snapshot, write_header_v5, write_pax_block_v5,
};
pub use pax_lazy::lazy_cache_snapshot;
