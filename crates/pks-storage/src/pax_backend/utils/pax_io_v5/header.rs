//! PAX v5 头与帧常量（自 pax_io_v5.rs 1:1 下沉）。

//! PAX v5 编解码（plan46 §4.1-4.3 冻结口径，batch-1 写侧）
//!
//! 与 v4 的布局差异（全部 plan46 冻结口径，值流编码层与 v4 同源复用）：
//! - 文件头 40B：`block_rows`/`block_bytes` 双阈值 + `seq` u64 + flags（v4 32B 单阈值无 seq）
//! - 块帧：+`block_len` 自描述跳块（`块尾 = 块首 + 4 + block_len`）；deleted 每行 1B → 位图 ⌈n/8⌉
//! - 列帧：公共头 11B（enc_tag u8 **前置** + flags）→ enc 特有 → validity 裸位图 → 数据裸 → zone_map 41B
//!   （v4：enc_tag u32 居中 + region `[is_comp][raw_len][comp_len][payload]` 封装 + zone_map cv 老格式）
//! - 聚类 TLV 尾段：v5 不写不读（v1.13 裁决——cluster_by 迁 EntityDef，plan46 §8.2.1 #2）
//!
//! 跨实现对拍：写出的 v5 由 crates/pks-format 参考读侧独立解析验证（spec 可执行契约）。

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use pks_common::column_value::ColumnValue;
use pks_common::storage_backend::VarLenBuffer;
use std::io;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::super::pax_io::{
    PAX_MAGIC, PHYS_DATE, PHYS_I32, PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw,
};
use super::super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::super::pax_io_read::read_keys_from_slice;
use super::decode::read_column_block_v5_from_slice;
use super::decode::skip_column_block_v5;
use super::encode::build_v5_frame;
use super::lanes::v5_lane_decode_record;
use super::lanes::{V5_DECODE_CALLS, V5_DECODE_NS};
use super::{HEADER_SIZE_V5, PAX_VERSION_V5};

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

/// v5 头视图（version 分流后的统一读取面；v4 32B 头 seq 恒 0）
#[derive(Debug, Clone)]
pub struct PaxHeaderV5 {
    pub version: u32,
    pub num_blocks: u32,
    pub num_columns: u32,
    pub block_rows: u32,
    pub block_bytes: u32,
    pub seq: u64,
}

/// 写 v5 头（40B）：`[magic][version=5][num_blocks][num_columns][block_rows][block_bytes]
/// [reserved u32=0][seq_low][seq_high][flags u16=0][reserved u16=0]`
pub fn write_header_v5(
    w: &mut impl Write,
    num_blocks: u32,
    num_columns: u32,
    block_rows: u32,
    block_bytes: u32,
    seq: u64,
) -> io::Result<()> {
    w.write_all(PAX_MAGIC)?;
    w.write_all(&PAX_VERSION_V5.to_le_bytes())?;
    w.write_all(&num_blocks.to_le_bytes())?;
    w.write_all(&num_columns.to_le_bytes())?;
    w.write_all(&block_rows.to_le_bytes())?;
    w.write_all(&block_bytes.to_le_bytes())?;
    w.write_all(&0u32.to_le_bytes())?; // reserved 24-27（v6 预留，v1.12 头预读规则）
    w.write_all(&(seq as u32).to_le_bytes())?; // seq_low
    w.write_all(&((seq >> 32) as u32).to_le_bytes())?; // seq_high（v5 恒 0）
    w.write_all(&[0u8; 2])?; // flags：15 位全保留，v5 恒 0（v1.4 清零口径）
    w.write_all(&[0u8; 2])?; // reserved 38-39
    Ok(())
}

/// 头预读分流（v1.12 F1：version 分流前只能保证 32B；v5 扩读至 40B）。
/// 返回 (version, 头字节数)。v<4 / v>5 响亮报错（§4.6 兼容政策）。
pub fn read_header_any(data: &[u8]) -> io::Result<(u32, usize)> {
    if data.len() < 32 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "PAX file too small (need 32B header preread)",
        ));
    }
    let magic = &data[0..4];
    if magic != PAX_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid PAX magic",
        ));
    }
    let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
    match version {
        4 => Ok((4, 32)),
        5 => {
            if data.len() < HEADER_SIZE_V5 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "PAX v5 header truncated (need 40B)",
                ));
            }
            Ok((5, HEADER_SIZE_V5))
        }
        v => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Unsupported PAX version {v} — versions <4 retired (use migration tool), >5 from a newer writer"
            ),
        )),
    }
}

/// 从 v5 头（40B）解析字段视图
pub fn read_header_v5(data: &[u8]) -> io::Result<PaxHeaderV5> {
    if data.len() < HEADER_SIZE_V5 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 header truncated",
        ));
    }
    let num_blocks = u32::from_le_bytes(data[8..12].try_into().unwrap());
    let num_columns = u32::from_le_bytes(data[12..16].try_into().unwrap());
    let block_rows = u32::from_le_bytes(data[16..20].try_into().unwrap());
    let block_bytes = u32::from_le_bytes(data[20..24].try_into().unwrap());
    let seq_low = u32::from_le_bytes(data[28..32].try_into().unwrap());
    let seq_high = u32::from_le_bytes(data[32..36].try_into().unwrap());
    Ok(PaxHeaderV5 {
        version: 5,
        num_blocks,
        num_columns,
        block_rows,
        block_bytes,
        seq: ((seq_high as u64) << 32) | seq_low as u64,
    })
}

// ============================================================================
// 块帧（§4.2）：[crc][block_len][row_count][keys][deleted 位图][v5 列帧 × N]
// ============================================================================

/// 写一个 v5 块帧。CRC 覆盖 = block_len 字段起至块尾（不含 CRC 自身 4B）；
/// block_len 口径 = 从 block_len 字段自身起至块尾（含自身 4B）。
pub fn write_pax_block_v5<W: Write>(w: &mut W, block: &PaxBlock) -> io::Result<()> {
    let n = block.row_count;
    // deleted 位图（§4.2：bit=1 已删除，LSB-first；内存表示 Vec<bool> → 盘上位图）
    let mut del_bitmap = vec![0u8; n.div_ceil(8)];
    for (i, &d) in block.deleted.iter().enumerate() {
        if d {
            del_bitmap[i / 8] |= 1 << (i % 8);
        }
    }

    // body 含 block_len 字段自身（spec：CRC 覆盖 = block_len 字段起至块尾，
    // 即覆盖含 block_len 自身 4B）——先占位后回填
    let mut body: Vec<u8> = Vec::with_capacity(n * 12 + 4);
    body.extend_from_slice(&0u32.to_le_bytes()); // block_len 占位
    body.extend_from_slice(&(n as u32).to_le_bytes());
    for &key in &block.keys {
        body.extend_from_slice(&key.to_le_bytes());
    }
    body.extend_from_slice(&del_bitmap);
    for col in &block.columns {
        let frame = build_v5_frame(col)?;
        let sealed = crate::column_chunk_secure::seal_column_chunk_if_enabled(&frame)?;
        body.extend_from_slice(&sealed);
    }
    // C-2 v5 块尾 GIN 节（2026-10-21）：json_gin 标记列的 posting 随块落盘
    //（开库免重建；无 GIN 块零字节变化；block_len 自描述 + CRC 覆盖均天然兼容）
    super::gin_tail::append_gin_tail(&mut body, block);

    // block_len 含自身 4B（spec：块尾 = 块首 + 4 + block_len，块首 = CRC 字段起）
    let block_len = body.len() as u32; // body 已含 block_len 占位 4B
    // 单块上限不变量（v1.8）：block_len ≤ 0x7FFF_FFFF（idx bit31 overlaps 复用）
    if block_len > 0x7FFF_FFFF {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 block_len {block_len} exceeds 0x7FFF_FFFF (v1.8 invariant)"),
        ));
    }
    body[0..4].copy_from_slice(&block_len.to_le_bytes()); // 回填

    let crc = crc32fast::hash(&body); // 覆盖 = block_len 字段起至块尾（含 block_len）
    w.write_all(&crc.to_le_bytes())?;
    w.write_all(&body)?;
    Ok(())
}

/// 从字节切片解析 v5 块帧（返回 (PaxBlock, 块总长含 CRC 4B)）。
/// v5 新增：block_len 自描述 + deleted 位图解包；列帧走 v5 解码。
/// 十四期刀②：帧缓存感知的块读取——投影列循环内先查帧缓存，
/// 命中列直接 Arc clone（零解码），miss 列解码后回填。keys/deleted/CRC
/// 照旧（小头）。frame_cache=None 时退化为原路径（行为等价）。
/// 安全前提：FrameCache 挂在 LazyPaxSource（单表单文件），(block_idx,
/// col_idx) 在文件内唯一，无跨表碰撞。
pub fn read_pax_block_v5_frame_cached(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
    block_idx: usize,
    frame_cache: Option<&crate::pax_backend::frame_cache::FrameCache>,
) -> io::Result<(PaxBlock, usize)> {
    let t0 = std::time::Instant::now();
    let r =
        read_pax_block_v5_frame_cached_inner(data, num_columns, projected, block_idx, frame_cache);
    V5_DECODE_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
    V5_DECODE_CALLS.fetch_add(1, Ordering::Relaxed);
    r
}
fn read_pax_block_v5_frame_cached_inner(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
    block_idx: usize,
    frame_cache: Option<&crate::pax_backend::frame_cache::FrameCache>,
) -> io::Result<(PaxBlock, usize)> {
    let cache = match frame_cache {
        Some(c) => c,
        None => return read_pax_block_v5_inner(data, num_columns, projected),
    }; // 与 inner 相同的头部校验（CRC 防损坏）——命中列跳过的只是解码不是校验
    if data.len() < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 block too small (missing CRC/block_len)",
        ));
    }
    let expect = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let block_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) & 0x7FFF_FFFF;
    let block_end = 4 + block_len as usize;
    if data.len() < block_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 block_len exceeds data (possible corruption)",
        ));
    }
    let actual = crc32fast::hash(&data[4..block_end]);
    if actual != expect {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 block CRC mismatch: stored {expect:#010x} computed {actual:#010x}"),
        ));
    }
    let mut pos = 8usize;
    let body = &data[..block_end];
    let row_count = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    const MAX_ROWS_F: usize = 1 << 20;
    if row_count == 0 || row_count > MAX_ROWS_F {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 row_count {row_count} invalid"),
        ));
    }
    let keys = read_keys_from_slice(body, &mut pos, row_count)?;
    let del_len = row_count.div_ceil(8);
    if pos + del_len > body.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 deleted bitmap truncated",
        ));
    }
    let del_bytes = &body[pos..pos + del_len];
    let deleted = if del_bytes.iter().all(|&b| b == 0) {
        vec![false; row_count]
    } else {
        let mut d = vec![false; row_count];
        for (i, slot) in d.iter_mut().enumerate() {
            *slot = body[pos + i / 8] & (1 << (i % 8)) != 0;
        }
        d
    };
    pos += del_len;
    let mut columns = Vec::with_capacity(num_columns);
    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            let skipped = skip_column_block_v5(&body[pos..])?;
            pos += skipped;
            columns.push(ColumnBlock::empty());
            continue;
        } // 帧缓存命中：跳帧字节（游标推进）+ Arc 解引用 clone（零解码）
        if let Some(hit) = cache.get(block_idx, col_idx) {
            let skipped = skip_column_block_v5(&body[pos..])?;
            pos += skipped;
            columns.push((*hit).clone());
            continue;
        }
        let enc_tag = body[pos];
        let t_col = std::time::Instant::now();
        let (col, consumed) = read_column_block_v5_from_slice(&body[pos..])?;
        v5_lane_decode_record(enc_tag, t_col.elapsed().as_nanos() as u64);
        pos += consumed;
        let col = (*cache.put(block_idx, col_idx, col)).clone();
        columns.push(col);
    }
    // C-2：块尾 GIN 节解析（缓存命中列的 posting 已随缓存副本带 gin，只填缺位）
    super::gin_tail::parse_gin_tail(body, &mut pos, block_end, &mut columns)?;
    Ok((
        PaxBlock {
            keys: keys.clone(),
            deleted,
            columns,
            row_count,
            estimated_size: 0,
            bloom: None,
            evicted: false,
            // 盘载路径 O(n) 检测恢复（v5 格式不落盘本标记，plan61 P0.3-②）
            sorted_by_pk: keys.windows(2).all(|w| w[0] <= w[1]),
        },
        block_end,
    ))
}
pub fn read_pax_block_v5_from_slice(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
    let t0 = std::time::Instant::now();
    let r = read_pax_block_v5_inner(data, num_columns, projected);
    V5_DECODE_NS.fetch_add(t0.elapsed().as_nanos() as u64, Ordering::Relaxed);
    V5_DECODE_CALLS.fetch_add(1, Ordering::Relaxed);
    r
}

fn read_pax_block_v5_inner(
    data: &[u8],
    num_columns: usize,
    projected: Option<&[usize]>,
) -> io::Result<(PaxBlock, usize)> {
    if data.len() < 8 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 block too small (missing CRC/block_len)",
        ));
    }
    let expect = u32::from_le_bytes(data[0..4].try_into().unwrap());
    let block_len = u32::from_le_bytes(data[4..8].try_into().unwrap()) & 0x7FFF_FFFF;
    let block_end = 4 + block_len as usize; // 块尾 = 块首 + 4 + block_len
    if data.len() < block_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 block_len exceeds data (possible corruption)",
        ));
    }
    // CRC 覆盖 = block_len 字段起至块尾
    let actual = crc32fast::hash(&data[4..block_end]);
    if actual != expect {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 block CRC mismatch: stored {expect:#010x} computed {actual:#010x}"),
        ));
    }

    let mut pos = 8; // 跳过 CRC + block_len
    let body = &data[..block_end];

    let row_count = u32::from_le_bytes(body[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    const MAX_ROWS: usize = 1 << 20;
    if row_count == 0 || row_count > MAX_ROWS {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "v5 row_count {row_count} invalid (empty blocks not allowed, possible corruption)"
            ),
        ));
    }

    let keys = read_keys_from_slice(body, &mut pos, row_count)?;

    // deleted 位图解包 → 内存 Vec<bool>（每行）
    let del_len = row_count.div_ceil(8);
    if pos + del_len > body.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 deleted bitmap truncated",
        ));
    }
    // 全零快路径（BATCH-15 块级开销优化）：稳定块无删除是绝大多数——
    // 128B 一趟判零后 memset 替代 1024 次 div/mod/shift 逐行循环
    // （探针实测块级残差占 decode 26.8%，keys+deleted 解包是其大头）。
    let del_bytes = &body[pos..pos + del_len];
    let deleted = if del_bytes.iter().all(|&b| b == 0) {
        vec![false; row_count]
    } else {
        let mut d = vec![false; row_count];
        for (i, slot) in d.iter_mut().enumerate() {
            *slot = body[pos + i / 8] & (1 << (i % 8)) != 0;
        }
        d
    };
    pos += del_len;

    let mut columns = Vec::with_capacity(num_columns);
    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            let skipped = skip_column_block_v5(&body[pos..])?;
            pos += skipped;
            columns.push(ColumnBlock::empty());
            continue;
        }
        // 逐车道解码计时（BATCH-15-3 可观测性）：列帧首字节即 enc_tag，先 peek
        // 后计时——Instant::now ~20ns vs 列帧解码 ~us 级，开销可忽略。
        // 目的：定位向量化主攻车道（plan39 S12 口径：解码占比必须先量准再优化）。
        let enc_tag = body[pos];
        let t_col = std::time::Instant::now();
        let (col, consumed) = read_column_block_v5_from_slice(&body[pos..])?;
        v5_lane_decode_record(enc_tag, t_col.elapsed().as_nanos() as u64);
        pos += consumed;
        columns.push(col);
    }
    if pos != block_end {
        // C-2：块尾 GIN 节（2026-10-21）——帧循环后剩余字节应为 GIN1 节
        //（标记表）或恰好闭合（未标记表）；其余 = 帧漂移严格报错（原口径）。
        super::gin_tail::parse_gin_tail(body, &mut pos, block_end, &mut columns)?;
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
        block_end,
    ))
}

// ============================================================================
// 列帧（§4.3）：公共头 11B → enc 特有 → validity 裸 → 数据裸 → zone_map 41B
// ============================================================================

// ============================================================================
// FLOAT_XOR 车道（batch-2，§4.3.1）：F64/F32 浮点 XOR 前导零压缩
//
// 位流语义（与 pks-format 参考读侧 decode_float_xor 逐位对齐）：
// - enc 特有 = [base: width][leading_width u8]；数据 = xorpacked 位流
// - 每值 [前导零计数(leading_width 位)][meaningful 长(6 位)][meaningful bits]
// - 0 特殊码：计数全 1 + meaningful 长 0 → value = prev（XOR=0）
// - leading_width 取全帧各值前导零计数的 max（≤63/31），值域越界写侧不存在
//   （由取 max 保证），读侧响亮校验（§7.9 F8）
// - NaN payload 逐位保留（位模式 XOR 语义无损）；zone_map min/max 不统计 NaN
//   （zone_map 语义层约定，与帧体无关）
// ============================================================================
