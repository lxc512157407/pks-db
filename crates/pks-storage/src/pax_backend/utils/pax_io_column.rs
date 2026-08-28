//! PAX 持久化：列级读取与反序列化

use super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_FIXED,
    ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE, PHYS_DEC128, PHYS_F64,
    PHYS_I32, PHYS_I64, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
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
    Uncompressed { start: usize, len: usize, data_count: usize },
    Zstd { start: usize, len: usize, data_count: usize, raw_size: usize },
    Lz4 { start: usize, len: usize, data_count: usize, raw_size: usize },
}

fn execute_column_task(data: &[u8], task: ColumnParseTask) -> io::Result<ColumnBlock> {
    match task {
        ColumnParseTask::Uncompressed { start, len, data_count } => {
            parse_uncompressed_column_from_pos(&data[start..start + len], data_count, &mut 0)
        }
        ColumnParseTask::Zstd { start, len, data_count, raw_size } => {
            let compressed = &data[start..start + len];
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
            let compressed = &data[start..start + len];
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
    if data.len() < 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "block too small"));
    }
    let mut pos = 0;
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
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
    pos += 4;

    let keys = read_keys_from_slice(data, &mut pos, row_count)?;
    let deleted = read_deleted_from_slice(data, &mut pos, row_count)?;

    let mut columns: Vec<Option<ColumnBlock>> = Vec::with_capacity(num_columns);
    let mut tasks: Vec<(usize, ColumnParseTask)> = Vec::new();

    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            // 非投影列：跳帧不解压（列序用空占位保持，投影消费方按索引取列）
            let skipped = skip_column_block_from_slice(&data[pos..])?;
            pos += skipped;
            columns.push(Some(ColumnBlock::empty()));
            continue;
        }
        if let Some((opened, consumed)) = open_column_chunk_if_secure(&data[pos..])? {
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
        // v5 FORBP 帧（plan38 S1）同款整帧解析（enc_tag=8 也走
        // read_column_block_from_slice 的统一分发）。
        if enc_tag == ENC_TAG_V4_FIXED || enc_tag == ENC_TAG_V4_VAR || enc_tag == ENC_TAG_V5_FORBP {
            let (col, consumed) = read_column_block_from_slice(&data[col_start..])?;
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
            columns[col_idx] = Some(col);
        }
    }

    let columns: Vec<ColumnBlock> = columns.into_iter().map(|opt| opt.unwrap()).collect();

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
        ENC_TAG_V4_FIXED | ENC_TAG_V4_VAR | ENC_TAG_V5_FORBP => {
            // v4/v5 帧自带 frame_len，O(1) 跳过（不解 region、不读 zone_map）
            let frame_len =
                read_u32_from(data, &mut pos, "PAX v4 frame_len truncated")? as usize;
            const MAX_FRAME: usize = 1 << 28;
            if frame_len > MAX_FRAME || frame_len < 1 {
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
                let (_, consumed) = read_cv_from_slice(&data[pos..])?;
                pos += consumed;
            }
            require_len(data, pos, data_count, "PAX null bitmap truncated")?;
            pos += data_count;
            require_len(data, pos, 1, "PAX zone map flag truncated")?;
            let has_zm = data[pos] != 0;
            pos += 1;
            if has_zm {
                let (_, c1) = read_cv_from_slice(&data[pos..])?;
                pos += c1;
                let (_, c2) = read_cv_from_slice(&data[pos..])?;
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

// ========================================================================
// plan37 ④b：v4 定宽/变长帧读取（写侧 pax_io::try_build_v4_frame 对称）
// ========================================================================

/// 读一个 v4 region：`[is_comp:u8][raw_len:u32][comp_len:u32][payload]`。
/// is_comp=1 → zstd 解压；is_comp=0 → 原样拷贝。长度不可信源，全程校验。
fn read_region(data: &[u8], pos: &mut usize, what: &str) -> io::Result<Vec<u8>> {
    const MAX_REGION: usize = 1 << 28; // 256MB，与老路径解压界同款
    require_len(data, *pos, 9, what)?;
    let is_comp = data[*pos];
    let raw_len =
        u32::from_le_bytes(data[*pos + 1..*pos + 5].try_into().unwrap()) as usize;
    let comp_len =
        u32::from_le_bytes(data[*pos + 5..*pos + 9].try_into().unwrap()) as usize;
    if raw_len > MAX_REGION || comp_len > MAX_REGION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{what} region size too large: raw {raw_len} comp {comp_len}"),
        ));
    }
    *pos += 9;
    if is_comp == 1 {
        require_len(data, *pos, comp_len, what)?;
        let raw = zstd::stream::decode_all(&data[*pos..*pos + comp_len])
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        *pos += comp_len;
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
        require_len(data, *pos, raw_len, what)?;
        let raw = data[*pos..*pos + raw_len].to_vec();
        *pos += raw_len;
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
    if frame_len > MAX_FRAME || frame_len < 2 {
        // frame_len < 2 时 data[*pos+1]（width）会越界——不可信源下限校验
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v4 frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v4 frame truncated")?;
    let phys = data[*pos];
    let width = data[*pos + 1];
    *pos += 2;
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
    if frame_len > MAX_FRAME || frame_len < 1 {
        // frame_len = 0 时 data[*pos]（phys）越过帧体——不可信源下限校验
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("PAX v4 frame_len invalid: {frame_len}"),
        ));
    }
    require_len(data, *pos, frame_len, "PAX v4 frame truncated")?;
    let phys = data[*pos];
    *pos += 2; // phys + width 占位（变长 width 恒 0，与写侧 body 布局对齐）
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

/// 读 plan38 S1 FOR+bitpack 帧。帧体与 v4-fixed 同构：
/// `[phys][width][validity region][data region][zone_map]`，
/// data region 解压后 = `[base:width 字节][bit_width:u8][packed 码流]`。
///
/// 解码：第 i 值 = base + packed 的 bit [i*bw,(i+1)*bw)。bit_width=0（全同值）
/// 时 packed 为空，全部值 = base。null 位由 validity 位图管（与 v4 一致，
/// null 行的差值位无意义）。写侧保证 bit_width ≤ 56（见 try_forbp_raw），
/// 逐值 u64 车道移位读出——写读对称，无 unsafe。
fn read_v5_forbp_column(
    data: &[u8],
    pos: &mut usize,
    data_count: usize,
) -> io::Result<ColumnBlock> {
    let frame_len = read_u32_from(data, pos, "PAX v5 frame_len truncated")? as usize;
    const MAX_FRAME: usize = 1 << 28;
    if frame_len > MAX_FRAME || frame_len < 2 {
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
    if packed.len() != (expect_bits + 7) / 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "PAX v5 packed size mismatch: expected {}, got {}",
                (expect_bits + 7) / 8,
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

    let typed = forbp_vals_to_typed(phys, width, &vals, data_count)?;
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
