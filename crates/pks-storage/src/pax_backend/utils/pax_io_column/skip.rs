//! v4 帧跳过（自 read_block.rs 1:1 下沉）：skip_column_block_from_slice。

//! 块/列帧读取入口（自 pax_io_column.rs 1:1 下沉）：parallel/from_slice/skip/bitmap/fixed_raw。

//! PAX 持久化：列级读取与反序列化

use super::super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I32, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I64,
    PHYS_IPV4, PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME,
    PHYS_TIMESTAMP, PHYS_U32, PHYS_U64, PHYS_U8, PHYS_U16, PHYS_UUID,
};
use super::super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};
use super::v4::{read_v4_dict_column, read_v4_fixed_column, read_v4_var_column};
use super::v5::read_v5_forbp_column;
use super::helpers::{eof, read_u32_from, read_u64_from, require_len, take_byte, take_slice, with_zstd_decompressor};

/// 跳过一列帧（不解压不解析）——投影懒解压的跳列路径。
///
/// v4/v5 帧自带 frame_len O(1) 跳过（不解 region、不读 zone_map）；
/// 安全列按外层加密帧长跳（与 `read_column_block_from_slice` 同款先 decrypt
/// 检测）。enc 4/5 与老 cv 流臂已随 BATCH1-🔴-6 删除——统一响亮报错。
pub fn skip_column_block_from_slice(data: &[u8]) -> io::Result<usize> {
    if let Some((_opened, consumed)) = open_column_chunk_if_secure(data)? {
        return Ok(consumed);
    }
    let mut pos = 0;

    let data_count = read_u32_from(data, &mut pos, "PAX column data_count truncated")? as usize;
    const MAX_COL_DATA: usize = 1 << 20;
    if data_count > MAX_COL_DATA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX column data_count too large: {data_count}"),
        ));
    }
    let enc_tag = read_u32_from(data, &mut pos, "PAX column encoding truncated")?;

    match enc_tag {
        ENC_TAG_V4_FIXED | ENC_TAG_V4_VAR | ENC_TAG_V4_DICT | ENC_TAG_V5_FORBP => {
            // v4/v5 帧自带 frame_len，O(1) 跳过（不解 region、不读 zone_map）
            let frame_len =
                read_u32_from(data, &mut pos, "PAX v4 frame_len truncated")? as usize;
            const MAX_FRAME: usize = 1 << 28;
            if !(1..=MAX_FRAME).contains(&frame_len) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("PAX v4 frame_len invalid: {frame_len}"),
                ));
            }
            require_len(data, pos, frame_len, "PAX v4 frame truncated")?;
            pos += frame_len;
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "PAX column enc_tag {enc_tag} is a retired format (v1-v3 legacy cv/COMP frames)——\
                     disk must be all-v4; restore v2/v3 backups via git revert, not this reader"
                ),
            ))
        }
    }
    Ok(pos)
}
