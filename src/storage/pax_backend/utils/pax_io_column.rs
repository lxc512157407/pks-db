//! PAX 持久化：列级读取与反序列化

use super::pax_io::{CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING};
use crate::storage::column_chunk_secure::open_column_chunk_if_secure;
use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::zone_map::ZoneMap;
use std::io::{self};

// ========================================================================
// 切片-based 列读取
// ========================================================================

fn eof(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, msg)
}

fn require_len(data: &[u8], pos: usize, len: usize, msg: &str) -> io::Result<()> {
    if pos.checked_add(len).is_some_and(|end| end <= data.len()) {
        Ok(())
    } else {
        Err(eof(msg))
    }
}

fn read_u32_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u32> {
    require_len(data, *pos, 4, msg)?;
    let value = u32::from_le_bytes([data[*pos], data[*pos + 1], data[*pos + 2], data[*pos + 3]]);
    *pos += 4;
    Ok(value)
}

fn read_u64_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u64> {
    require_len(data, *pos, 8, msg)?;
    let value = u64::from_le_bytes([
        data[*pos],
        data[*pos + 1],
        data[*pos + 2],
        data[*pos + 3],
        data[*pos + 4],
        data[*pos + 5],
        data[*pos + 6],
        data[*pos + 7],
    ]);
    *pos += 8;
    Ok(value)
}

/// 从字节切片解析 ColumnBlock
#[allow(dead_code)]
pub fn read_column_block_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    if let Some((opened, consumed)) = open_column_chunk_if_secure(data)? {
        let (col, _) = read_column_block_from_slice(&opened)?;
        return Ok((col, consumed));
    }
    let mut pos = 0;

    let data_count = read_u32_from(data, &mut pos, "PAX column data_count truncated")? as usize;
    // 防 OOM/DoS：data_count 来自不可信切片，未校验会让下游 parse_uncompressed_column* 内
    // Vec::with_capacity(data_count)（每元素 ColumnValue 较大）巨量分配，与 decoding 同形地雷。
    // 源头一处拦截即可覆盖 read_lz4_column 与 parse_uncompressed_column_from_pos 两条路径。
    const MAX_COL_DATA: usize = 1 << 20; // 1M 行/列，远超真实列基数
    if data_count > MAX_COL_DATA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX column data_count too large: {data_count}"),
        ));
    }
    let enc_tag = read_u32_from(data, &mut pos, "PAX column encoding truncated")?;

    // LZ4 压缩列
    if enc_tag == 4 {
        return read_lz4_column(data, &mut pos, data_count);
    }

    // P5: ZSTD 压缩列
    if enc_tag == 5 {
        return read_zstd_column(data, &mut pos, data_count);
    }

    parse_uncompressed_column_from_pos(data, data_count, &mut pos).map(|col| (col, pos))
}

/// 读取 LZ4 压缩列
fn read_lz4_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<(ColumnBlock, usize)> {
    let raw_size = read_u32_from(data, pos, "PAX LZ4 raw size truncated")? as usize;
    // 防 OOM/DoS：raw_size 来自不可信切片，lz4_flex::decompress 内部按 raw_size 预分配输出 Vec，
    // 畸形 raw_size 可触发 GB 级分配（与 value_compress 同形地雷）。
    const MAX_RAW_SIZE: usize = 1 << 28; // 256MB，远超单列原始体积
    if raw_size > MAX_RAW_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX LZ4 raw_size too large: {raw_size}"),
        ));
    }
    let compressed_size = read_u32_from(data, pos, "PAX LZ4 size truncated")? as usize;
    require_len(data, *pos, compressed_size, "PAX LZ4 payload truncated")?;
    let compressed = &data[*pos..*pos + compressed_size];
    *pos += compressed_size;

    let raw = lz4_flex::decompress(compressed, raw_size)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    parse_uncompressed_column(&raw, data_count).map(|(col, _)| (col, *pos))
}

/// 读取 ZSTD 压缩列（P5）
fn read_zstd_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<(ColumnBlock, usize)> {
    let raw_size = read_u32_from(data, pos, "PAX ZSTD raw size truncated")? as usize;
    const MAX_RAW_SIZE: usize = 1 << 28; // 256MB
    if raw_size > MAX_RAW_SIZE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX ZSTD raw_size too large: {raw_size}"),
        ));
    }
    let compressed_size = read_u32_from(data, pos, "PAX ZSTD size truncated")? as usize;
    require_len(data, *pos, compressed_size, "PAX ZSTD payload truncated")?;
    let compressed = &data[*pos..*pos + compressed_size];
    *pos += compressed_size;

    let raw = zstd::stream::decode_all(compressed)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    if raw.len() != raw_size {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "PAX ZSTD decompressed size mismatch: expected {raw_size}, got {}",
                raw.len()
            ),
        ));
    }

    parse_uncompressed_column(&raw, data_count).map(|(col, _)| (col, *pos))
}

/// 从已解压的字节切片解析列
fn parse_uncompressed_column(raw: &[u8], data_count: usize) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&raw[pos..])?;
        pos += consumed;
        col_data.push(cv);
    }

    require_len(raw, pos, data_count, "PAX null bitmap truncated")?;
    let _null_bitmap: Vec<bool> = (0..data_count).map(|i| raw[pos + i] != 0).collect();
    pos += data_count;

    let zone_map = parse_zone_map_from_slice(raw, &mut pos)?;

    let mut block = ColumnBlock::from_values(col_data);
    block.zone_map = zone_map;

    Ok((block, pos))
}

/// 从原始位置解析未压缩列
fn parse_uncompressed_column_from_pos(
    data: &[u8],
    data_count: usize,
    pos: &mut usize,
) -> io::Result<ColumnBlock> {
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&data[*pos..])?;
        *pos += consumed;
        col_data.push(cv);
    }

    require_len(data, *pos, data_count, "PAX null bitmap truncated")?;
    let _null_bitmap: Vec<bool> = (0..data_count).map(|i| data[*pos + i] != 0).collect();
    *pos += data_count;

    let zone_map = parse_zone_map_from_slice(data, pos)?;

    let mut block = ColumnBlock::from_values(col_data);
    block.zone_map = zone_map;

    Ok(block)
}

/// 从字节切片解析 zone_map
fn parse_zone_map_from_slice(data: &[u8], pos: &mut usize) -> io::Result<Option<ZoneMap>> {
    require_len(data, *pos, 1, "PAX zone map flag truncated")?;
    let has_zm = data[*pos] != 0;
    *pos += 1;
    if has_zm {
        let (min, c1) = read_cv_from_slice(&data[*pos..])?;
        *pos += c1;
        let (max, c2) = read_cv_from_slice(&data[*pos..])?;
        *pos += c2;
        let null_count = read_u64_from(data, pos, "PAX zone map null_count truncated")? as usize;
        let distinct_count =
            read_u64_from(data, pos, "PAX zone map distinct_count truncated")? as usize;
        Ok(Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        }))
    } else {
        Ok(None)
    }
}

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
                data[1], data[2], data[3], data[4], data[5], data[6], data[7], data[8],
                data[9], data[10], data[11], data[12], data[13], data[14], data[15], data[16],
            ]);
            Ok((ColumnValue::Decimal128(v, 0), 17))
        }
        _ => Ok((ColumnValue::Null, 1)),
    }
}
