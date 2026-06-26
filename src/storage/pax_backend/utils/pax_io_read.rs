//! PAX 持久化：PaxBlock 读取与反序列化

use super::pax_io_column::read_column_block;
use crate::storage::pax_backend::pax_blocks::PaxBlock;
use std::fs::File;
use std::io::{self, Read as IoRead};

// ========================================================================
// 读取（反序列化）— 基于 File
// ========================================================================

/// 从文件读一个 PaxBlock
#[allow(dead_code)]
pub fn read_pax_block(r: &mut File, num_columns: usize) -> io::Result<PaxBlock> {
    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let row_count = u32::from_le_bytes(buf4) as usize;

    let mut keys = Vec::with_capacity(row_count);
    let mut buf8 = [0u8; 8];
    for _ in 0..row_count {
        r.read_exact(&mut buf8)?;
        keys.push(i64::from_le_bytes(buf8));
    }

    let mut deleted = vec![false; row_count];
    let mut buf1 = [0u8; 1];
    for d in &mut deleted {
        r.read_exact(&mut buf1)?;
        *d = buf1[0] != 0;
    }

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        columns.push(read_column_block(r)?);
    }

    Ok(PaxBlock {
        keys,
        columns,
        deleted,
        row_count,
        bloom: None,
        evicted: false,
    })
}

// ========================================================================
// 读取（反序列化）— 基于字节切片
// ========================================================================

/// 从字节切片解析 PaxBlock
#[allow(dead_code)]
pub fn read_pax_block_from_slice(data: &[u8], num_columns: usize) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;

    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block too small",
        ));
    }
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    let keys = read_keys_from_slice(data, &mut pos, row_count)?;
    let deleted = read_deleted_from_slice(data, &mut pos, row_count)?;

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        let (col, consumed) = super::pax_io_column::read_column_block_from_slice(&data[pos..])?;
        pos += consumed;
        columns.push(col);
    }

    Ok((
        PaxBlock {
            keys,
            columns,
            deleted,
            row_count,
            bloom: None,
            evicted: false,
        },
        pos,
    ))
}

/// 从字节切片读 keys
fn read_keys_from_slice(data: &[u8], pos: &mut usize, row_count: usize) -> io::Result<Vec<i64>> {
    let keys_size = row_count * 8;
    if data.len() < *pos + keys_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "keys truncated"));
    }
    let mut keys = Vec::with_capacity(row_count);
    for i in 0..row_count {
        let off = *pos + i * 8;
        keys.push(i64::from_le_bytes([
            data[off],
            data[off + 1],
            data[off + 2],
            data[off + 3],
            data[off + 4],
            data[off + 5],
            data[off + 6],
            data[off + 7],
        ]));
    }
    *pos += keys_size;
    Ok(keys)
}

/// 从字节切片读 deleted 标记
fn read_deleted_from_slice(
    data: &[u8],
    pos: &mut usize,
    row_count: usize,
) -> io::Result<Vec<bool>> {
    if data.len() < *pos + row_count {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "deleted truncated",
        ));
    }
    let deleted: Vec<bool> = (0..row_count).map(|i| data[*pos + i] != 0).collect();
    *pos += row_count;
    Ok(deleted)
}
