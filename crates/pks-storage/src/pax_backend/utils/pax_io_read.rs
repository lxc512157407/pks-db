//! PAX 持久化：PaxBlock 读取与反序列化

use crate::pax_backend::pax_blocks::PaxBlock;
use std::io::{self};

// ========================================================================
// 读取（反序列化）— 基于字节切片
// ========================================================================

/// 从字节切片解析 PaxBlock（生产路径：pax_io_table.rs::load_blocks 调用）
/// v3 块帧：`[crc32:u32][payload]`——解析 payload 后校验 CRC，损坏响亮报错。
/// v1/v2 文件（无 CRC）走 [`read_pax_block_from_slice`]（调用方按文件版本选路）。
pub fn read_pax_block_v3_from_slice(
    data: &[u8],
    num_columns: usize,
) -> io::Result<(PaxBlock, usize)> {
    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v3 block too small (missing CRC prefix)",
        ));
    }
    let expect = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let (block, consumed) = read_pax_block_from_slice(&data[4..], num_columns)?;
    let actual = crc32fast::hash(&data[4..4 + consumed]);
    if actual != expect {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "block CRC mismatch: stored {expect:#010x} computed {actual:#010x} (possible corruption)"
            ),
        ));
    }
    Ok((block, consumed + 4))
}

pub fn read_pax_block_from_slice(data: &[u8], num_columns: usize) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;

    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "block too small",
        ));
    }
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    // 18-🟠-1: row_count 来自不可信磁盘头，u32 可达 4G。若不加界，
    // read_keys_from_slice 会 Vec::with_capacity(4G) → OOM。
    // 单块真实行数远小于 1<<20，超出即判损坏。
    const MAX_ROWS: usize = 1 << 20;
    if row_count > MAX_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("row_count {row_count} exceeds MAX_ROWS {MAX_ROWS} (possible corruption)"),
        ));
    }
    // 校验体系补课 ⑤（fuzz 实证）：row_count == 0 不是合法块——合法块恒
    // ≥1 行（rotation 只在 buffer 满时产块）。零行块的 payload 为空、
    // CRC32(空) = 0，会让"偏移指向文件零字节区"的畸形 idx 静默读成
    // 空块（静默丢行）——结构性拒绝，不依赖校验和。
    if row_count == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "row_count 0 is not a valid block (possible corruption)",
        ));
    }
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
