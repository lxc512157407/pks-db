/// 原始二进制字段匹配模块
///
/// 提供在未反序列化的原始字节上进行字段值匹配的能力，
/// 避免完整的 Row 反序列化开销，用于过滤查询加速。
/// 铁律一合规：FORMAT_BINCODE 分支使用自描述二进制格式匹配。
use crate::protocol::FilterOp;
use crate::storage::binary_codec::{
    encode_value_to_bytes, eval_filter_binary, skip_value, FORMAT_V2,
};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::pks_backend::CompactValue;

use super::types::match_field_in_self_describing;

/// JSON 字段匹配回退
#[cold]
pub(crate) fn raw_field_matches_json(
    bytes: &[u8],
    field: &str,
    _filter_cv: &CompactValue,
    op: &FilterOp,
) -> bool {
    if let Some(field_val) = super::super::utils::extract_field_from_json(bytes, field) {
        crate::storage::pks_backend::eval_filter_op(&CompactValue::from_json_value(field_val), op)
    } else {
        false
    }
}

/// 原始二进制字段匹配
///
/// 返回 Some(bool) 表示确定匹配/不匹配，None 表示此操作不支持二进制匹配
/// （如 In/Regex/Like 等），调用方应回退到反序列化+JSON 匹配。
pub(crate) fn raw_field_matches_binary_opt(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> Option<bool> {
    if bytes.is_empty() {
        return Some(false);
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..];
        if data.len() < 16 {
            return Some(false);
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return Some(false),
        };
        if (bitmap >> field_idx) & 1 == 0 {
            return Some(matches!(op, FilterOp::IsNull(true)));
        }
        let mut pos = 16;
        for i in 0..field_idx {
            if (bitmap >> i) & 1 == 1 {
                if let Some(size) = skip_value(&data[pos..]) {
                    pos += size;
                } else {
                    return Some(false);
                }
            }
        }
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return None,
        };
        let mut filter_bytes = Vec::new();
        encode_value_to_bytes(filter_cv, &mut filter_bytes);
        Some(eval_filter_binary(&data[pos..], &filter_bytes, op_code))
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 13 {
        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return None,
        };
        // A-14 修复：VLog 格式为 [FORMAT_BINCODE 1B][key 8B][payload]，
        // match_field_in_self_describing 期望 data 是 payload（不含格式标识和 key），
        // 因此必须跳过前 9 字节，而非仅跳过 1 字节格式标识。
        // 边界也与 row_codec.rs 对齐：bytes.len() > 13（1+8+4=13B 起步）。
        Some(match_field_in_self_describing(
            &bytes[9..],
            field,
            filter_cv,
            op_code,
        ))
    } else {
        Some(raw_field_matches_json(bytes, field, filter_cv, op))
    }
}

/// 原始二进制字段匹配（兼容接口）
pub(crate) fn raw_field_matches_binary(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> bool {
    raw_field_matches_binary_opt(bytes, field, filter_cv, op, shared_fn).unwrap_or(false)
}
