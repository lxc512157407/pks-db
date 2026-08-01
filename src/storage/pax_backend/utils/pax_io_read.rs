//! PAX 持久化：PaxBlock 读取与反序列化

use crate::storage::pax_backend::pax_blocks::PaxBlock;
use std::io::{self};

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
            estimated_size: 0,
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
