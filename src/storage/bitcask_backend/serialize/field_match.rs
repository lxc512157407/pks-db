/// 原始二进制字段匹配模块
///
/// 提供在未反序列化的原始字节上进行字段值匹配的能力，
/// 避免完整的 Row 反序列化开销，用于过滤查询加速。
use crate::protocol::FilterOp;
use crate::storage::binary_codec::{
    decode_value_from_bytes_bincode,
    encode_value_to_bytes, eval_filter_binary, skip_value,
    FORMAT_V2,
};
use crate::storage::bitcask::format::FORMAT_BINCODE;
use crate::storage::pks_backend::CompactValue;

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
pub(crate) fn raw_field_matches_binary(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..];
        if data.len() < 16 {
            return false;
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return false,
        };
        if (bitmap >> field_idx) & 1 == 0 {
            return matches!(op, FilterOp::IsNull(true));
        }
        let mut pos = 16;
        for i in 0..field_idx {
            if (bitmap >> i) & 1 == 1 {
                if let Some(size) = skip_value(&data[pos..]) {
                    pos += size;
                } else {
                    return false;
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
            _ => return false,
        };
        let mut filter_bytes = Vec::new();
        encode_value_to_bytes(filter_cv, &mut filter_bytes);
        eval_filter_binary(&data[pos..], &filter_bytes, op_code)
    } else if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let data = &bytes[1..];
        if data.len() < 8 {
            return false;
        }
        let mut pos = 8;
        let (vec_len, len_size) = match super::super::utils::read_bincode_u64(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += len_size;

        for _ in 0..vec_len {
            let (name_len, len_size) = match super::super::utils::read_bincode_u64(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            pos += len_size;
            if pos + name_len as usize > data.len() {
                return false;
            }
            let name_bytes = &data[pos..pos + name_len as usize];
            pos += name_len as usize;

            if name_bytes == field.as_bytes() {
                let (field_cv, _) = match decode_value_from_bytes_bincode(&data[pos..]) {
                    Some(v) => v,
                    None => return false,
                };
                let mut field_bytes = Vec::new();
                let mut filter_bytes = Vec::new();
                encode_value_to_bytes(&field_cv, &mut field_bytes);
                encode_value_to_bytes(filter_cv, &mut filter_bytes);
                let op_code = match op {
                    FilterOp::Eq(_) => 0,
                    FilterOp::Ne(_) => 1,
                    FilterOp::Gt(_) => 2,
                    FilterOp::Gte(_) => 3,
                    FilterOp::Lt(_) => 4,
                    FilterOp::Lte(_) => 5,
                    _ => return false,
                };
                return eval_filter_binary(&field_bytes, &filter_bytes, op_code);
            } else {
                if let Some(size) = super::super::utils::skip_bincode_value(&data[pos..]) {
                    pos += size;
                } else {
                    return false;
                }
            }
        }
        false
    } else {
        raw_field_matches_json(bytes, field, filter_cv, op)
    }
}
