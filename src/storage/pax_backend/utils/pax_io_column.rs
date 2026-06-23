//! PAX 持久化：列级读取与反序列化

use super::pax_io::{CV_BOOL, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING};
use crate::storage::column_chunk_secure::open_column_chunk_if_secure;
use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::zone_map::ZoneMap;
use std::fs::File;
use std::io::{self, Read as IoRead};

/// #29 FIX: PAX 列块最大行数，防止恶意文件触发 OOM
const MAX_COLUMN_ROW_COUNT: usize = 10_000_000; // 1000万行
/// #29 FIX: 单个字符串值最大长度
const MAX_STRING_VALUE_LEN: usize = 64 * 1024 * 1024; // 64MB

// ========================================================================
// File-based 列读取
// ========================================================================

/// 从文件读一个 ColumnBlock
#[allow(dead_code)]
pub fn read_column_block(r: &mut File) -> io::Result<ColumnBlock> {
    let mut buf4 = [0u8; 4];
    let mut buf1 = [0u8; 1];
    let mut buf8 = [0u8; 8];

    r.read_exact(&mut buf4)?;
    let data_count = u32::from_le_bytes(buf4) as usize;
    // #29 FIX: 校验 data_count 上限，防止恶意文件触发 OOM
    if data_count > MAX_COLUMN_ROW_COUNT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX column data_count {} exceeds max {}", data_count, MAX_COLUMN_ROW_COUNT),
        ));
    }

    r.read_exact(&mut buf4)?;
    let _encoding = u32::from_le_bytes(buf4);

    let mut data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        data.push(read_cv(r)?);
    }

    let mut null_bitmap = vec![false; data_count];
    for nb in &mut null_bitmap {
        r.read_exact(&mut buf1)?;
        *nb = buf1[0] != 0;
    }

    r.read_exact(&mut buf1)?;
    let zone_map = read_zone_map(r, &mut buf1, &mut buf8)?;

    Ok(ColumnBlock {
        data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

/// 从文件读 zone_map
fn read_zone_map(
    r: &mut File,
    buf1: &mut [u8; 1],
    buf8: &mut [u8; 8],
) -> io::Result<Option<ZoneMap>> {
    if buf1[0] == 1 {
        let min = read_cv(r)?;
        let max = read_cv(r)?;
        r.read_exact(buf8)?;
        let null_count = u64::from_le_bytes(*buf8) as usize;
        r.read_exact(buf8)?;
        let distinct_count = u64::from_le_bytes(*buf8) as usize;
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

/// 从文件读 ColumnValue
#[allow(dead_code)]
pub fn read_cv(r: &mut File) -> io::Result<ColumnValue> {
    let mut buf1 = [0u8; 1];
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    r.read_exact(&mut buf1)?;
    match buf1[0] {
        CV_NULL => Ok(ColumnValue::Null),
        CV_INT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Int64(i64::from_le_bytes(buf8)))
        }
        CV_FLOAT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Float64(f64::from_le_bytes(buf8)))
        }
        CV_STRING => {
            r.read_exact(&mut buf4)?;
            let slen = u32::from_le_bytes(buf4) as usize;
            // #29 FIX: 校验字符串长度上限，防止恶意文件触发 OOM
            if slen > MAX_STRING_VALUE_LEN {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("PAX string len {} exceeds max {}", slen, MAX_STRING_VALUE_LEN),
                ));
            }
            let mut sbytes = vec![0u8; slen];
            r.read_exact(&mut sbytes)?;
            Ok(ColumnValue::String(
                String::from_utf8(sbytes).map_err(io::Error::other)?,
            ))
        }
        CV_BOOL => {
            r.read_exact(&mut buf1)?;
            Ok(ColumnValue::Bool(buf1[0] != 0))
        }
        _ => Ok(ColumnValue::Null),
    }
}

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
    // #29 FIX: 校验 data_count 上限
    if data_count > MAX_COLUMN_ROW_COUNT {
        return Err(eof("PAX column data_count exceeds max"));
    }
    let enc_tag = read_u32_from(data, &mut pos, "PAX column encoding truncated")?;

    // LZ4 压缩列
    if enc_tag == 4 {
        return read_lz4_column(data, &mut pos, data_count);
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
    let compressed_size = read_u32_from(data, pos, "PAX LZ4 size truncated")? as usize;
    require_len(data, *pos, compressed_size, "PAX LZ4 payload truncated")?;
    let compressed = &data[*pos..*pos + compressed_size];
    *pos += compressed_size;

    let raw = lz4_flex::decompress(compressed, raw_size)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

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
    let null_bitmap: Vec<bool> = (0..data_count).map(|i| raw[pos + i] != 0).collect();
    pos += data_count;

    let zone_map = parse_zone_map_from_slice(raw, &mut pos)?;

    Ok((
        ColumnBlock {
            data: col_data,
            null_bitmap,
            zone_map,
            encoding: crate::storage::columnar_store::Encoding::Plain,
            row_count: data_count,
        },
        pos,
    ))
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
    let null_bitmap: Vec<bool> = (0..data_count).map(|i| data[*pos + i] != 0).collect();
    *pos += data_count;

    let zone_map = parse_zone_map_from_slice(data, pos)?;

    Ok(ColumnBlock {
        data: col_data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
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
            Ok((ColumnValue::Int64(v), 9))
        }
        CV_FLOAT64 => {
            require_len(data, 1, 8, "PAX float64 value truncated")?;
            let v = f64::from_le_bytes([
                data[1], data[2], data[3], data[4], data[5], data[6], data[7], data[8],
            ]);
            Ok((ColumnValue::Float64(v), 9))
        }
        CV_STRING => {
            require_len(data, 1, 4, "PAX string length truncated")?;
            let slen = u32::from_le_bytes([data[1], data[2], data[3], data[4]]) as usize;
            require_len(data, 5, slen, "PAX string payload truncated")?;
            let s = String::from_utf8(data[5..5 + slen].to_vec()).map_err(io::Error::other)?;
            Ok((ColumnValue::String(s), 5 + slen))
        }
        CV_BOOL => {
            require_len(data, 1, 1, "PAX bool value truncated")?;
            Ok((ColumnValue::Bool(data[1] != 0), 2))
        }
        _ => Ok((ColumnValue::Null, 1)),
    }
}
