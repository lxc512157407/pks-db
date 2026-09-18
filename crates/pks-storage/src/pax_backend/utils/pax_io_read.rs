//! PAX 持久化：PaxBlock 读取与反序列化

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use std::io::{self};

// ========================================================================
// 读取（反序列化）— 基于字节切片
// ========================================================================

/// 从字节切片解析 PaxBlock（生产路径：pax_io_table.rs::load_blocks 调用）
/// v3 块帧：`[crc32:u32][payload]`——解析 payload 后校验 CRC，损坏响亮报错。
/// v1/v2 文件（无 CRC）走 [`read_pax_block_from_slice`]（调用方按文件版本选路）。
/// `projected` 见 [`read_pax_block_from_slice`]。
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
    let expect = u32::from_le_bytes(
        data.get(0..4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v3 block CRC prefix truncated")
            })?,
    );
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
pub fn read_keys_from_slice(data: &[u8], pos: &mut usize, row_count: usize) -> io::Result<Vec<i64>> {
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

// ========================================================================
// plan37 P0：列级并行读块封装（调用 pax_io_column 两阶段实现）
// ========================================================================

/// 列级并行读块（v1/v2 文件，无 CRC）。与 `read_pax_block_from_slice` 同入口，
/// 内部走两阶段 rayon 列并行解压。`projected` 同 [`read_pax_block_from_slice`]。
pub fn read_pax_block_parallel(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
    super::pax_io_column::read_pax_block_parallel(data, num_columns, projected)
}

/// 列级并行读块（v3 文件，带 CRC 前缀）。与 `read_pax_block_v3_from_slice` 同入口，
/// 内部走两阶段 rayon 列并行解压。`projected` 同 [`read_pax_block_from_slice`]。
pub fn read_pax_block_v3_parallel(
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
    let expect = u32::from_le_bytes(
        data.get(0..4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v3 block CRC prefix truncated")
            })?,
    );
    let (block, consumed) = read_pax_block_parallel(&data[4..], num_columns, projected)?;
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

// ========================================================================
// 第十三批洼地清偿：块读取守卫族（串行 + v3 CRC + 并行 + 投影跳帧）。
// ========================================================================
#[cfg(test)]
mod r24_read_guards_tests {
    use super::*;
    use crate::columnar_store::{ColumnBlock, ColumnValue};
    use crate::pax_backend::PaxBlock;
    use crate::pax_backend::utils::{write_pax_block_with, CompressionAlgo};

    /// 双列块 → v3 帧字节（[crc:4][payload]）。
    fn two_col_v3() -> Vec<u8> {
        let b = PaxBlock {
            keys: vec![1, 2],
            columns: vec![
                ColumnBlock::from_values(vec![ColumnValue::I64(10), ColumnValue::I64(20)]),
                ColumnBlock::from_values(vec![
                    ColumnValue::Str("a".into()),
                    ColumnValue::Str("b".into()),
                ]),
            ],
            deleted: vec![false, false],
            row_count: 2,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut buf = Vec::new();
        write_pax_block_with(&mut buf, &b, CompressionAlgo::None).expect("write block");
        buf
    }

    /// 帧过小（缺 CRC 前缀）：串行与并行双入口（20-24 / 178-181）。
    #[test]
    fn r24_v3_too_small() {
        assert!(read_pax_block_v3_from_slice(&[1, 2], 1, None).is_err());
        assert!(read_pax_block_v3_parallel(&[1], 1, None).is_err());
    }

    /// CRC 损坏响亮报错：串行（34-43）与并行（193-198）双入口。
    #[test]
    fn r24_v3_crc_mismatch() {
        let mut bad = two_col_v3();
        bad[1] ^= 0xFF;
        let e = match read_pax_block_v3_from_slice(&bad, 2, None) {
            Err(e) => e,
            Ok(_) => panic!("串行应拒"),
        };
        assert!(e.to_string().contains("CRC mismatch"), "实际: {e}");
        assert!(read_pax_block_v3_parallel(&bad, 2, None).is_err(), "并行应拒");
    }

    /// row_count 不可信头双守卫：超 MAX_ROWS（66-70）与零行（76-81）。
    #[test]
    fn r24_row_count_guards() {
        let huge = [0xFFu8; 8];
        let e = match read_pax_block_from_slice(&huge, 1, None) {
            Err(e) => e,
            Ok(_) => panic!("超界应拒"),
        };
        assert!(e.to_string().contains("MAX_ROWS"), "实际: {e}");
        let zero = [0u8; 8];
        let e = match read_pax_block_from_slice(&zero, 1, None) {
            Err(e) => e,
            Ok(_) => panic!("零行应拒"),
        };
        assert!(e.to_string().contains("row_count 0"), "实际: {e}");
    }

    /// keys/deleted 段截断（84-89 / 119 / 146-149）。
    #[test]
    fn r24_keys_deleted_truncated() {
        let mut keys_only = 2u32.to_le_bytes().to_vec();
        keys_only.extend_from_slice(&[0u8; 4]); // 需 16B 只给 4B
        let e = match read_pax_block_from_slice(&keys_only, 1, None) {
            Err(e) => e,
            Ok(_) => panic!("keys 截断应拒"),
        };
        assert!(e.to_string().contains("keys truncated"), "实际: {e}");
        let mut no_deleted = 1u32.to_le_bytes().to_vec();
        no_deleted.extend_from_slice(&0i64.to_le_bytes()); // keys 齐，deleted 缺
        let e = match read_pax_block_from_slice(&no_deleted, 1, None) {
            Err(e) => e,
            Ok(_) => panic!("deleted 截断应拒"),
        };
        assert!(e.to_string().contains("deleted truncated"), "实际: {e}");
    }

    /// 串行读 Ok 路径（101-112）+ 投影懒解压跳帧臂（89-94）：
    /// 非投影列空占位保持列序，投影列数据完好。
    #[test]
    fn r24_serial_roundtrip_and_projected_skip() {
        let v = two_col_v3();
        let payload = &v[4..];

        // 全列
        let (blk, consumed) = read_pax_block_from_slice(payload, 2, None).expect("全列读");
        assert_eq!(blk.keys, vec![1, 2]);
        assert_eq!(blk.columns.len(), 2);
        assert_eq!(blk.columns[0].row_count, 2);
        assert_eq!(consumed + 4, v.len(), "消费恰好整帧");

        // 投影 [0]：列 1 跳帧空占位
        let (blk, consumed) = read_pax_block_from_slice(payload, 2, Some(&[0])).expect("投影读");
        assert_eq!(blk.keys, vec![1, 2]);
        assert_eq!(blk.columns[0].row_count, 2, "投影列完好");
        assert_eq!(blk.columns[1].row_count, 0, "非投影列空占位");
        assert_eq!(consumed + 4, v.len());
    }
}
