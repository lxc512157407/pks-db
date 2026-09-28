//! ColumnValue 帧读取（自 v5.rs 1:1 下沉）：read_cv_from_slice。

//! v5 forbp 读取（自 pax_io_column.rs 1:1 下沉）：forbp_vals + zone_map + cv。

//! PAX 持久化：列级读取与反序列化

use super::super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I32, PHYS_I64, PHYS_IPV4,
    PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP,
    PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use super::super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use super::helpers::{
    eof, read_u32_from, read_u64_from, require_len, take_byte, take_slice, with_zstd_decompressor,
};
use super::read_block::{bitmap_to_nulls, fixed_raw_to_typed, read_region};
use super::v4::{read_v4_dict_column, read_v4_fixed_column, read_v4_var_column};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

/// 从字节切片解析 ColumnValue
#[allow(dead_code)]
pub fn read_cv_from_slice(data: &[u8]) -> io::Result<(ColumnValue, usize)> {
    require_len(data, 0, 1, "PAX column value tag truncated")?;
    match data[0] {
        CV_NULL => Ok((ColumnValue::Null, 1)),
        CV_INT64 => {
            require_len(data, 1, 8, "PAX int64 value truncated")?;
            let v = i64::from_le_bytes([
                data[1], data[2], data[3], data[4], data[5], data[6], data[7], data[8],
            ]);
            Ok((ColumnValue::I64(v), 9))
        }
        CV_FLOAT64 => {
            require_len(data, 1, 8, "PAX float64 value truncated")?;
            let v = f64::from_le_bytes([
                data[1], data[2], data[3], data[4], data[5], data[6], data[7], data[8],
            ]);
            Ok((ColumnValue::F64(v), 9))
        }
        CV_STRING => {
            require_len(data, 1, 4, "PAX string length truncated")?;
            let slen = u32::from_le_bytes([data[1], data[2], data[3], data[4]]) as usize;
            require_len(data, 5, slen, "PAX string payload truncated")?;
            let s = String::from_utf8(data[5..5 + slen].to_vec()).map_err(io::Error::other)?;
            Ok((ColumnValue::Str(s), 5 + slen))
        }
        CV_BOOL => {
            require_len(data, 1, 1, "PAX bool value truncated")?;
            Ok((ColumnValue::Bool(data[1] != 0), 2))
        }
        CV_DECIMAL128 => {
            // 盘格式只存 16B 裸 i128，不含 scale（schema 是 scale 权威来源；
            // 读回占位 scale=0，scan/Arrow 层由 FieldType::Decimal 穿透真实 scale）
            require_len(data, 1, 16, "PAX decimal128 value truncated")?;
            let v = i128::from_le_bytes([
                data[1], data[2], data[3], data[4], data[5], data[6], data[7], data[8], data[9],
                data[10], data[11], data[12], data[13], data[14], data[15], data[16],
            ]);
            Ok((ColumnValue::Decimal128(v, 0), 17))
        }
        _ => Ok((ColumnValue::Null, 1)),
    }
}
