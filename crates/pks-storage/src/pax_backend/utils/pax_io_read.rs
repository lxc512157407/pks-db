//! PAX 持久化：PaxBlock 读取与反序列化
//!
//! batch-1 v4 读臂删除（plan46 §4.6 迁移完成即删）后的存量：
//! - [`read_pax_block_v3_from_slice`]：v3/v4 块帧读（迁移工具 pax_v4_v5_diff
//!   的源侧依赖——120/120 迁移已完成，生产读路径不再使用；工具保留供
//!   后续数据集迁移/开源 checklist §8.3"迁移工具公开源码"）
//! - [`read_keys_from_slice`]：v5 块帧 keys 段读取（pax_io_v5 消费）
//! - v1/v2 块帧读、v4 列级并行读、delta v3 读等生产臂已删除——v5 读臂
//!   在 `pax_io_v5.rs`（块帧/列帧/zone_map 41B 全新布局）

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use std::io::{self};

/// 从字节切片解析 v3/v4 块帧：`[crc32:u32][payload]`——解析 payload 后校验
/// CRC，损坏响亮报错。**迁移工具（pax_v4_v5_diff）专用**——生产读路径
/// （load/lazy）已全走 v5（`pax_io_v5::read_pax_block_v5_from_slice`）。
/// `projected: Some(&[col_idx])` = 投影懒解压：只解投影列，非投影列跳帧。
pub fn read_pax_block_v3_from_slice(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
    if data.len() < 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v3 block too small (missing CRC prefix)",
        ));
    }
    let expect = u32::from_le_bytes(data.get(0..4).and_then(|s| s.try_into().ok()).ok_or_else(
        || io::Error::new(io::ErrorKind::InvalidData, "v3 block CRC prefix truncated"),
    )?);
    let (block, consumed) = read_pax_block_from_slice(&data[4..], num_columns, projected)?;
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

/// `projected: Some(&[col_idx])` = 投影懒解压：只解投影列，非投影列跳帧
/// （空占位 ColumnBlock 保持列序）；None = 全列（旧行为）。
pub fn read_pax_block_from_slice(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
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
    const MAX_ROWS: usize = 1 << 20;
    if row_count > MAX_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("row_count {row_count} exceeds MAX_ROWS {MAX_ROWS} (possible corruption)"),
        ));
    }
    // 校验体系补课 ⑤（fuzz 实证）：row_count == 0 不是合法块。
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
    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            // 非投影列：跳帧不解压（空占位保持列序）
            let skipped = super::pax_io_column::skip_column_block_from_slice(&data[pos..])?;
            pos += skipped;
            columns.push(ColumnBlock::empty());
            continue;
        }
        let (col, consumed) = super::pax_io_column::read_column_block_from_slice(&data[pos..])?;
        pos += consumed;
        columns.push(col);
    }

    Ok((
        PaxBlock {
            keys: keys.clone(),
            columns,
            deleted,
            row_count,
            bloom: None,
            evicted: false,
            estimated_size: 0,
            // 盘载路径 O(n) 检测恢复（v5 格式不落盘本标记，plan61 P0.3-②）
            sorted_by_pk: keys.windows(2).all(|w| w[0] <= w[1]),
        },
        pos,
    ))
}

/// 从字节切片读 keys（v5 块帧 keys 段——pax_io_v5 消费）
pub fn read_keys_from_slice(
    data: &[u8],
    pos: &mut usize,
    row_count: usize,
) -> io::Result<Vec<i64>> {
    let keys_size = row_count * 8;
    if data.len() < *pos + keys_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "keys truncated"));
    }
    // keys 是连续 i64 LE 流（BATCH-15 块级开销优化）：chunks_exact 让 LLVM
    // 把逐 key 的 8 次字节装载 + 边界检查向量化成 64 位装载——实测块级残差
    // 的 ~70% 在 keys 解析（探针口径：残差 106ms/22 题）。try_into 在
    // chunks_exact(8) 的恰好 8 字节块上恒成功，unwrap 无 panic 路径。
    let keys: Vec<i64> = data[*pos..*pos + keys_size]
        .chunks_exact(8)
        .map(|c| i64::from_le_bytes(c.try_into().unwrap()))
        .collect();
    *pos += keys_size;
    Ok(keys)
}

/// 从字节切片读 deleted 标记（v3/v4 每行 1B——迁移工具路径）
pub fn read_deleted_from_slice(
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
