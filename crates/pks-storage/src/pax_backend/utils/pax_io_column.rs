//! PAX 持久化：列级读取与反序列化

use super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F64, PHYS_I32, PHYS_I64, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32,
    PHYS_U64,
};
use super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

// ========================================================================
// 切片-based 列读取
// ========================================================================

fn eof(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, msg)
}

/// plan38 S4：zstd 解压上下文 thread_local 复用（见 read_region 文档）。
fn with_zstd_decompressor<T>(
    f: impl FnOnce(&mut zstd::bulk::Decompressor<'static>) -> io::Result<T>,
) -> io::Result<T> {
    thread_local! {
        static DECOMP: std::cell::RefCell<Option<zstd::bulk::Decompressor<'static>>> =
            const { std::cell::RefCell::new(None) };
    }
    DECOMP.with(|cell| {
        let mut g = cell.borrow_mut();
        // 用 insert 替代 expect：若为 None 则插入新建的 decompressor，返回 &mut 引用
        let decomp = match g.as_mut() {
            Some(d) => d,
            None => {
                let new_decomp = zstd::bulk::Decompressor::new()
                    .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                g.insert(new_decomp)
            }
        };
        f(decomp)
    })
}

fn require_len(data: &[u8], pos: usize, len: usize, msg: &str) -> io::Result<()> {
    if pos.checked_add(len).is_some_and(|end| end <= data.len()) {
        Ok(())
    } else {
        Err(eof(msg))
    }
}

/// 取 pos..pos+len 子切片并推进游标（require_len + 裸切片合一，消除检查与使用分离）
fn take_slice<'a>(data: &'a [u8], pos: &mut usize, len: usize, msg: &str) -> io::Result<&'a [u8]> {
    let end = pos.checked_add(len).ok_or_else(|| eof(msg))?;
    let s = data.get(*pos..end).ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(s)
}

/// 取 pos 处单字节并推进游标
fn take_byte(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u8> {
    let b = *data.get(*pos).ok_or_else(|| eof(msg))?;
    *pos += 1;
    Ok(b)
}

/// 从 pos 读取 4 字节，边界安全（get 替代裸索引；checked_add 防范围回绕）
fn read_u32_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u32> {
    let end = pos.checked_add(4).ok_or_else(|| eof(msg))?;
    let slice: [u8; 4] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(u32::from_le_bytes(slice))
}

/// 从 pos 读取 8 字节，边界安全
fn read_u64_from(data: &[u8], pos: &mut usize, msg: &str) -> io::Result<u64> {
    let end = pos.checked_add(8).ok_or_else(|| eof(msg))?;
    let slice: [u8; 8] = data
        .get(*pos..end)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| eof(msg))?;
    *pos = end;
    Ok(u64::from_le_bytes(slice))
}

// ========================================================================
// plan37 P0：列级并行解压
// ========================================================================
//
// 两阶段法：阶段一只做列帧头解析（不 decompress），阶段二 rayon 并行
// decompress + parse。对未压缩列回退原 `parse_uncompressed_column_from_pos`
// 一次消费，不做双解析。

use rayon::prelude::*;

#[derive(Debug, Clone, Copy)]
enum ColumnParseTask {
    /// 未压缩列（两阶段解析器当前恒产出 Zstd/Lz4 任务；变体保留作格式完备性）
    #[allow(dead_code)]
    Uncompressed { start: usize, len: usize, data_count: usize },
    Zstd { start: usize, len: usize, data_count: usize, raw_size: usize },
    Lz4 { start: usize, len: usize, data_count: usize, raw_size: usize },
}

fn execute_column_task(data: &[u8], task: ColumnParseTask) -> io::Result<ColumnBlock> {
    match task {
        ColumnParseTask::Uncompressed { start, len, data_count } => {
            let region = data
                .get(start..start.checked_add(len).ok_or_else(|| eof("column region overflow"))?)
                .ok_or_else(|| eof("column region truncated"))?;
            parse_uncompressed_column_from_pos(region, data_count, &mut 0)
        }
        ColumnParseTask::Zstd { start, len, data_count, raw_size } => {
            let compressed = data
                .get(start..start.checked_add(len).ok_or_else(|| eof("column region overflow"))?)
                .ok_or_else(|| eof("column region truncated"))?;
            let raw = zstd::stream::decode_all(compressed)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            if raw.len() != raw_size {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("PAX ZSTD decompressed size mismatch: expected {raw_size}, got {}", raw.len()),
                ));
            }
            let (col, _) = parse_uncompressed_column(&raw, data_count)?;
            Ok(col)
        }
        ColumnParseTask::Lz4 { start, len, data_count, raw_size } => {
            let compressed = data
                .get(start..start.checked_add(len).ok_or_else(|| eof("column region overflow"))?)
                .ok_or_else(|| eof("column region truncated"))?;
            let raw = lz4_flex::decompress(compressed, raw_size)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let (col, _) = parse_uncompressed_column(&raw, data_count)?;
            Ok(col)
        }
    }
}

/// 两阶段列并行读块（阶段一头 + 阶段二 rayon decompress）。
/// 未压缩列回退一次消费；安全列提前 decrypt 后走原路径。
/// `projected: Some(&[col_idx])` 只解投影列，非投影列 `skip_column_block_from_slice`
/// 跳过（空占位列保持列序）；None = 全列（旧行为）。
pub fn read_pax_block_parallel(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;
    let row_count = read_u32_from(data, &mut pos, "block too small")? as usize;
    const MAX_ROWS: usize = 1 << 20;
    if row_count > MAX_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("row_count {row_count} exceeds MAX_ROWS {MAX_ROWS} (possible corruption)"),
        ));
    }
    if row_count == 0 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "row_count 0 is not a valid block"));
    }

    let keys = read_keys_from_slice(data, &mut pos, row_count)?;
    let deleted = read_deleted_from_slice(data, &mut pos, row_count)?;

    let mut columns: Vec<Option<ColumnBlock>> = Vec::with_capacity(num_columns);
    let mut tasks: Vec<(usize, ColumnParseTask)> = Vec::new();

    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            // 非投影列：跳帧不解压（列序用空占位保持，投影消费方按索引取列）
            let remaining = data.get(pos..).ok_or_else(|| eof("PAX column truncated"))?;
            let skipped = skip_column_block_from_slice(remaining)?;
            pos += skipped;
            columns.push(Some(ColumnBlock::empty()));
            continue;
        }
        if let Some((opened, consumed)) = open_column_chunk_if_secure(data.get(pos..).ok_or_else(|| eof("PAX column truncated"))?)? {
            let (col, _) = read_column_block_from_slice(&opened)?;
            pos += consumed;
            columns.push(Some(col));
            continue;
        }
        let col_start = pos;
        let data_count = read_u32_from(data, &mut pos, "PAX column data_count truncated")? as usize;
        let enc_tag = read_u32_from(data, &mut pos, "PAX column encoding truncated")?;

        // v4 帧（定宽/变长）：从帧首整体解析。plan37.2 实测（Q1 投影分相）
        // 否决了"入队 rayon 列级任务"方案：v4d 单帧 region 仅数十 KB，
        // 每块一次 join 的调度开销超过并行收益（5653ms 劣于串行 3985ms）。
        // 并行在调用方批级做（LazyChunkStream 批内多块 rayon），块内保持串行。
        // v5 FORBP 帧（plan38 S1）/ 字典帧（plan43 E3）同款整帧解析
        // （enc_tag=8/9 也走 read_column_block_from_slice 的统一分发）。
        if enc_tag == ENC_TAG_V4_FIXED
            || enc_tag == ENC_TAG_V4_VAR
            || enc_tag == ENC_TAG_V4_DICT
            || enc_tag == ENC_TAG_V5_FORBP
        {
            let remaining = data.get(col_start..).ok_or_else(|| eof("PAX column truncated"))?;
            let (col, consumed) = read_column_block_from_slice(remaining)?;
            pos = col_start + consumed;
            columns.push(Some(col));
            continue;
        }

        match enc_tag {
            4 => {
                let raw_size = read_u32_from(data, &mut pos, "PAX LZ4 raw size truncated")? as usize;
                let compressed_size =
                    read_u32_from(data, &mut pos, "PAX LZ4 size truncated")? as usize;
                require_len(data, pos, compressed_size, "PAX LZ4 payload truncated")?;
                let start = pos;
                pos += compressed_size;
                columns.push(None);
                tasks.push((
                    col_idx,
                    ColumnParseTask::Lz4 {
                        data_count,
                        raw_size,
                        start,
                        len: compressed_size,
                    },
                ));
            }
            5 => {
                let raw_size = read_u32_from(data, &mut pos, "PAX ZSTD raw size truncated")? as usize;
                let compressed_size =
                    read_u32_from(data, &mut pos, "PAX ZSTD size truncated")? as usize;
                require_len(data, pos, compressed_size, "PAX ZSTD payload truncated")?;
                let start = pos;
                pos += compressed_size;
                columns.push(None);
                tasks.push((
                    col_idx,
                    ColumnParseTask::Zstd {
                        data_count,
                        raw_size,
                        start,
                        len: compressed_size,
                    },
                ));
            }
            _ => {
                let col = parse_uncompressed_column_from_pos(data, data_count, &mut pos)?;
                columns.push(Some(col));
            }
        }
    }

    if !tasks.is_empty() {
        let results: io::Result<Vec<(usize, ColumnBlock)>> = tasks
            .par_iter()
            .map(|&(col_idx, task)| {
                let col = execute_column_task(data, task)
                    .map_err(|e| io::Error::new(e.kind(), format!("column {col_idx} decode failed: {e}")))?;
                Ok((col_idx, col))
            })
            .collect();

        for (col_idx, col) in results? {
            if let Some(slot) = columns.get_mut(col_idx) {
                *slot = Some(col);
            }
        }
    }

    // 所有 None 槽只可能来自上方 tasks 延迟回填，此处必已回填；保持 unwrap
    // 显式断言——flatten 会静默丢列，产出的畸形块（列数 < num_columns）
    // 会把解码 bug 掩盖成下游按列索引取列的数据错误
    let columns: Vec<ColumnBlock> = columns
        .into_iter()
        .map(|opt| opt.expect("column slot must be filled after task join"))
        .collect();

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

    // plan37 ④b：v4 定宽/变长帧（region 级压缩、值流无 tag——phys 变体号
    // 每列一次，null 用 validity 位图）
    if enc_tag == ENC_TAG_V4_FIXED {
        let col = read_v4_fixed_column(data, &mut pos, data_count)?;
        return Ok((col, pos));
    }
    if enc_tag == ENC_TAG_V4_VAR {
        let col = read_v4_var_column(data, &mut pos, data_count)?;
        return Ok((col, pos));
    }
    // plan43 E3：低 NDV 串列字典帧（码本 + u8 码流，体积判定写侧已过）
    if enc_tag == ENC_TAG_V4_DICT {
        let col = read_v4_dict_column(data, &mut pos, data_count)?;
        return Ok((col, pos));
    }
    // plan38 S1：FOR+bitpack 定宽帧（data region = [base][bit_width][packed]，
    // 解码 = 移位展开 + 加 base，无熵解码）
    if enc_tag == ENC_TAG_V5_FORBP {
        let col = read_v5_forbp_column(data, &mut pos, data_count)?;
        return Ok((col, pos));
    }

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

/// 跳过一列帧（不解压不解析）——投影懒解压的跳列路径。
///
/// 压缩列（enc_tag 4/5）读帧头后按 compressed_size 直接跳，零解压成本；
/// 非压缩列逐值跳过（生产数据集全压缩，此路径罕见——正确性优先不保速度）；
/// 安全列按外层加密帧长跳（与 `read_column_block_from_slice` 同款先 decrypt 检测）。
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
        4 | 5 => {
            let raw_size =
                read_u32_from(data, &mut pos, "PAX compressed raw size truncated")? as usize;
            const MAX_RAW_SIZE: usize = 1 << 28; // 256MB，与解压路径同界
            if raw_size > MAX_RAW_SIZE {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("PAX raw_size too large: {raw_size}"),
                ));
            }
            let compressed_size =
                read_u32_from(data, &mut pos, "PAX compressed size truncated")? as usize;
            require_len(data, pos, compressed_size, "PAX compressed payload truncated")?;
            pos += compressed_size;
        }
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
            // 非压缩列：逐值跳过值流 + null bitmap + zone map
            for _ in 0..data_count {
                let remaining = data.get(pos..).ok_or_else(|| eof("PAX value stream truncated"))?;
                let (_, consumed) = read_cv_from_slice(remaining)?;
                pos += consumed;
            }
            require_len(data, pos, data_count, "PAX null bitmap truncated")?;
            pos += data_count;
            require_len(data, pos, 1, "PAX zone map flag truncated")?;
            let has_zm = take_byte(data, &mut pos, "PAX zone map flag truncated")? != 0;
            if has_zm {
                let remaining = data.get(pos..).ok_or_else(|| eof("PAX zone map truncated"))?;
                let (_, c1) = read_cv_from_slice(remaining)?;
                pos += c1;
                let remaining = data.get(pos..).ok_or_else(|| eof("PAX zone map truncated"))?;
                let (_, c2) = read_cv_from_slice(remaining)?;
                pos += c2;
                require_len(data, pos, 16, "PAX zone map stats truncated")?;
                pos += 16;
            }
        }
    }
    Ok(pos)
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
    let compressed = take_slice(data, pos, compressed_size, "PAX LZ4 payload truncated")?;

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
    let compressed = take_slice(data, pos, compressed_size, "PAX ZSTD payload truncated")?;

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

// ========================================================================
// plan37 ④b：v4 定宽/变长帧读取（写侧 pax_io::try_build_v4_frame 对称）
// ========================================================================

/// 读一个 v4/v5 region：`[is_comp:u8][raw_len:u32][comp_len:u32][payload]`。
/// is_comp=1 → zstd 解压；is_comp=0 → 原样拷贝。长度不可信源，全程校验。
///
/// plan38 S4：zstd 走 thread_local 复用 DCtx（bulk::Decompressor）。旧
/// decode_all 每调用新建解码器上下文——region 是列×块粒度的小负载
/// （~1.4KB），TPC-H 扫描一次查询 ~7 万次调用，上下文分配税远超实际
/// 解压工作（zstd 官方文档明确要求复用 context）。
fn read_region(data: &[u8], pos: &mut usize, what: &str) -> io::Result<Vec<u8>> {
    const MAX_REGION: usize = 1 << 28; // 256MB，与老路径解压界同款
    // 头 9 字节先切出再从子切片读：take_* 会推进 pos，若边推进边读头字段
    // 会错位到 payload 区（2026-09-07 清扫重构回归，TPC-H 全查询 lazy 读失败）
    let header = take_slice(data, pos, 9, what)?; // is_comp + raw_len + comp_len
    let mut hpos = 0;
    let is_comp = take_byte(header, &mut hpos, what)?;
    let raw_len = read_u32_from(header, &mut hpos, what)? as usize;
    let comp_len = read_u32_from(header, &mut hpos, what)? as usize;
    if raw_len > MAX_REGION || comp_len > MAX_REGION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{what} region size too large: raw {raw_len} comp {comp_len}"),
        ));
    }
    if is_comp == 1 {
        let compressed = take_slice(data, pos, comp_len, what)?;
        let raw = with_zstd_decompressor(|dec| {
            dec.decompress(compressed, raw_len)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
        })?;
        if raw.len() != raw_len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{what} decompressed size mismatch: expected {raw_len}, got {}",
                    raw.len()
                ),
            ));
        }
        Ok(raw)
    } else {
        let raw = take_slice(data, pos, raw_len, what)?.to_vec();
        Ok(raw)
    }
}

/// validity 位图（bit=1 null）→ Vec<bool>（与老格式 null_bitmap true=null 同义）
fn bitmap_to_nulls(bitmap: &[u8], n: usize) -> Vec<bool> {
    (0..n)
        .map(|i| bitmap.get(i / 8).is_some_and(|b| (b >> (i % 8)) & 1 == 1))
        .collect()
}

/// 裸 LE 字节 → 定宽 TypedColumn（按 phys 变体号构造，schema scale 由上层
/// FieldType 穿透——与老路径 Decimal128 读回占位 scale=0 同语义）。
/// 复杂度来自 10+ 种物理变体的逐宽度构造分支。
#[allow(clippy::cognitive_complexity)]
fn fixed_raw_to_typed(phys: u8, width: u8, raw: &[u8], n: usize) -> io::Result<TypedColumn> {
    let expect = n
        .checked_mul(width as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "v4 width overflow"))?;
    if raw.len() != expect {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v4 data size mismatch: expected {expect}, got {}", raw.len()),
        ));
    }
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    match phys {
        PHYS_I64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(i64::from_le_bytes(c.try_into().map_err(|_| bad("v4 I64 chunk"))?));
            }
            Ok(TypedColumn::I64(std::sync::Arc::new(v)))
        }
        PHYS_F64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(f64::from_le_bytes(c.try_into().map_err(|_| bad("v4 F64 chunk"))?));
            }
            Ok(TypedColumn::F64(std::sync::Arc::new(v)))
        }
        PHYS_I32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(i32::from_le_bytes(c.try_into().map_err(|_| bad("v4 I32 chunk"))?));
            }
            Ok(TypedColumn::I32(std::sync::Arc::new(v)))
        }
        PHYS_U64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(u64::from_le_bytes(c.try_into().map_err(|_| bad("v4 U64 chunk"))?));
            }
            Ok(TypedColumn::U64(std::sync::Arc::new(v)))
        }
        PHYS_U32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(u32::from_le_bytes(c.try_into().map_err(|_| bad("v4 U32 chunk"))?));
            }
            Ok(TypedColumn::U32(v))
        }
        PHYS_DATE if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(i32::from_le_bytes(c.try_into().map_err(|_| bad("v4 Date chunk"))?));
            }
            Ok(TypedColumn::Date(std::sync::Arc::new(v)))
        }
        PHYS_TIME | PHYS_TIMESTAMP if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(i64::from_le_bytes(c.try_into().map_err(|_| bad("v4 Time chunk"))?));
            }
            if phys == PHYS_TIME {
                Ok(TypedColumn::Time(std::sync::Arc::new(v)))
            } else {
                Ok(TypedColumn::Timestamp(std::sync::Arc::new(v)))
            }
        }
        PHYS_BOOL if width == 1 => Ok(TypedColumn::Bool(std::sync::Arc::new(
            raw.iter().map(|b| *b != 0).collect(),
        ))),
        PHYS_DEC128 if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                v.push(i128::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 Decimal128 chunk"))?,
                ));
            }
            // scale 占位 0：schema 是 scale 权威来源（同老路径语义）
            Ok(TypedColumn::Decimal128(std::sync::Arc::new(v), 0))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v4 unknown phys {phys} width {width}"),
        )),
    }
}

/// 读 v4 定宽帧：[frame_len][phys][width][validity][data][zone_map]
fn read_v4_fixed_column(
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
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}

/// 读 v4 变长帧：[frame_len][phys][validity][offsets][bytes][zone_map]
fn read_v4_var_column(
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
        offsets.push(u32::from_le_bytes(
            c.try_into().map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "v4 offset"))?,
        ));
    }
    // 差分逆变换（写侧 typed_var_raw 对称）：首值原样，后续累加还原绝对偏移
    for i in 1..offsets.len() {
        offsets[i] = offsets[i].wrapping_add(offsets[i - 1]);
    }
    let vlb = pks_common::storage_backend::VarLenBuffer::from_raw(bytes_raw, offsets).ok_or_else(
        || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "v4 var offsets 不变量校验失败（possible corruption）",
            )
        },
    )?;

    let typed = match phys {
        PHYS_STR => TypedColumn::Str(std::sync::Arc::new(vlb)),
        PHYS_BYTES => TypedColumn::Bytes(vlb),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v4 var unknown phys {phys}"),
            ))
        }
    };
    let null_bitmap = bitmap_to_nulls(&validity, data_count);
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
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
fn read_v4_dict_column(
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
    let distinct = read_u32_from(&codebook_raw, &mut distinct_pos, "v4 dict codebook too short")?
        as usize;
    if distinct == 0 || distinct > 256 {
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
                ))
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
                ))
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
    let vlb = pks_common::storage_backend::VarLenBuffer::from_raw(bytes, offsets).ok_or_else(
        || {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "v4 dict offsets 不变量校验失败（possible corruption）",
            )
        },
    )?;

    let typed = match phys {
        PHYS_STR => TypedColumn::Str(std::sync::Arc::new(vlb)),
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v4 dict unknown phys {phys}"),
            ))
        }
    };
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}

/// 读 plan38 S1 FOR+bitpack 帧。帧体与 v4-fixed 同构：
/// `[phys][width][validity region][data region][zone_map]`，
/// data region 解压后 = `[base:width 字节][bit_width:u8][packed 码流]`。
///
/// 解码：第 i 值 = base + packed 的 bit [i*bw,(i+1)*bw)。bit_width=0（全同值）
/// 时 packed 为空，全部值 = base。null 位由 validity 位图管（与 v4 一致，
/// null 行的差值位无意义）。写侧保证 bit_width ≤ 56（见 try_forbp_raw），
/// 逐值 u64 车道移位读出——写读对称，无 unsafe。
/// 解码侧性能关键路径：位流批量解包 + 变宽还原，循环展开属于手工优化。
#[allow(clippy::cognitive_complexity)]
fn read_v5_forbp_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<ColumnBlock> {
    let frame_len = read_u32_from(data, pos, "PAX v5 frame_len truncated")? as usize;
    const MAX_FRAME: usize = 1 << 28;
    if !(2..=MAX_FRAME).contains(&frame_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v5 frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v5 frame truncated")?;
    let phys = data[*pos];
    let width = data[*pos + 1];
    *pos += 2;
    if width == 0 || width > 16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v5 width invalid: {width}"),
        ));
    }
    let validity = read_region(data, pos, "PAX v5 validity")?;
    let data_region = read_region(data, pos, "PAX v5 data")?;
    let zone_map = parse_zone_map_from_slice(data, pos)?;

    // data region：[base:width][bit_width:u8][packed]
    if data_region.len() < width as usize + 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PAX v5 data region too small (base+bit_width missing)",
        ));
    }
    let mut base_bytes = [0u8; 16];
    base_bytes[..width as usize].copy_from_slice(&data_region[..width as usize]);
    let base = u128::from_le_bytes(base_bytes);
    let bit_width = data_region[width as usize];
    if bit_width > 56 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v5 bit_width invalid: {bit_width}"),
        ));
    }
    let packed = &data_region[width as usize + 1..];
    let expect_bits = bit_width as usize * data_count;
    if packed.len() != expect_bits.div_ceil(8) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "PAX v5 packed size mismatch: expected {}, got {}",
                expect_bits.div_ceil(8),
                packed.len()
            ),
        ));
    }

    // 差值 → 绝对值（原宽域回绕：base 与 d 都 ≤ 2^(width*8)，加法回绕
    // mod 2^(width*8) 还原位模式——负数补码经域收缩后此路自然恢复）
    let width_mask: u128 = if width as usize * 8 >= 128 {
        u128::MAX
    } else {
        (1u128 << (width as u32 * 8)) - 1
    };

    // plan38 S3 融合解码：主流量纲（I64/I32/U64/U32/Date/Time/Timestamp/
    // Decimal128）单趟直出 TypedColumn——省去 u128 中转 Vec 与二趟逐值
    // 转换（TPC-H 扫描热路径）。回绕算术保证结果天然落在 width 域内
    // （与 generic 路径 fits() 校验语义等价）。
    //
    // plan38 S4 解包内核向量化（学 parquet bit_pack.rs 手法，Apache-2.0）：
    // 32 值一批，每批由 seq_macro 编译期展开为 32 个独立移位取数（无循环、
    // 无分支、无跨值依赖——LLVM 可自动 SSE/AVX 向量化）；bit_width 经跳转
    // 表分发到单态化实例。滚动累加器（acc >>= bw 串行依赖链，不可向量化）
    // 降级为 >32bit 宽列的回退。位流格式不变（连续小端位序、尾端补零），
    // 磁盘格式零迁移。
    let typed = {
        /// 编译期展开的 32 值批解包：第 i 值从第 i*BW/8 字节起移位取出。
        /// 车道读取尾端不足补零（写侧保证有效位不超 packed.len()*8）。
        #[inline]
        // 位解包内核：seq_macro 展开后 i 为字面常量（0、1、…），
        // 前两次展开产生 `0 * BW` / `1 * BW`，clippy 会误报 erasing_op/identity_op。
        // 复杂度来自逐 bit 手工移位（性能关键路径），不做拆分。
        #[allow(clippy::erasing_op, clippy::identity_op, clippy::cognitive_complexity)]
        fn unpack32_batch<const BW: usize>(packed: &[u8], out: &mut [u32; 32]) {
            if BW == 0 {
                *out = [0u32; 32];
                return;
            }
            debug_assert!((1..=32).contains(&BW));
            #[inline]
            fn lane(packed: &[u8], byte_off: usize) -> u32 {
                let avail = (packed.len() - byte_off).min(4);
                let mut w = [0u8; 4];
                w[..avail].copy_from_slice(&packed[byte_off..byte_off + avail]);
                u32::from_le_bytes(w)
            }
            seq_macro::seq!(i in 0..32 {
                let start_bit = i * BW;
                let start_byte = start_bit / 8;
                let shift = start_bit % 8;
                let v = lane(packed, start_byte);
                if shift + BW > 32 {
                    let hi = lane(packed, start_byte + 4);
                    let merged = ((v as u64) | ((hi as u64) << 32)) >> shift;
                    out[i] = (merged as u32) & ((1u64 << BW) - 1) as u32;
                } else {
                    out[i] = (v >> shift) & ((1u64 << BW) - 1) as u32;
                }
            });
        }

        /// 批量解包驱动：bw ∈ 1..=32 时 32 值批分发（跳转表 → 单态化内核），
        /// 尾批 scalar 兜底；sink 收到 (差值 u32 截断前的低 32 位, 行号)。
        /// 复杂度来自 seq_macro 展开的 32 路分发 + 尾批兜底。
        #[allow(clippy::cognitive_complexity)]
        #[inline]
        fn unpack_stream(packed: &[u8], bw: u32, n: usize, mut sink: impl FnMut(u64, usize)) {
            debug_assert!((1..=32).contains(&bw));
            let bwu = bw as usize;
            let full = n / 32;
            let mut batch = [0u32; 32];
            for b in 0..full {
                let byte_off = b * 32 * bwu / 8;
                // if 链（学 parquet：会被优化成跳转表）
                seq_macro::seq!(w in 1..=32 {
                    if w == bwu {
                        unpack32_batch::<w>(&packed[byte_off..], &mut batch);
                    }
                });
                for (j, &d) in batch.iter().enumerate() {
                    sink(d as u64, b * 32 + j);
                }
            }
            let tail = full * 32;
            if tail < n {
                let mask: u64 = (1u64 << bwu) - 1;
                for i in tail..n {
                    let bit_off = i * bwu;
                    let byte_off = bit_off / 8;
                    let shift = bit_off % 8;
                    let avail = (packed.len() - byte_off).min(8);
                    let mut w = [0u8; 8];
                    w[..avail].copy_from_slice(&packed[byte_off..byte_off + avail]);
                    sink(u64::from_le_bytes(w) >> shift & mask, i);
                }
            }
        }

        let n = data_count;
        let bw = bit_width as u32;
        // 快路径：批量解包 + 回绕加 base 单趟直出目标 Vec
        macro_rules! fused {
            ($wrap:ty, $wrapbase:expr, $mk:expr) => {{
                let base_typed = $wrapbase;
                let mut v = Vec::with_capacity(n);
                if bw == 0 {
                    v.resize(n, $mk(base_typed, 0));
                    v
                } else if bw <= 32 {
                    let mut push = |d: u64, _i: usize| v.push($mk(base_typed, d));
                    unpack_stream(packed, bw, n, &mut push);
                    v
                } else {
                    // 宽列（33..56）：滚动累加器回退（串行依赖链；罕见列型
                    // 不值得单态化 24 个宽内核）
                    let mut acc: u64 = 0;
                    let mut bits: u32 = 0;
                    let mut pos = 0usize;
                    for _ in 0..n {
                        while bits < bw {
                            let b = if pos < packed.len() {
                                let b = packed[pos];
                                pos += 1;
                                b
                            } else {
                                0
                            };
                            acc |= (b as u64) << bits;
                            bits += 8;
                        }
                        let d = acc & ((1u64 << bw) - 1);
                        acc >>= bw;
                        bits -= bw;
                        v.push($mk(base_typed, d));
                    }
                    v
                }
            }};
        }
        match (phys, width) {
            (PHYS_I64, 8) => Ok(TypedColumn::I64(std::sync::Arc::new(fused!(
                u64,
                base as u64,
                |b: u64, d: u64| b.wrapping_add(d) as i64
            )))),
            (PHYS_I32, 4) => Ok(TypedColumn::I32(std::sync::Arc::new(fused!(
                u32,
                base as u32,
                |b: u32, d: u64| b.wrapping_add(d as u32) as i32
            )))),
            (PHYS_U64, 8) => Ok(TypedColumn::U64(std::sync::Arc::new(fused!(
                u64,
                base as u64,
                |b: u64, d: u64| b.wrapping_add(d)
            )))),
            (PHYS_U32, 4) => Ok(TypedColumn::U32(fused!(
                u32,
                base as u32,
                |b: u32, d: u64| b.wrapping_add(d as u32)
            ))),
            (PHYS_DATE, 4) => Ok(TypedColumn::Date(std::sync::Arc::new(fused!(
                u32,
                base as u32,
                |b: u32, d: u64| b.wrapping_add(d as u32) as i32
            )))),
            (PHYS_TIME, 8) => Ok(TypedColumn::Time(std::sync::Arc::new(fused!(
                u64,
                base as u64,
                |b: u64, d: u64| b.wrapping_add(d) as i64
            )))),
            (PHYS_TIMESTAMP, 8) => Ok(TypedColumn::Timestamp(std::sync::Arc::new(
                fused!(u64, base as u64, |b: u64, d: u64| b.wrapping_add(d) as i64),
            ))),
            (PHYS_DEC128, 16) => {
                // fused! 的 u64 车道版：差值升 u128 回绕加 base（bit_width ≤ 56
                // 帧头校验，u64 车道完整覆盖）
                Ok(TypedColumn::Decimal128(
                    std::sync::Arc::new(fused!(
                        u128,
                        base,
                        |b: u128, d: u64| b.wrapping_add(u128::from(d)) as i128
                    )),
                    0,
                ))
            }
            _ => {
                // 罕见/未来 phys：保留 generic u128 路径（逐值窗口解包 + 二趟转换）
                let mut vals: Vec<u128> = Vec::with_capacity(data_count);
                if bit_width == 0 {
                    vals.resize(data_count, base);
                } else {
                    let bw = bit_width as usize;
                    let mask: u64 = (1u64 << bw) - 1;
                    for i in 0..data_count {
                        let bit_off = i * bw;
                        let byte_off = bit_off / 8;
                        let shift = bit_off % 8;
                        // 读 8 字节小端窗口（尾端最多越界 7 字节，补零——写侧保证
                        // 有效位不超过 packed.len()*8，越界字节本就不属于本值）
                        let mut window = [0u8; 8];
                        let avail = (packed.len() - byte_off).min(8);
                        window[..avail].copy_from_slice(&packed[byte_off..byte_off + avail]);
                        let d = (u64::from_le_bytes(window) >> shift) & mask;
                        vals.push(base.wrapping_add(d as u128) & width_mask);
                    }
                }
                forbp_vals_to_typed(phys, width, &vals, data_count)
            }
        }
    }?;
    let null_bitmap = bitmap_to_nulls(&validity, data_count);
    Ok(ColumnBlock {
        data: typed,
        pending: Vec::new(),
        null_bitmap,
        zone_map,
        encoding: Encoding::Plain,
        row_count: data_count,
    })
}

/// u128 绝对值流 → 原 TypedColumn（与 fixed_raw_to_typed 的 phys/width
/// 分发同构，但输入是解包后的值而非裸字节）。值域回宽校验：超出目标宽度
/// 的位必须为零（写侧不可能产生，损坏文件显式报错不静默截断）。
/// u128 绝对值流 → 原 TypedColumn（与 fixed_raw_to_typed 的 phys/width
/// 分发同构，但输入是解包后的值而非裸字节）。值域回宽校验：超出目标宽度
/// 的位必须为零（写侧不可能产生，损坏文件显式报错不静默截断）。
/// 复杂度来自 10+ 种物理变体的逐宽度构造分支。
#[allow(clippy::cognitive_complexity)]
fn forbp_vals_to_typed(
    phys: u8,
    width: u8,
    vals: &[u128],
    n: usize,
) -> io::Result<crate::columnar_store::types::TypedColumn> {
    use crate::columnar_store::types::TypedColumn;
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    let fits = |v: u128, w: u8| (v >> (w as u32 * 8)) == 0;

    match phys {
        PHYS_I64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 8) {
                    return Err(bad("v5 I64 value exceeds width"));
                }
                v.push(x as i64);
            }
            Ok(TypedColumn::I64(std::sync::Arc::new(v)))
        }
        PHYS_I32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 4) {
                    return Err(bad("v5 I32 value exceeds width"));
                }
                v.push(x as i32);
            }
            Ok(TypedColumn::I32(std::sync::Arc::new(v)))
        }
        PHYS_U64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 8) {
                    return Err(bad("v5 U64 value exceeds width"));
                }
                v.push(x as u64);
            }
            Ok(TypedColumn::U64(std::sync::Arc::new(v)))
        }
        PHYS_U32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 4) {
                    return Err(bad("v5 U32 value exceeds width"));
                }
                v.push(x as u32);
            }
            Ok(TypedColumn::U32(v))
        }
        PHYS_DATE if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 4) {
                    return Err(bad("v5 Date value exceeds width"));
                }
                v.push(x as i32);
            }
            Ok(TypedColumn::Date(std::sync::Arc::new(v)))
        }
        PHYS_TIME | PHYS_TIMESTAMP if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                if !fits(x, 8) {
                    return Err(bad("v5 Time value exceeds width"));
                }
                v.push(x as i64);
            }
            if phys == PHYS_TIME {
                Ok(TypedColumn::Time(std::sync::Arc::new(v)))
            } else {
                Ok(TypedColumn::Timestamp(std::sync::Arc::new(v)))
            }
        }
        PHYS_DEC128 if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for &x in vals {
                v.push(x as i128);
            }
            // scale 占位 0：schema 是 scale 权威来源（与 v4 fixed 同语义）
            Ok(TypedColumn::Decimal128(std::sync::Arc::new(v), 0))
        }
        _ => Err(bad(&format!("v5 unknown phys {phys} width {width}"))),
    }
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

// ═══ R1（plan41-coverage-closure）：read_cv_from_slice 六变体往返 + 截断矩阵 +
// 未知 tag 容错（zone_map/统计节共用的值级解码器） ═══
#[cfg(test)]
mod pax_io_column_r1_tests {
    use super::*;
    use crate::pax_backend::utils::pax_io::write_cv_to_vec;

    fn enc(cv: &ColumnValue) -> Vec<u8> {
        let mut buf = Vec::new();
        write_cv_to_vec(&mut buf, cv);
        buf
    }

    #[test]
    fn cv_roundtrip_six_variants() {
        for cv in [
            ColumnValue::Null,
            ColumnValue::I64(-12345),
            ColumnValue::I64(i64::MIN),
            ColumnValue::F64(2.718281828),
            ColumnValue::Str("数据库 pks".into()),
            ColumnValue::Str(String::new()),
            ColumnValue::Bool(true),
            ColumnValue::Bool(false),
        ] {
            let (back, consumed) = read_cv_from_slice(&enc(&cv)).expect("解码");
            assert_eq!(consumed, enc(&cv).len(), "消费字节 = 编码长度");
            assert_eq!(back, cv, "往返闭合");
        }
    }

    #[test]
    fn cv_decimal128_scale_zero_placeholder() {
        // 盘格式只存 16B 裸 i128（scale 权威在 schema）——读回 scale=0 占位
        let (back, consumed) = read_cv_from_slice(&enc(&ColumnValue::Decimal128(-42, 4))).unwrap();
        assert_eq!(consumed, 17);
        assert_eq!(back, ColumnValue::Decimal128(-42, 0), "scale 占位 0（语义锚：scan/Arrow 层穿透真实 scale）");
    }

    #[test]
    fn cv_consumed_sizes_exact() {
        // 各变体帧长：Null=1 / I64=9 / F64=9 / Bool=2 / Str=5+len / Dec=17
        assert_eq!(read_cv_from_slice(&enc(&ColumnValue::Null)).unwrap().1, 1);
        assert_eq!(read_cv_from_slice(&enc(&ColumnValue::I64(1))).unwrap().1, 9);
        assert_eq!(read_cv_from_slice(&enc(&ColumnValue::F64(1.0))).unwrap().1, 9);
        assert_eq!(read_cv_from_slice(&enc(&ColumnValue::Bool(true))).unwrap().1, 2);
        assert_eq!(read_cv_from_slice(&enc(&ColumnValue::Str("abc".into()))).unwrap().1, 8);
    }

    #[test]
    fn cv_truncation_errors_not_panics() {
        // 逐级截断六变体：绝不 panic（截断 → Err）
        for cv in [
            ColumnValue::I64(7),
            ColumnValue::F64(7.0),
            ColumnValue::Str("hello".into()),
            ColumnValue::Bool(true),
            ColumnValue::Decimal128(7, 0),
        ] {
            let full = enc(&cv);
            for cut in 0..full.len() {
                let r = read_cv_from_slice(&full[..cut]);
                assert!(r.is_err(), "{cv:?} cut={cut} 应 Err（截断）");
            }
        }
        assert!(read_cv_from_slice(&[]).is_err());
    }

    #[test]
    fn cv_unknown_tag_tolerated_as_null() {
        // 未知 tag → Null 容错（前向兼容：老 reader 读新格式的安全网）
        let (back, consumed) = read_cv_from_slice(&[0xFE, 0xFF]).unwrap();
        assert_eq!(back, ColumnValue::Null);
        assert_eq!(consumed, 1, "只消费 tag 字节");
    }

    #[test]
    fn cv_invalid_utf8_string_err() {
        let mut buf = vec![CV_STRING];
        buf.extend_from_slice(&3u32.to_le_bytes());
        buf.extend_from_slice(&[0xFF, 0xFE, 0xFD]); // 非 UTF-8
        assert!(read_cv_from_slice(&buf).is_err(), "非法 UTF-8 拒");
    }

    #[test]
    fn read_block_roundtrip_via_parallel_reader() {
        // 单列 3 行块经 v3 帧编码 → 并行读回（读路径主入口闭环）
        let mut block = crate::pax_backend::pax_blocks::PaxBlock::new(1);
        block.row_count = 3;
        block.keys = vec![1, 2, 3];
        block.deleted = vec![false; 3];
        let mut col = crate::columnar_store::ColumnBlock::new();
        for v in [10i64, 20, 30] {
            col.push(crate::columnar_store::ColumnValue::I64(v));
        }
        col.finalize();
        col.compute_zone_map();
        block.columns[0] = col;
        let mut data: Vec<u8> = Vec::new();
        crate::pax_backend::utils::pax_io::write_pax_block_with(
            &mut data,
            &block,
            crate::pax_backend::utils::pax_io::CompressionAlgo::None,
        )
        .expect("块编码");
        // v3 帧 [crc32:u32][payload]——并行读器吃裸 payload，跳过 4B CRC 头
        let (back, consumed) = read_pax_block_parallel(&data[4..], 1, None).expect("并行读");
        assert_eq!(back.row_count, 3);
        assert_eq!(back.keys, vec![1, 2, 3]);
        assert_eq!(consumed, data.len() - 4, "消费 payload 全部字节");
        // 投影空集：0 列但行数保持
        let (proj, _) = read_pax_block_parallel(&data[4..], 1, Some(&[])).expect("投影读");
        assert_eq!(proj.row_count, 3);
    }

    #[test]
    fn read_block_corrupt_row_count_rejected() {
        // row_count 超 MAX_ROWS（1<<20）→ InvalidData 拒（损坏防护）
        let mut bad = vec![0u8; 8];
        bad[0..4].copy_from_slice(&((1u32 << 20) + 1).to_le_bytes());
        let r = read_pax_block_parallel(&bad, 1, None);
        assert!(r.is_err());
        // row_count 0 → InvalidData
        let mut zero = vec![0u8; 8];
        zero[0..4].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_pax_block_parallel(&zero, 1, None).is_err());
    }
}

// ========================================================================
// 第十一批洼地清偿：v4/v5 帧读写矩阵的 lib 内嵌面
//
// llvm-cov --lib 口径只跑 lib 测试——tests/ 集成面的 v4 矩阵与 v5 forbp
// 用例不进测量，read_v4_*/read_v5_forbp_column/forbp_vals_to_typed 在
// lib 口径下整片未覆盖。本模块把同构矩阵内嵌进 lib：写侧
// write_pax_block_with 产帧 → 读侧分发逐臂消费，另加帧头损坏守卫与
// forbp_vals_to_typed 直调（Ok 臂经 reader 不可达——fused 快路径吃掉
// 全部合法 (phys,width) 组合，泛型兜底只剩 Err 契约，直调钉死）。
// ========================================================================
#[cfg(test)]
mod v4v5_lib_matrix_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
    use crate::pax_backend::utils::{write_pax_block_with, CompressionAlgo};
    use crate::pax_backend::PaxBlock;
    use std::sync::Arc;

    fn fixed_col(data: TypedColumn, n: usize) -> ColumnBlock {
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap: vec![false; n],
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: n,
        }
    }

    fn block_with(col: ColumnBlock, n: usize) -> Vec<u8> {
        let block = PaxBlock {
            keys: (1..=n as i64).collect(),
            columns: vec![col],
            deleted: vec![false; n],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut buf = Vec::new();
        write_pax_block_with(&mut buf, &block, CompressionAlgo::None).expect("write block");
        buf
    }

    /// v3 块 = [crc:4][row_count:4][keys:8n][deleted:n][col_frame]
    fn col_frame(buf: &[u8], n: usize) -> &[u8] {
        &buf[8 + 9 * n..]
    }

    fn enc_tag_of(buf: &[u8], n: usize) -> u32 {
        let frame = col_frame(buf, n);
        u32::from_le_bytes(frame[4..8].try_into().unwrap())
    }

    fn roundtrip_fixed(data: TypedColumn, n: usize) -> ColumnBlock {
        let buf = block_with(fixed_col(data, n), n);
        let (col, _) = read_column_block_from_slice(col_frame(&buf, n)).expect("read back");
        col
    }

    /// v4-fixed 六 PHYS 变体（lib 口径）：U64/U32/Date/Time/Bool/Dec128。
    #[test]
    fn r22_v4_fixed_phys_variants_roundtrip() {
        let u64s: Vec<u64> = (0..16).map(|i| (i as u64) << 56 | 0xFF).collect();
        match roundtrip_fixed(TypedColumn::U64(Arc::new(u64s.clone())), 16).data {
            TypedColumn::U64(v) => assert_eq!(v.as_ref(), &u64s),
            other => panic!("U64 读回变体错: {other:?}"),
        }
        let u32s: Vec<u32> = (0..16).map(|i| 0xF000_0000 + i as u32).collect();
        match roundtrip_fixed(TypedColumn::U32(u32s.clone()), 16).data {
            TypedColumn::U32(v) => assert_eq!(v.as_ref() as &[_], &u32s as &[_]),
            other => panic!("U32 读回变体错: {other:?}"),
        }
        let dates: Vec<i32> = (0..16).map(|i| 19_000 + i * 7 - 3).collect();
        match roundtrip_fixed(TypedColumn::Date(Arc::new(dates.clone())), 16).data {
            TypedColumn::Date(v) => assert_eq!(v.as_ref(), &dates),
            other => panic!("Date 读回变体错: {other:?}"),
        }
        let times: Vec<i64> = (0..16).map(|i| 86_399_000_000i64 + i).collect();
        match roundtrip_fixed(TypedColumn::Time(Arc::new(times.clone())), 16).data {
            TypedColumn::Time(v) => assert_eq!(v.as_ref(), &times),
            other => panic!("Time 读回变体错: {other:?}"),
        }
        let bools: Vec<bool> = (0..16).map(|i| i % 3 == 0).collect();
        match roundtrip_fixed(TypedColumn::Bool(Arc::new(bools.clone())), 16).data {
            TypedColumn::Bool(v) => assert_eq!(v.as_ref(), &bools),
            other => panic!("Bool 读回变体错: {other:?}"),
        }
        let decs: Vec<i128> = (0..16).map(|i| (i as i128) * 1_000_000_000_000 - 7).collect();
        match roundtrip_fixed(TypedColumn::Decimal128(Arc::new(decs.clone()), 0), 16).data {
            TypedColumn::Decimal128(v, _) => assert_eq!(v.as_ref(), &decs),
            other => panic!("Dec128 读回变体错: {other:?}"),
        }
    }

    /// v4-var：Str 原文 + Bytes hex 语义（变长 offsets 差分解码臂）。
    #[test]
    fn r22_v4_var_str_bytes_roundtrip() {
        let strs: Vec<String> = vec![
            "alpha".into(),
            String::new(),
            "a much longer straw of text for the var region".into(),
            "δ".into(),
        ];
        let col = ColumnBlock::from_values(strs.iter().cloned().map(ColumnValue::Str).collect());
        let buf = block_with(col, 4);
        let (rb, _) = read_column_block_from_slice(col_frame(&buf, 4)).expect("read str");
        for (i, want) in strs.iter().enumerate() {
            assert_eq!(rb.get(i), Some(ColumnValue::Str(want.clone())), "row {i}");
        }

        let vals: Vec<Vec<u8>> = vec![vec![1], vec![2, 2, 2], vec![], vec![4; 40]];
        let col = ColumnBlock::from_values(
            vals.iter().cloned().map(ColumnValue::Bytes).collect(),
        );
        let buf = block_with(col, 4);
        let (rb, _) = read_column_block_from_slice(col_frame(&buf, 4)).expect("read bytes");
        match rb.data {
            TypedColumn::Bytes(vlb) => {
                for (i, want) in vals.iter().enumerate() {
                    assert_eq!(vlb.get_str(i).unwrap_or("?").as_bytes(), want.as_slice());
                }
            }
            other => panic!("Bytes 读回变体错: {other:?}"),
        }
    }

    /// v4-dict：低 NDV 长串（码本体积优势）→ 码本+码流臂。
    #[test]
    fn r22_v4_dict_low_ndv_roundtrip() {
        let long_a = "alpha_dict_candidate_with_padding__A".repeat(2);
        let long_b = "beta_dict_candidate_with_padding___B".repeat(2);
        let vals: Vec<ColumnValue> = (0..128)
            .map(|i| {
                if i % 2 == 0 {
                    ColumnValue::Str(long_a.clone())
                } else {
                    ColumnValue::Str(long_b.clone())
                }
            })
            .collect();
        let col = ColumnBlock::from_values(vals);
        let buf = block_with(col, 128);
        let tag = enc_tag_of(&buf, 128);
        let (rb, _) = read_column_block_from_slice(col_frame(&buf, 128)).expect("read dict");
        for i in 0..128 {
            let want = if i % 2 == 0 { &long_a } else { &long_b };
            assert_eq!(rb.get(i), Some(ColumnValue::Str(want.clone())), "row {i}");
        }
        assert!(
            tag == ENC_TAG_V4_DICT || tag == ENC_TAG_V4_VAR,
            "低 NDV 串列应落 dict（或保守 var），实际 enc_tag={tag}"
        );
    }

    /// skip O(1) 跳帧：v4-fixed 与 v5-forbp 帧均消费恰好整帧。
    #[test]
    fn r22_skip_v4_and_v5_frames_o1() {
        let decs: Vec<i128> = (0..16).map(|i| i as i128 * 99).collect();
        let buf = block_with(fixed_col(TypedColumn::Decimal128(Arc::new(decs), 0), 16), 16);
        let frame = col_frame(&buf, 16);
        assert_eq!(
            skip_column_block_from_slice(frame).expect("v4 skip"),
            frame.len()
        );

        let i64s: Vec<i64> = (0..40).map(|i| i as i64 * 3).collect();
        let buf = block_with(fixed_col(TypedColumn::I64(Arc::new(i64s)), 40), 40);
        let frame = col_frame(&buf, 40);
        assert_eq!(enc_tag_of(&buf, 40), ENC_TAG_V5_FORBP, "窄域 I64 应落 forbp");
        assert_eq!(
            skip_column_block_from_slice(frame).expect("v5 skip"),
            frame.len()
        );
    }

    /// region 压缩臂：256×8B 数据 region ≥1024B 阈值 → is_comp=1 zstd 往返。
    /// 值取最大跨度（0/i64::MAX 交错）——FOR 位宽 63>56 回落 v4-fixed。
    #[test]
    fn r22_zstd_region_roundtrip() {
        let i64s: Vec<i64> = (0..256)
            .map(|i| if i % 2 == 0 { 0 } else { i64::MAX })
            .collect();
        let buf = block_with(fixed_col(TypedColumn::I64(Arc::new(i64s.clone())), 256), 256);
        assert_eq!(enc_tag_of(&buf, 256), ENC_TAG_V4_FIXED, "宽值域回落 v4-fixed");
        let (col, _) = read_column_block_from_slice(col_frame(&buf, 256)).expect("read zstd");
        match col.data {
            TypedColumn::I64(v) => assert_eq!(v.as_ref(), &i64s, "zstd region 解压往返"),
            other => panic!("I64 读回变体错: {other:?}"),
        }
    }

    /// v5-forbp 全 fused 车道：逐 PHYS 窄域往返 + bw=0 + 宽列滚动累加器 + null 行。
    #[test]
    fn r22_v5_forbp_fused_lanes_roundtrip() {
        // I64 批解包（n=40 > 32：整批 + 尾批 scalar 兜底）
        let v: Vec<i64> = (0..40).collect();
        match roundtrip_fixed(TypedColumn::I64(Arc::new(v.clone())), 40).data {
            TypedColumn::I64(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp I64 读回错: {other:?}"),
        }
        // bw=0（全同值）臂
        let v: Vec<i64> = vec![42; 40];
        match roundtrip_fixed(TypedColumn::I64(Arc::new(v.clone())), 40).data {
            TypedColumn::I64(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp bw=0 读回错: {other:?}"),
        }
        // 滚动累加器臂（bw=41，>32bit 宽列）
        let v: Vec<u64> = (0..20)
            .map(|i| if i % 2 == 0 { 0 } else { 1u64 << 40 })
            .collect();
        match roundtrip_fixed(TypedColumn::U64(Arc::new(v.clone())), 20).data {
            TypedColumn::U64(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp 宽列读回错: {other:?}"),
        }
        // 跨零有符号 I32（补码位模式经 mod 2^width 还原）
        let v: Vec<i32> = (-50..=49).collect();
        match roundtrip_fixed(TypedColumn::I32(Arc::new(v.clone())), 100).data {
            TypedColumn::I32(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp I32 读回错: {other:?}"),
        }
        // U32 / Date / Time / Timestamp / Dec128 车道
        let v: Vec<u32> = (0..70).map(|i| i * 11).collect();
        match roundtrip_fixed(TypedColumn::U32(v.clone()), 70).data {
            TypedColumn::U32(got) => assert_eq!(got.as_ref() as &[_], &v as &[_]),
            other => panic!("forbp U32 读回错: {other:?}"),
        }
        let v: Vec<i32> = (19_000..19_070).collect();
        match roundtrip_fixed(TypedColumn::Date(Arc::new(v.clone())), 70).data {
            TypedColumn::Date(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp Date 读回错: {other:?}"),
        }
        let v: Vec<i64> = (86_399_000_000i64..86_399_000_070).collect();
        match roundtrip_fixed(TypedColumn::Time(Arc::new(v.clone())), 70).data {
            TypedColumn::Time(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp Time 读回错: {other:?}"),
        }
        let v: Vec<i64> = (1_700_000_000_000i64..1_700_000_000_070).collect();
        match roundtrip_fixed(TypedColumn::Timestamp(Arc::new(v.clone())), 70).data {
            TypedColumn::Timestamp(got) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp Timestamp 读回错: {other:?}"),
        }
        let v: Vec<i128> = (0..70).map(|i| i as i128 * 1000).collect();
        match roundtrip_fixed(TypedColumn::Decimal128(Arc::new(v.clone()), 0), 70).data {
            TypedColumn::Decimal128(got, _) => assert_eq!(got.as_ref(), &v),
            other => panic!("forbp Dec128 读回错: {other:?}"),
        }
    }

    /// v5 forbp null 行：validity 位图管 null（差值位无意义），读回逐行对位。
    #[test]
    fn r22_v5_forbp_null_rows_roundtrip() {
        let n = 24usize;
        let mut col = fixed_col(
            TypedColumn::I64(Arc::new((0..n as i64).collect())),
            n,
        );
        col.null_bitmap = (0..n).map(|i| i % 5 == 0).collect();
        let buf = block_with(col, n);
        assert_eq!(enc_tag_of(&buf, n), ENC_TAG_V5_FORBP);
        let (rb, _) = read_column_block_from_slice(col_frame(&buf, n)).expect("read nulls");
        assert_eq!(rb.null_bitmap, (0..n).map(|i| i % 5 == 0).collect::<Vec<_>>());
        for i in 0..n {
            if i % 5 != 0 {
                assert_eq!(rb.get(i), Some(ColumnValue::I64(i as i64)), "row {i}");
            }
        }
    }

    /// 手拼 v5 帧的损坏守卫：frame_len/width/bit_width/packed 尺寸/数据区过小
    /// 逐臂确定性报错；罕见 phys 走泛型 u128 解包臂后落 unknown-phys Err。
    #[test]
    fn r22_v5_frame_guards() {
        fn region_bytes(payload: &[u8]) -> Vec<u8> {
            let mut r = Vec::with_capacity(payload.len() + 9);
            r.push(0u8);
            r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            r.extend_from_slice(payload);
            r
        }
        fn v5_frame(n: u32, phys: u8, width: u8, validity: &[u8], data: &[u8]) -> Vec<u8> {
            let mut body = Vec::new();
            body.push(phys);
            body.push(width);
            body.extend_from_slice(&region_bytes(validity));
            body.extend_from_slice(&region_bytes(data));
            body.push(0u8); // zone_map flag = 无
            let mut f = Vec::new();
            f.extend_from_slice(&n.to_le_bytes());
            f.extend_from_slice(&ENC_TAG_V5_FORBP.to_le_bytes());
            f.extend_from_slice(&(body.len() as u32).to_le_bytes());
            f.extend_from_slice(&body);
            f
        }
        let valid = |phys: u8, width: u8, n: u32, bw: u8, packed: &[u8]| {
            let validity = vec![0u8; ((n as usize) + 7) / 8];
            let mut data = vec![0u8; width as usize];
            if width > 0 {
                data[0] = 7;
            }
            data.push(bw);
            data.extend_from_slice(packed);
            v5_frame(n, phys, width, &validity, &data)
        };

        // frame_len 非法（<2）
        let mut f = valid(PHYS_I64, 8, 4, 8, &[0, 0, 0, 0]);
        f[8..12].copy_from_slice(&1u32.to_le_bytes());
        assert!(read_column_block_from_slice(&f).is_err(), "frame_len=1 应拒");
        // width 非法（0 / >16）
        assert!(read_column_block_from_slice(&valid(PHYS_I64, 0, 4, 8, &[0; 4])).is_err());
        assert!(read_column_block_from_slice(&valid(PHYS_I64, 17, 4, 8, &[0; 4])).is_err());
        // bit_width >56
        assert!(read_column_block_from_slice(&valid(PHYS_I64, 8, 1, 57, &[0; 8])).is_err());
        // packed 尺寸不匹配（bw=8 n=4 需 4B，给 1B）
        assert!(read_column_block_from_slice(&valid(PHYS_I64, 8, 4, 8, &[0])).is_err());
        // data region 过小（base+bit_width 缺失）
        let validity = vec![0u8; 1];
        let f = v5_frame(4, PHYS_I64, 8, &validity, &[]);
        assert!(read_column_block_from_slice(&f).is_err());
        // 罕见 phys（PHYS_BOOL）→ 泛型 u128 解包臂 → forbp_vals_to_typed unknown-phys Err
        let f = valid(PHYS_BOOL, 1, 8, 1, &[0b1010_1010]);
        let err = match read_column_block_from_slice(&f) {
            Err(e) => e,
            Ok(_) => panic!("罕见 phys 应 Err"),
        };
        assert!(
            err.to_string().contains("unknown phys"),
            "应报 unknown phys，实际: {err}"
        );
    }

    /// forbp_vals_to_typed 直调：Ok 臂经 reader 不可达（fused 快路径吃掉全部
    /// 合法组合），此处钉死值域回宽校验与变体构造契约。
    #[test]
    fn r22_forbp_vals_to_typed_direct() {
        let fits_err = |phys: u8, width: u8, vals: Vec<u128>| {
            let r = forbp_vals_to_typed(phys, width, &vals, vals.len());
            assert!(r.is_err(), "phys={phys} width={width} 越宽应 Err");
        };
        let ok = |phys: u8, width: u8, vals: Vec<u128>| {
            forbp_vals_to_typed(phys, width, &vals, vals.len()).expect("合法值应 Ok")
        };

        // 越宽校验（逐类型钉错误消息语义）
        fits_err(PHYS_I64, 8, vec![1u128 << 64]);
        fits_err(PHYS_I32, 4, vec![1u128 << 32]);
        fits_err(PHYS_U64, 8, vec![1u128 << 64]);
        fits_err(PHYS_U32, 4, vec![1u128 << 32]);
        fits_err(PHYS_DATE, 4, vec![1u128 << 32]);
        fits_err(PHYS_TIME, 8, vec![1u128 << 64]);
        fits_err(PHYS_TIMESTAMP, 8, vec![1u128 << 64]);

        // 逐变体构造臂
        assert!(matches!(ok(PHYS_I64, 8, vec![1, 2]), TypedColumn::I64(_)));
        assert!(matches!(ok(PHYS_I32, 4, vec![1, 2]), TypedColumn::I32(_)));
        assert!(matches!(ok(PHYS_U64, 8, vec![1, 2]), TypedColumn::U64(_)));
        assert!(matches!(ok(PHYS_U32, 4, vec![1, 2]), TypedColumn::U32(_)));
        assert!(matches!(ok(PHYS_DATE, 4, vec![1, 2]), TypedColumn::Date(_)));
        assert!(matches!(ok(PHYS_TIME, 8, vec![1, 2]), TypedColumn::Time(_)));
        assert!(
            matches!(ok(PHYS_TIMESTAMP, 8, vec![1, 2]), TypedColumn::Timestamp(_)),
            "Time|Timestamp 分支的 Timestamp 侧"
        );
        assert!(matches!(
            ok(PHYS_DEC128, 16, vec![1, 2]),
            TypedColumn::Decimal128(_, 0)
        ));
        // 未知 phys/width 组合
        let r = forbp_vals_to_typed(99, 8, &[1], 1);
        assert!(r.is_err());
        let r = forbp_vals_to_typed(PHYS_I64, 2, &[1], 1);
        assert!(r.is_err());
    }

    /// v4-fixed 帧守卫：data region 尺寸失配（551-554）+ 罕见 phys `_`（624-627）。
    #[test]
    fn r23_v4_frame_guards() {
        fn region_bytes(payload: &[u8]) -> Vec<u8> {
            let mut r = Vec::with_capacity(payload.len() + 9);
            r.push(0u8);
            r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            r.extend_from_slice(payload);
            r
        }
        fn v4_fixed_frame(n: u32, phys: u8, width: u8, validity: &[u8], data: &[u8]) -> Vec<u8> {
            let mut body = Vec::new();
            body.push(phys);
            body.push(width);
            body.extend_from_slice(&region_bytes(validity));
            body.extend_from_slice(&region_bytes(data));
            body.push(0u8); // zone_map flag = 无
            let mut f = Vec::new();
            f.extend_from_slice(&n.to_le_bytes());
            f.extend_from_slice(&ENC_TAG_V4_FIXED.to_le_bytes());
            f.extend_from_slice(&(body.len() as u32).to_le_bytes());
            f.extend_from_slice(&body);
            f
        }
        // 尺寸失配：n=4 宽 8 只给 8B（期望 32B）
        let f = v4_fixed_frame(4, PHYS_I64, 8, &[0], &vec![0u8; 8]);
        let err = match read_column_block_from_slice(&f) {
            Err(e) => e,
            Ok(_) => panic!("尺寸失配应 Err"),
        };
        assert!(err.to_string().contains("size mismatch"), "实际: {err}");
        // 罕见 phys（BOOL+width 2）→ `_` unknown-phys
        let f = v4_fixed_frame(2, PHYS_BOOL, 2, &[0], &vec![0u8; 4]);
        let err = match read_column_block_from_slice(&f) {
            Err(e) => e,
            Ok(_) => panic!("罕见 phys 应 Err"),
        };
        assert!(err.to_string().contains("unknown phys"), "实际: {err}");
    }
}
