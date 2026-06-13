/// Bitcask 后端序列化模块
///
/// 提供行级序列化/反序列化（自描述二进制 / V2 格式）以及快速扫描解码功能。
/// 铁律一合规：所有格式均使用 CompactValue 二进制编码。
///
/// 模块拆分为：
/// - `types`: 自描述行编解码
/// - `row_codec`: 行级编解码
/// - `fast_scan`: 快速扫描和投影解码
/// - `field_match`: 原始字节字段匹配

pub(crate) mod types;
pub(crate) mod row_codec;
pub(crate) mod fast_scan;
pub(crate) mod field_match;

// 从 types 重导出
pub(crate) use types::{
    decode_self_describing_payload,
    encode_self_describing_payload,
    match_field_in_self_describing,
    project_fields_from_self_describing,
};

// 从 row_codec 重导出
pub(crate) use row_codec::{
    serialize_row,
    deserialize_row,
    deserialize_row_json,
    deserialize_row_shared,
    serialize_row_v2,
};

// 从 fast_scan 重导出
pub(crate) use fast_scan::{
    decode_bincode_value_from_bytes,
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
