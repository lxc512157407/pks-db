/// PAX 持久化：文件写入、序列化、LZ4 压缩

use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap, BLOCK_SIZE};
use crate::storage::pax_backend::pax_blocks::PaxBlock;
use std::fs::File;
use std::io::{self, BufWriter, Write as IoWrite};
use std::mem;
use std::path::Path;

// ========================================================================
// 常量与文件头
// ========================================================================

pub(crate) const PAX_MAGIC: &[u8; 4] = b"PAX1";
pub(crate) const PAX_VERSION: u32 = 1;

/// PAX 文件头 (32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
pub(crate) struct PaxFileHeader {
    pub(crate) magic: [u8; 4],
    pub(crate) version: u32,
    pub(crate) num_blocks: u32,
    pub(crate) num_columns: u32,
    pub(crate) block_size: u32,
    pub(crate) reserved: [u8; 12],
}

/// ColumnValue 标签
pub(crate) const CV_NULL: u8 = 0;
pub(crate) const CV_INT64: u8 = 1;
pub(crate) const CV_FLOAT64: u8 = 2;
pub(crate) const CV_STRING: u8 = 3;
pub(crate) const CV_BOOL: u8 = 4;

/// LZ4 列压缩阈值
const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 压缩最小收益比
const LZ4_MIN_RATIO: f64 = 0.85;

// ========================================================================
// 写入（序列化）
// ========================================================================

/// 将整个表 flush 到 .pax 文件
pub fn flush_table_to_file(
    table: &mut super::super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
) -> io::Result<()> {
    if !table.buffer.is_empty() {
        table.flush_buffer();
    }
    if !table.buffer_compact.is_empty() {
        table.flush_buffer_compact();
    }

    // 确保所有 evicted 块都恢复
    for block_idx in 0..table.blocks.len() {
        if table.blocks.get(block_idx).map_or(false, |b| b.evicted) {
            table.ensure_block_hot(block_idx);
        }
    }

    let file = File::create(path)?;
    let mut w = BufWriter::new(file);

    write_header(&mut w, table, field_names)?;
    write_field_names(&mut w, field_names)?;

    for block in &table.blocks {
        write_pax_block(&mut w, block)?;
    }

    w.flush()?;
    Ok(())
}

/// 写文件头
fn write_header(
    w: &mut BufWriter<File>,
    table: &super::super::pax_table::PaxTable,
    field_names: &[String],
) -> io::Result<()> {
    let header = PaxFileHeader {
        magic: *PAX_MAGIC,
        version: PAX_VERSION,
        num_blocks: table.blocks.len() as u32,
        num_columns: field_names.len() as u32,
        block_size: BLOCK_SIZE as u32,
        reserved: [0u8; 12],
    };
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            &header as *const _ as *const u8,
            mem::size_of::<PaxFileHeader>(),
        )
    };
    w.write_all(header_bytes)
}

/// 写字段名列表
fn write_field_names(w: &mut BufWriter<File>, field_names: &[String]) -> io::Result<()> {
    for name in field_names {
        let nb = name.as_bytes();
        w.write_all(&(nb.len() as u32).to_le_bytes())?;
        w.write_all(nb)?;
    }
    Ok(())
}

/// 写一个 PaxBlock 到文件
pub(crate) fn write_pax_block(
    w: &mut BufWriter<File>,
    block: &PaxBlock,
) -> io::Result<()> {
    w.write_all(&(block.row_count as u32).to_le_bytes())?;
    for &key in &block.keys {
        w.write_all(&key.to_le_bytes())?;
    }
    for &d in &block.deleted {
        w.write_all(&[d as u8])?;
    }
    for col in &block.columns {
        write_column_block(w, col)?;
    }
    Ok(())
}

/// 写一个列块（含 LZ4 压缩尝试）
fn write_column_block(w: &mut BufWriter<File>, col: &ColumnBlock) -> io::Result<()> {
    let mut raw_col = Vec::new();
    raw_col.extend_from_slice(&(col.data.len() as u32).to_le_bytes());

    let enc_tag: u32 = match &col.encoding {
        crate::storage::columnar_store::Encoding::Plain => 0,
        crate::storage::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::storage::columnar_store::Encoding::RLE { .. } => 2,
        crate::storage::columnar_store::Encoding::Dictionary { .. } => 3,
    };
    raw_col.extend_from_slice(&enc_tag.to_le_bytes());

    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.data.len() * 12);
    for cv in &col.data {
        write_cv_to_vec(&mut cv_buf, cv);
    }
    raw_col.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        raw_col.push(b as u8);
    }

    write_zone_map_to_vec(&mut raw_col, &col.zone_map)?;

    // 尝试 LZ4 压缩
    try_write_lz4(w, &raw_col)
}

/// 写 zone_map 到字节缓冲
fn write_zone_map_to_vec(
    buf: &mut Vec<u8>,
    zm: &Option<ZoneMap>,
) -> io::Result<()> {
    match zm {
        Some(zm) => {
            buf.push(1u8);
            write_cv_to_vec(buf, &zm.min);
            write_cv_to_vec(buf, &zm.max);
            buf.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            buf.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            buf.push(0u8);
        }
    }
    Ok(())
}

/// 尝试 LZ4 压缩写入
fn try_write_lz4(w: &mut BufWriter<File>, raw_col: &[u8]) -> io::Result<()> {
    if raw_col.len() >= LZ4_COMPRESS_THRESHOLD {
        let compressed = lz4_flex::compress(raw_col);
        let ratio = compressed.len() as f64 / raw_col.len() as f64;
        if ratio < LZ4_MIN_RATIO {
            w.write_all(&4u32.to_le_bytes())?;
            w.write_all(&(raw_col.len() as u32).to_le_bytes())?;
            w.write_all(&(compressed.len() as u32).to_le_bytes())?;
            w.write_all(&compressed)?;
            return Ok(());
        }
    }
    w.write_all(raw_col)?;
    Ok(())
}

/// 写 ColumnValue 到 Vec<u8>
fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::Int64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Float64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::String(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
    }
}

#[allow(dead_code)]
fn write_cv(w: &mut BufWriter<File>, cv: &ColumnValue) -> io::Result<()> {
    match cv {
        ColumnValue::Null => w.write_all(&[CV_NULL]),
        ColumnValue::Int64(v) => {
            w.write_all(&[CV_INT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::Float64(v) => {
            w.write_all(&[CV_FLOAT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::String(s) => {
            w.write_all(&[CV_STRING])?;
            let sb = s.as_bytes();
            w.write_all(&(sb.len() as u32).to_le_bytes())?;
            w.write_all(sb)
        }
        ColumnValue::Bool(b) => {
            w.write_all(&[CV_BOOL])?;
            w.write_all(&[*b as u8])
        }
    }
}
