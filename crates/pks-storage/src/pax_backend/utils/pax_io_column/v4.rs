//! v4 列读取（自 pax_io_column.rs 1:1 下沉）：fixed/var/dict 三族 + pack_i4。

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
use super::v5::parse_zone_map_from_slice;
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

/// 读 v4 定宽帧：[frame_len][phys][width][validity][data][zone_map]
pub(crate) fn read_v4_fixed_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<ColumnBlock> {
    let frame_len = read_u32_from(data, pos, "PAX v4 frame_len truncated")? as usize;
    const MAX_FRAME: usize = 1 << 28;
    if !(2..=MAX_FRAME).contains(&frame_len) {
        // frame_len < 2 时 data[*pos+1]（width）会越界——不可信源下限校验
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v4 frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v4 frame truncated")?;
    let phys = take_byte(data, pos, "PAX v4 phys truncated")?;
    let width = take_byte(data, pos, "PAX v4 width truncated")?;
    let validity = read_region(data, pos, "PAX v4 validity")?;
    let raw_data = read_region(data, pos, "PAX v4 data")?;
    let zone_map = parse_zone_map_from_slice(data, pos)?;
    let typed = fixed_raw_to_typed(phys, width, &raw_data, data_count)?;
    let null_bitmap = bitmap_to_nulls(&validity, data_count);
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
        gin: None,
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}

/// 读 v4 变长帧：[frame_len][phys][validity][offsets][bytes][zone_map]
pub(crate) fn read_v4_var_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<ColumnBlock> {
    let frame_len = read_u32_from(data, pos, "PAX v4 frame_len truncated")? as usize;
    const MAX_FRAME: usize = 1 << 28;
    if !(1..=MAX_FRAME).contains(&frame_len) {
        // frame_len = 0 时 data[*pos]（phys）越过帧体——不可信源下限校验
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v4 frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v4 frame truncated")?;
    let phys = take_byte(data, pos, "PAX v4 phys truncated")?;
    *pos += 1; // width 占位（变长 width 恒 0，与写侧 body 布局对齐）
    let validity = read_region(data, pos, "PAX v4 validity")?;
    let offsets_raw = read_region(data, pos, "PAX v4 offsets")?;
    let bytes_raw = read_region(data, pos, "PAX v4 bytes")?;

    let zone_map = parse_zone_map_from_slice(data, pos)?;

    // offsets = (n+1) × u32 LE
    let expect_offsets = data_count
        .checked_add(1)
        .and_then(|c| c.checked_mul(4))
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "v4 offsets overflow"))?;
    if offsets_raw.len() != expect_offsets {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "v4 offsets size mismatch: expected {expect_offsets}, got {}",
                offsets_raw.len()
            ),
        ));
    }
    let mut offsets = Vec::with_capacity(data_count + 1);
    for c in offsets_raw.chunks_exact(4) {
        offsets.push(u32::from_le_bytes(c.try_into().map_err(|_| {
            io::Error::new(io::ErrorKind::InvalidData, "v4 offset")
        })?));
    }
    // 差分逆变换（写侧 typed_var_raw 对称）：首值原样，后续累加还原绝对偏移
    for i in 1..offsets.len() {
        offsets[i] = offsets[i].wrapping_add(offsets[i - 1]);
    }
    let vlb = pks_common::storage_backend::VarLenBuffer::from_raw(bytes_raw, offsets).ok_or_else(
        || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "v4 var offsets invariant check failed (possible corruption)",
                    &[],
                ),
            )
        },
    )?;

    let typed = match phys {
        PHYS_STR => TypedColumn::Str(std::sync::Arc::new(vlb)),
        PHYS_BYTES => TypedColumn::Bytes(vlb),
        // Phase A-2：Json 入变长车道
        PHYS_JSON => TypedColumn::Json(vlb),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v4 var unknown phys {phys}"),
            ));
        }
    };
    let null_bitmap = bitmap_to_nulls(&validity, data_count);
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
        gin: None,
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}

/// 读 plan43 E3 字典帧。帧体：`[phys][width=0][validity region][码本 region]
/// [码流 region][zone_map]`——码本 = `[distinct:u32]` + 每条 `[len:u32][bytes]`，
/// 码流 = n×u8（null 行码位占位，读侧按 validity 屏蔽不查表）。
///
/// 重建：按码查表拼接回连续 bytes + offsets → `VarLenBuffer`（与 V4_VAR 的
/// 内存形态逐字节一致——上游 gather/零拷贝共享路径零改动）。不可信源全界
/// 校验：distinct ≤ 256、单串长度上限、码值 < distinct、码流长度 == n。
pub(crate) fn read_v4_dict_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<ColumnBlock> {
    let frame_len = read_u32_from(data, pos, "PAX v4 dict frame_len truncated")? as usize;
    const MAX_FRAME: usize = 1 << 28;
    if !(1..=MAX_FRAME).contains(&frame_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v4 dict frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v4 dict frame truncated")?;
    let phys = take_byte(data, pos, "PAX v4 dict phys truncated")?;
    *pos += 1; // width 占位（字典帧 width 恒 0）
    let validity = read_region(data, pos, "PAX v4 dict validity")?;
    let codebook_raw = read_region(data, pos, "PAX v4 dict codebook")?;
    let codes = read_region(data, pos, "PAX v4 dict codes")?;
    let zone_map = parse_zone_map_from_slice(data, pos)?;

    // 解码本（首 4 字节 distinct 计数 + 逐条长度前缀串）
    if codebook_raw.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v4 dict codebook too short",
        ));
    }
    let mut distinct_pos = 0usize;
    let distinct = read_u32_from(
        &codebook_raw,
        &mut distinct_pos,
        "v4 dict codebook too short",
    )? as usize;
    // distinct=0 合法（全 null 串列：try_dict_raw 可产出空码本——写读闭环
    // 修复：原校验拒绝 v4 写侧可达的合法态，nation.pax 迁移对拍实证）。
    // 非 null 行码 ∈ 0..distinct-1 仍由下方码值界校验兜底。
    if distinct > 256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v4 dict distinct out of range: {distinct}"),
        ));
    }
    const MAX_DICT_STR: usize = 1 << 24; // 16MB 单串上限（码本条目）
    let mut cp = 4usize;
    let mut codebook: Vec<&[u8]> = Vec::with_capacity(distinct);
    for _ in 0..distinct {
        let len = match codebook_raw
            .get(cp..cp.saturating_add(4))
            .and_then(|s| s.try_into().ok())
            .map(u32::from_le_bytes)
        {
            Some(l) => l as usize,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v4 dict codebook entry header truncated",
                ));
            }
        };
        cp += 4;
        if len > MAX_DICT_STR {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v4 dict codebook entry too long",
            ));
        }
        let entry = match codebook_raw.get(cp..cp + len) {
            Some(e) => e,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v4 dict codebook entry truncated",
                ));
            }
        };
        codebook.push(entry);
        cp += len;
    }
    if codes.len() != data_count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "v4 dict codes size mismatch: expected {data_count}, got {}",
                codes.len()
            ),
        ));
    }

    // 展开回 VarLenBuffer（null 行空串占位——值无意义，validity 已标 null）
    let null_bitmap = bitmap_to_nulls(&validity, data_count);
    let mut bytes: Vec<u8> = Vec::new();
    let mut offsets = Vec::with_capacity(data_count + 1);
    offsets.push(0u32);
    for (i, &code) in codes.iter().enumerate() {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            offsets.push(bytes.len() as u32);
            continue;
        }
        let val = codebook.get(code as usize).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v4 dict code out of range: {}", codes[i]),
            )
        })?;
        bytes.extend_from_slice(val);
        offsets.push(bytes.len() as u32);
    }
    let vlb =
        pks_common::storage_backend::VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "v4 dict offsets invariant check failed (possible corruption)",
                    &[],
                ),
            )
        })?;

    let typed = match phys {
        PHYS_STR => TypedColumn::Str(std::sync::Arc::new(vlb)),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v4 dict unknown phys {phys}"),
            ));
        }
    };
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
        gin: None,
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}
