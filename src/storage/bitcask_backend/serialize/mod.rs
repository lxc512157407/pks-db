/// Bitcask 后端序列化模块
///
/// 提供行级序列化/反序列化（V1 bincode / V2 格式）以及快速扫描解码功能。
/// 模块拆分为：
/// - `types`: 共享数据类型（BincodeRow）
/// - `row_codec`: 行级编解码
/// - `fast_scan`: 快速扫描和投影解码
/// - `field_match`: 原始字节字段匹配

pub(crate) mod types;
pub(crate) mod row_codec;
pub(crate) mod fast_scan;
pub(crate) mod field_match;

// 从 types 重导出
pub(crate) use types::{BincodeRow, bincode_row_to_row_shared};

// 从 row_codec 重导出
pub(crate) use row_codec::{
    serialize_row,
    deserialize_row,
    deserialize_row_json,
    deserialize_row_shared,
    bincode_row_to_row,
    serialize_row_v2,
};

// 从 fast_scan 重导出
pub(crate) use fast_scan::{
    decode_bincode_value_from_bytes,
    fast_scan_values,
    fast_scan_row,
    fast_scan_values_v2,
    fast_scan_values_v2_projected,
    fast_scan_values_v1_projected,
    deserialize_row_projected_opt,
};

// 从 field_match 重导出
pub(crate) use field_match::{
    raw_field_matches_binary,
    raw_field_matches_json,
};
