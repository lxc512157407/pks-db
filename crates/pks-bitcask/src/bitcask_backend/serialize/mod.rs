//! Bitcask 后端序列化模块
//!
//! 提供行级序列化/反序列化（自描述二进制 / V2 格式）以及快速扫描解码功能。
//! 铁律一合规：所有格式均使用 CompactValue 二进制编码。
//!
//! 模块拆分为：
//! - `types`: 自描述行编解码
//! - `row_codec`: 行级编解码
//! - `fast_scan`: 快速扫描和投影解码
//! - `field_match`: 原始字节字段匹配

#[doc(hidden)]
pub mod fast_scan;
// 铁律 17 §4：通过 #[doc(hidden)] pub 暴露给集成测试，与 fast_scan/row_codec 同模式
#[doc(hidden)]
pub mod field_match;
#[doc(hidden)]
pub mod row_codec;
#[cfg(test)]
mod serialize_tests;
#[cfg(test)]
mod types_tests;
#[cfg(test)]
mod fast_scan_tests;
// 铁律 17 §4：通过 #[doc(hidden)] pub 暴露给集成测试，与 fast_scan/row_codec 同模式
#[doc(hidden)]
pub mod types;

// 从 types 重导出
pub(crate) use types::decode_self_describing_payload;

// 从 row_codec 重导出
pub use row_codec::{
    append_commit_stamp, deserialize_row, deserialize_row_prepared, deserialize_row_shared,
    deserialize_row_with_graph, peek_commit_stamp, serialize_row, serialize_row_safe,
    serialize_values_safe, strip_commit_stamp,
};

// 从 fast_scan 重导出
pub(crate) use fast_scan::deserialize_row_projected_opt;

// 从 field_match 重导出
pub(crate) use field_match::raw_field_matches_binary;
