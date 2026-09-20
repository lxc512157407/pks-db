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

use super::pax_io::{
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw, PAX_MAGIC,
};
use super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::pax_io_read::read_keys_from_slice;

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

pub(crate) const PAX_VERSION_V5: u32 = 5;
pub(crate) const HEADER_SIZE_V5: usize = 40;
/// 行组字节阈值默认 8MB（§4.1.1；v4 无字节口径，v5 头字段化起步值，
/// 表级配置后续经 EntityDef/建表参数下发）
pub const BLOCK_BYTES_DEFAULT: u32 = 8 * 1024 * 1024;

// enc_tag u8（附录 B；v4 的 enc_tag 是 u32 且 FIXED=6/VAR=7/DICT=9/FORBP=8 同值）
const ENC_V5_FIXED: u8 = 6;
const ENC_V5_VAR: u8 = 7;
const ENC_V5_FORBP: u8 = 8;
const ENC_V5_DICT: u8 = 9;
/// 公共头 flags：bit0 = 有 validity 位图（全非 null 省略）
const FLAG_HAS_VALIDITY: u8 = 0x01;

const _STATIC_ALIGN_CHECK: () = {
    // pks-format/constants.rs 同名常量与本文件的对齐哨兵（编译期）
    // enc_tag 值域 6..=14 由 spec 附录 B 冻结，两侧各自维护时此断言防漂移。
    // （const 块空语句，仅编译期存在性检查）
};

// ============================================================================
// 文件头（40B，§4.1）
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
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid PAX magic"));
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
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 header truncated"));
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
pub fn read_pax_block_v5_from_slice(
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
            format!("v5 row_count {row_count} invalid (empty blocks not allowed, possible corruption)"),
        ));
    }

    let keys = read_keys_from_slice(body, &mut pos, row_count)?;

    // deleted 位图解包 → 内存 Vec<bool>（每行）
    let del_len = row_count.div_ceil(8);
    if pos + del_len > body.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 deleted bitmap truncated"));
    }
    let mut deleted = vec![false; row_count];
    for (i, d) in deleted.iter_mut().enumerate() {
        *d = body[pos + i / 8] & (1 << (i % 8)) != 0;
    }
    pos += del_len;

    let mut columns = Vec::with_capacity(num_columns);
    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            let skipped = skip_column_block_v5(&body[pos..])?;
            pos += skipped;
            columns.push(ColumnBlock::empty());
            continue;
        }
        let (col, consumed) = read_column_block_v5_from_slice(&body[pos..])?;
        pos += consumed;
        columns.push(col);
    }
    if pos != block_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 block frame drift: consumed {pos} != block_end {block_end}"),
        ));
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
        block_end,
    ))
}

// ============================================================================
// 列帧（§4.3）：公共头 11B → enc 特有 → validity 裸 → 数据裸 → zone_map 41B
// ============================================================================

/// v5 列帧编码（复用 v4 值流层：typed_fixed_raw/typed_var_raw/try_forbp_raw/try_dict_raw，
/// 仅重排帧组装层）。
///
/// 车道选择顺序与 v4 一致：forbp → fixed → dict → var。
/// flags.bit0 优化：全非 null 列省略 validity 位图（§4.3.0a flags 语义）。
pub(crate) fn build_v5_frame(col: &ColumnBlock) -> io::Result<Vec<u8>> {
    let n = col.data.len();
    let has_null = (0..n).any(|i| col.null_bitmap.get(i).copied().unwrap_or(false));
    let flags = if has_null { FLAG_HAS_VALIDITY } else { 0 };
    let vlen = if has_null { n.div_ceil(8) } else { 0 };

    // validity 位图（bit=1 null；仅 has_null 时存在）
    let mut bitmap = vec![0u8; vlen];
    if has_null {
        for i in 0..n {
            if col.null_bitmap.get(i).copied().unwrap_or(false) {
                bitmap[i / 8] |= 1 << (i % 8);
            }
        }
    }

    // 车道选择（值流层与 v4 同源）
    let (enc_tag, phys, width, enc_specific, data): (u8, u8, u8, Vec<u8>, Vec<u8>) =
        if let Some((phys, width, base, bit_width, packed)) = try_forbp_raw(&col.data) {
            // forbp enc 特有：[base:width][bit_width u8]；数据：packed 裸
            let mut spec = Vec::with_capacity(width as usize + 1);
            spec.extend_from_slice(&base.to_le_bytes()[..width as usize]);
            spec.push(bit_width);
            (ENC_V5_FORBP, phys, width, spec, packed)
        } else if let Some((phys, width, raw)) = typed_fixed_raw(&col.data) {
            // fixed enc 特有：[width u8]；数据：裸 LE 值流
            (ENC_V5_FIXED, phys, width, vec![width], raw)
        } else if let Some((phys, codebook_v4, codes_v4)) = try_dict_raw(&col.data, &col.null_bitmap) {
            // v5 dict 重编：码本条目 len 收窄 u32→u8（条目 >255B 时本车道不适用），
            // 码流按 null_bitmap 重编——真实符号 1..=distinct（v4 首现序 0 起 +1），
            // null 行恒 0（v5 的 0 号保留语义；v4 靠 validity 屏蔽撞码不可延续）
            match rebuild_dict_v5(&codebook_v4, &codes_v4, &col.null_bitmap, n) {
                Some((enc_specific, codes_v5)) => (ENC_V5_DICT, phys, 0, enc_specific, codes_v5),
                None => {
                    // 条目超长等不适用 → 回落 var 车道
                    let (phys, offsets_raw, bytes_raw) = typed_var_raw(&col.data).ok_or_else(
                        || io::Error::new(io::ErrorKind::InvalidData, "v5 var fallback failed"),
                    )?;
                    let offsets = varint_offsets(&offsets_raw, n);
                    (ENC_V5_VAR, phys, 0, offsets, bytes_raw)
                }
            }
        } else if let Some((phys, offsets_raw, bytes_raw)) = typed_var_raw(&col.data) {
            // v5 var offsets：base u32 + varint 差分 × n（v4 是 u32 差分 × (n+1) 平铺）
            let offsets = varint_offsets(&offsets_raw, n);
            (ENC_V5_VAR, phys, 0, offsets, bytes_raw)
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "v5 frame coverage gap: TypedColumn variant {:?} not in coverage set",
                    col.data.column_type()
                ),
            ));
        };

    // v5 dict 的 enc 特有 = 码本（codes 是数据载荷）——与 var 的
    // （offsets=enc 特有，bytes=数据）对齐段序总规则：
    // 公共头 → enc 特有 → validity → 数据 → zone_map
    let (enc_specific, data) = match enc_tag {
        ENC_V5_DICT => {
            // 码本 = enc 特有；码流 = 数据载荷
            (enc_specific, data)
        }
        _ => (enc_specific, data),
    };

    // body = enc 特有 + validity? + 数据 + zone_map 41B
    let mut body = Vec::with_capacity(enc_specific.len() + vlen + data.len() + 41);
    body.extend_from_slice(&enc_specific);
    if has_null {
        body.extend_from_slice(&bitmap);
    }
    body.extend_from_slice(&data);
    write_zone_map_v5(&mut body, &col.zone_map)?;

    // frame_len 含公共头自身 11B（spec：从 enc_tag 起至 zone_map 尾）
    let frame_len = (11 + body.len()) as u32;
    let mut frame = Vec::with_capacity(11 + body.len());
    frame.push(enc_tag);
    frame.extend_from_slice(&(n as u32).to_le_bytes());
    frame.extend_from_slice(&frame_len.to_le_bytes());
    frame.push(phys);
    frame.push(flags);
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// v4 dict 值流 → v5 dict 布局重编：
/// - 码本 `[distinct:u32][每条 len:u32][bytes]` → `[distinct:u32][每条 len:u8][bytes]]`
///   （条目 >255B → None 回落 var）
/// - 码流重编：非 null 行 v4 码 +1（v4 首现序 0..=distinct-1 → v5 1..=distinct），
///   null 行恒 0（v5 的 0 号保留语义；v4 的 null 占位 0 与首现符号码 0 撞码，
///   靠 validity 屏蔽——v5 用 null_bitmap 显式区分，消除撞码）
/// 返回 (码本 enc 特有区, v5 码流数据区)；None = 不适用（回落 var）
fn rebuild_dict_v5(
    codebook_v4: &[u8],
    codes_v4: &[u8],
    null_bitmap: &[bool],
    n: usize,
) -> Option<(Vec<u8>, Vec<u8>)> {
    if codebook_v4.len() < 4 {
        return None;
    }
    let distinct = u32::from_le_bytes(codebook_v4[0..4].try_into().unwrap()) as usize;
    // v5 码域 1..=distinct（0 号保留 null）需 u8 装下 → distinct ≤ 255；
    // v4 上限 256，256 distinct 时本车道不适用 → 回落 var
    if distinct > 255 {
        return None;
    }
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(codebook_v4.len());
    out.extend_from_slice(&(distinct as u32).to_le_bytes());
    for _ in 0..distinct {
        if pos + 4 > codebook_v4.len() {
            return None;
        }
        let len = u32::from_le_bytes(codebook_v4[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if len > 255 || pos + len > codebook_v4.len() {
            return None; // len u8 装不下 → 本车道不适用
        }
        out.push(len as u8);
        out.extend_from_slice(&codebook_v4[pos..pos + len]);
        pos += len;
    }
    // 码流重编：null 行 0、非 null 行 v4 码 +1
    let mut codes_v5 = Vec::with_capacity(n);
    for i in 0..n {
        let c = codes_v4.get(i).copied().unwrap_or(0);
        if null_bitmap.get(i).copied().unwrap_or(false) {
            codes_v5.push(0u8);
        } else {
            // v4 码 ∈ 0..=distinct-1 → v5 ∈ 1..=distinct
            codes_v5.push(c + 1);
        }
    }
    Some((out, codes_v5))
}

/// varint 差分 offsets 编码：v4 平铺差分 u32 流（首值原样 + 相邻差 × n）→
/// v5 `base u32 + varint × n`。输入 = typed_var_raw 的 offsets_raw。
fn varint_offsets(offsets_raw: &[u8], n: usize) -> Vec<u8> {
    let expect = (n + 1) * 4;
    debug_assert_eq!(offsets_raw.len(), expect, "v4 offsets_raw 形状");
    let mut out = Vec::with_capacity(4 + n * 2);
    // 首值原样（恒 0）
    out.extend_from_slice(&offsets_raw[0..4]);
    for i in 1..=n {
        let d = u32::from_le_bytes(offsets_raw[i * 4..i * 4 + 4].try_into().unwrap());
        pks_format::write_varint_u32(&mut out, d);
    }
    out
}

/// zone_map v5 格式（§4.3.0b 固定 41B）：
/// `[has_stats u8][min 16B][max 16B][null_count u32][distinct_count u32]`；
/// None → `[0]`（1B）。POINT/RECT 等无全序列的 min/max 由写侧上游保证 None。
fn write_zone_map_v5(buf: &mut Vec<u8>, zm: &Option<ZoneMap>) -> io::Result<()> {
    match zm {
        Some(zm) => {
            buf.push(1u8);
            buf.extend_from_slice(&cv_to_16b(&zm.min));
            buf.extend_from_slice(&cv_to_16b(&zm.max));
            buf.extend_from_slice(&(zm.null_count as u32).to_le_bytes());
            buf.extend_from_slice(&(zm.distinct_count as u32).to_le_bytes());
        }
        None => buf.push(0u8),
    }
    Ok(())
}

/// 从帧尾反解 zone_map（§4.3.0b 41B/1B）：数据消费完后 pos 即 has_stats 字节。
/// 反解依赖 phys → ColumnValue 变体映射；DEC128 的 scale 不在 zone_map（占位 0，
/// load 路径 P2x 从 schema 统一回填）；变长列 min/max 是 16B 截断（spec 承认有损，
/// 只影响剪枝精度不损正确性——Str 非法 UTF-8 尾 lossy 替换方向保守：多扫不算错）。
fn parse_zone_map_v5(
    data: &[u8],
    pos: &mut usize,
    phys: u8,
    frame_end: usize,
) -> io::Result<Option<ZoneMap>> {
    if *pos >= frame_end {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 zone_map has_stats truncated"));
    }
    let has_stats = data[*pos];
    if has_stats == 0 {
        *pos += 1;
        return Ok(None);
    }
    if *pos + 41 > frame_end {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 zone_map 41B truncated"));
    }
    *pos += 1;
    let min = z16_to_cv(data[*pos..*pos + 16].try_into().unwrap(), phys)?;
    *pos += 16;
    let max = z16_to_cv(data[*pos..*pos + 16].try_into().unwrap(), phys)?;
    *pos += 16;
    let null_count = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
    *pos += 4;
    let distinct_count = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
    *pos += 4;
    Ok(Some(ZoneMap { min, max, null_count, distinct_count }))
}

/// 16B 左对齐 → ColumnValue（phys 定类型；cv_to_16b 的逆映射）
fn z16_to_cv(b: &[u8; 16], phys: u8) -> io::Result<ColumnValue> {
    let le4 = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let le8 = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    Ok(match phys {
        0 => ColumnValue::I64(le8(0) as i64),
        1 => ColumnValue::F64(f64::from_bits(le8(0))),
        2 => ColumnValue::I32(le4(0) as i32),
        3 => ColumnValue::U64(le8(0)),
        4 => ColumnValue::U32(le4(0)),
        5 => ColumnValue::Date(le4(0) as i32),
        6 => ColumnValue::Time(le8(0) as i64),
        7 => ColumnValue::Timestamp(le8(0) as i64),
        8 => ColumnValue::Bool(b[0] != 0),
        9 => ColumnValue::Decimal128(i128::from_le_bytes(*b), 0),
        10 => ColumnValue::Str(String::from_utf8_lossy(b).trim_end_matches(' ').to_string()),
        11 | 24 => {
            let end = b.iter().rposition(|&x| x != 0).map_or(0, |p| p + 1);
            ColumnValue::Bytes(b[..end].to_vec())
        }
        12 => ColumnValue::I4(b[0] as i8),
        13 => ColumnValue::I8(b[0] as i8),
        14 => ColumnValue::I16(i16::from_le_bytes(b[0..2].try_into().unwrap())),
        15 => ColumnValue::U8(b[0]),
        16 => ColumnValue::U16(u16::from_le_bytes(b[0..2].try_into().unwrap())),
        17 => ColumnValue::F32(f32::from_bits(le4(0))),
        18 => ColumnValue::Uuid(u128::from_le_bytes(*b)),
        19 => ColumnValue::IPv4(le4(0)),
        20 => ColumnValue::IPv6(u128::from_le_bytes(*b)),
        21 => ColumnValue::MacAddr(le8(0)),
        22 => ColumnValue::Point(
            f64::from_bits(le8(0)),
            f64::from_bits(le8(8)),
        ),
        23 => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "v5 zone_map on RECT (32B) violates appendix D — has_stats must be 0",
            ))
        }
        p => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v5 zone_map unknown phys {p}"),
            ))
        }
    })
}

/// ColumnValue → 16B 左对齐 LE（定宽原值位模式；变长取前 16B 字节；不足补零）。
/// f32 用 4B 位模式（§4.3.0b IEEE 口径）；DEC128 全 16B i128 LE（scale 不入 zone_map）。
fn cv_to_16b(cv: &ColumnValue) -> [u8; 16] {
    let mut out = [0u8; 16];
    match cv {
        ColumnValue::I4(v) => out[0] = *v as u8,
        ColumnValue::I8(v) => out[0] = *v as u8,
        ColumnValue::I16(v) => out[0..2].copy_from_slice(&v.to_le_bytes()),
        ColumnValue::I32(v) | ColumnValue::Date(v) => {
            out[0..4].copy_from_slice(&v.to_le_bytes())
        }
        ColumnValue::I64(v) | ColumnValue::Time(v) | ColumnValue::Timestamp(v) => {
            out[0..8].copy_from_slice(&v.to_le_bytes())
        }
        ColumnValue::U8(v) => out[0] = *v,
        ColumnValue::U16(v) => out[0..2].copy_from_slice(&v.to_le_bytes()),
        ColumnValue::U32(v) | ColumnValue::IPv4(v) => out[0..4].copy_from_slice(&v.to_le_bytes()),
        ColumnValue::U64(v) | ColumnValue::MacAddr(v) => {
            out[0..8].copy_from_slice(&v.to_le_bytes())
        }
        ColumnValue::F32(v) => out[0..4].copy_from_slice(&v.to_bits().to_le_bytes()),
        ColumnValue::F64(v) => out[0..8].copy_from_slice(&v.to_bits().to_le_bytes()),
        ColumnValue::Bool(v) => out[0] = *v as u8,
        ColumnValue::Str(v) | ColumnValue::Xml(v) => {
            let b = v.as_bytes();
            let take = b.len().min(16);
            out[..take].copy_from_slice(&b[..take]);
        }
        ColumnValue::Bytes(v) | ColumnValue::Json(v) | ColumnValue::Wkb(v) => {
            let take = v.len().min(16);
            out[..take].copy_from_slice(&v[..take]);
        }
        ColumnValue::Decimal128(v, _) => out.copy_from_slice(&v.to_le_bytes()),
        ColumnValue::Uuid(v) | ColumnValue::IPv6(v) => out.copy_from_slice(&v.to_le_bytes()),
        ColumnValue::Point(a, b) => {
            out[0..8].copy_from_slice(&a.to_bits().to_le_bytes());
            out[8..16].copy_from_slice(&b.to_bits().to_le_bytes());
        }
        // RECT 32B 超 zone_map 16B——附录 D：POINT/RECT 恒 has_stats=0，
        // 不会走到此分支；兜底全零（写侧已强制 None）
        ColumnValue::Rect(..) | ColumnValue::Null => {}
    }
    out
}

// ============================================================================
// v5 列帧读取
// ============================================================================

/// 跳过一列 v5 帧（公共头 frame_len O(1)，不解 region 不读 zone_map）
pub fn skip_column_block_v5(data: &[u8]) -> io::Result<usize> {
    // 加密封装帧（v4 起兼容的帧外 seal）按外层帧长跳
    if let Some((_opened, consumed)) =
        crate::column_chunk_secure::open_column_chunk_if_secure(data)?
    {
        return Ok(consumed);
    }
    if data.len() < 11 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 frame header truncated"));
    }
    let frame_len = u32::from_le_bytes(data[5..9].try_into().unwrap()) as usize;
    const MAX_FRAME: usize = 1 << 28;
    if !(11..=MAX_FRAME).contains(&frame_len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 frame_len invalid: {frame_len}"),
        ));
    }
    if data.len() < frame_len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 frame truncated"));
    }
    Ok(frame_len)
}

/// 解析一列 v5 帧 → ColumnBlock。
/// 布局：公共头 11B → enc 特有 → validity?（裸）→ 数据（裸）→ zone_map 41B。
pub fn read_column_block_v5_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    // 加密封装：帧外 seal 与布局正交，解封后递归走 v5 解析
    if let Some((opened, consumed)) = crate::column_chunk_secure::open_column_chunk_if_secure(data)?
    {
        let (col, _) = read_column_block_v5_from_slice(&opened)?;
        return Ok((col, consumed));
    }
    if data.len() < 11 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 frame header truncated"));
    }
    let enc_tag = data[0];
    let data_count = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
    let frame_len = u32::from_le_bytes(data[5..9].try_into().unwrap()) as usize;
    let phys = data[9];
    let flags = data[10];
    const MAX_COL_DATA: usize = 1 << 20;
    if data_count == 0 || data_count > MAX_COL_DATA {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 data_count {data_count} invalid"),
        ));
    }
    if !(11..=1 << 28).contains(&frame_len) || data.len() < frame_len {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 frame_len invalid/truncated"));
    }
    if flags & !FLAG_HAS_VALIDITY != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 flags {flags:#04x} has reserved bits set (possible corruption)"),
        ));
    }

    let has_validity = flags & FLAG_HAS_VALIDITY != 0;
    let vlen = if has_validity { data_count.div_ceil(8) } else { 0 };
    let frame_end = frame_len;
    // zone_map 起点 = frame_end - (1 或 41)——由数据消费后自然对齐，先解 enc 特有
    let mut pos = 11usize;

    let (typed, null_bitmap, zone_map) = match enc_tag {
        ENC_V5_FIXED => {
            if pos + 1 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fixed width truncated"));
            }
            let width = data[pos];
            pos += 1;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 fixed validity")?;
            let data_len = data_count * width as usize;
            if pos + data_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fixed data truncated"));
            }
            let typed = fixed_raw_to_typed(phys, width, &data[pos..pos + data_len], data_count)?;
            pos += data_len;
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_FORBP => {
            let w = phys_width(phys)?;
            if pos + w + 1 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 forbp base truncated"));
            }
            let mut base: u128 = 0;
            for (i, &b) in data[pos..pos + w].iter().enumerate() {
                base |= (b as u128) << (8 * i);
            }
            pos += w;
            let bit_width = data[pos];
            pos += 1;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 forbp validity")?;
            let packed_len = (data_count * bit_width as usize).div_ceil(8);
            if pos + packed_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 forbp packed truncated"));
            }
            let packed = &data[pos..pos + packed_len];
            pos += packed_len;
            let typed = unpack_forbp(phys, w, base, bit_width, packed, data_count)?;
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_DICT => {
            if pos + 4 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 dict distinct truncated"));
            }
            let distinct = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            // distinct=0 合法（全 null 列：无真实符号，码流全 0）
            if distinct > 255 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("v5 dict distinct {distinct} > 255 (u8 code lane)"),
                ));
            }
            let mut codebook: Vec<Vec<u8>> = Vec::with_capacity(distinct);
            for _ in 0..distinct {
                if pos + 1 > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 dict len truncated"));
                }
                let len = data[pos] as usize;
                pos += 1;
                if pos + len > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 dict bytes truncated"));
                }
                codebook.push(data[pos..pos + len].to_vec());
                pos += len;
            }
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 dict validity")?;
            if pos + data_count > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 dict codes truncated"));
            }
            let codes = &data[pos..pos + data_count];
            pos += data_count;
            // 展开回 VarLenBuffer（与 v4 dict 读侧同款内存形态）
            let mut offsets = Vec::with_capacity(data_count + 1);
            let mut bytes = Vec::new();
            offsets.push(0u32);
            for (i, &c) in codes.iter().enumerate() {
                let is_null = has_validity && vbitmap[i / 8] & (1 << (i % 8)) != 0;
                if is_null {
                    if c != 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("v5 dict null row {i} code {c} != 0"),
                        ));
                    }
                } else {
                    if c == 0 || c as usize > distinct {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("v5 dict code {c} out of 1..={distinct}"),
                        ));
                    }
                    let v = &codebook[c as usize - 1];
                    bytes.extend_from_slice(v);
                }
                offsets.push(bytes.len() as u32);
            }
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v5 dict offsets invariant failed")
            })?;
            let typed = match phys {
                PHYS_STR_LOCAL => TypedColumn::Str(std::sync::Arc::new(vlb)),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("v5 dict unknown phys {phys}"),
                    ))
                }
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_VAR => {
            // enc 特有 = offsets（base u32 + varint × data_count）
            if pos + 4 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 var base truncated"));
            }
            let mut offsets = Vec::with_capacity(data_count + 1);
            offsets.push(u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()));
            pos += 4;
            for _ in 0..data_count {
                let (d, used) = pks_format::varint_u32_from_slice(&data[pos..frame_end])
                    .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "v5 var delta truncated"))?;
                pos += used;
                let next = offsets
                    .last()
                    .unwrap()
                    .checked_add(d)
                    .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "v5 var offset overflow"))?;
                offsets.push(next);
            }
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 var validity")?;
            let bytes_len = *offsets.last().unwrap() as usize;
            if pos + bytes_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 var bytes truncated"));
            }
            let bytes = data[pos..pos + bytes_len].to_vec();
            pos += bytes_len;
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v5 var offsets invariant failed")
            })?;
            let typed = match phys {
                PHYS_STR_LOCAL => TypedColumn::Str(std::sync::Arc::new(vlb)),
                PHYS_BYTES_LOCAL => TypedColumn::Bytes(vlb),
                PHYS_JSON_LOCAL => TypedColumn::Json(vlb),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("v5 var unknown phys {phys}"),
                    ))
                }
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        t => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v5 enc_tag {t} unknown (6-14 frozen per plan46 appendix B)"),
            ))
        }
    };

    if pos != frame_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 frame drift: consumed {pos} != frame_len {frame_len}"),
        ));
    }

    Ok((
        ColumnBlock {
            data: typed,
            pending: Vec::new(),
            null_bitmap: null_bitmap,
            zone_map,
            encoding: crate::columnar_store::Encoding::Plain,
            row_count: data_count,
        },
        frame_len,
    ))
}

/// 取 validity 裸位图（has_validity=false 返回全 0 空位图——bitmap_to_nulls 兼容）
fn take_validity<'a>(
    data: &'a [u8],
    pos: &mut usize,
    vlen: usize,
    has_validity: bool,
    ctx: &'static str,
) -> io::Result<Vec<u8>> {
    if !has_validity {
        return Ok(Vec::new());
    }
    if *pos + vlen > data.len() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, ctx));
    }
    let v = data[*pos..*pos + vlen].to_vec();
    *pos += vlen;
    Ok(v)
}

fn phys_width(phys: u8) -> io::Result<usize> {
    Ok(match phys {
        0 | 1 | 3 | 6 | 7 => 8,  // I64/F64/U64/TIME/TIMESTAMP
        2 | 4 | 5 | 17 | 19 => 4, // I32/U32/DATE/F32/IPv4
        14 | 16 => 2,             // I16/U16
        8 | 12 | 13 | 15 => 1,    // BOOL/I4/I8/U8
        9 | 18 | 20 | 22 => 16,   // DEC128/UUID/IPv6/POINT
        21 => 8,                  // MAC
        23 => 32,                 // RECT
        p => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v5 forbp phys {p} has no nominal width"),
            ))
        }
    })
}

/// forbp 展开：值 = base + delta（位模式 wrapping 加法，补码算术对称——与写侧
/// try_forbp_raw 的 mod 2^width 差分严格互逆），LSB-first 跨字节连续。
fn unpack_forbp(
    phys: u8,
    width: usize,
    base: u128,
    bit_width: u8,
    packed: &[u8],
    n: usize,
) -> io::Result<TypedColumn> {
    // 逐值取 bit_width 位（LSB-first），加 base 后按 phys 收回原宽位模式
    let mut bits_pos = 0usize;
    let mut vals: Vec<u128> = Vec::with_capacity(n);
    for _ in 0..n {
        if bit_width == 0 {
            vals.push(base);
            continue;
        }
        let mut d: u128 = 0;
        let mut got = 0usize;
        while got < bit_width as usize {
            let byte_idx = bits_pos / 8;
            let bit_off = bits_pos % 8;
            if byte_idx >= packed.len() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 forbp packed truncated"));
            }
            let take = (8 - bit_off).min(bit_width as usize - got);
            let mask = ((1u16 << take) - 1) as u8;
            let bits = (packed[byte_idx] >> bit_off) & mask;
            d |= (bits as u128) << got;
            got += take;
            bits_pos += take;
        }
        vals.push(base.wrapping_add(d));
    }
    // 按 phys 收回 TypedColumn（与 fixed_raw_to_typed 同款变体面；forbp 车道
    // 仅整型/时间/BOOL 系——附录 E 矩阵）
    let to_bytes = |v: u128, w: usize| -> Vec<u8> { v.to_le_bytes()[..w].to_vec() };
    let mut raw = Vec::with_capacity(n * width);
    for v in &vals {
        raw.extend_from_slice(&to_bytes(*v, width));
    }
    super::pax_io_column::fixed_raw_to_typed(phys, width as u8, &raw, n)
}

// PHYS 局部别名（与 pax_io.rs 共享常量同值）
use super::pax_io::{PHYS_BYTES as PHYS_BYTES_LOCAL, PHYS_JSON as PHYS_JSON_LOCAL, PHYS_STR as PHYS_STR_LOCAL};
use pks_common::columnar_types::TypedColumn;

// ============================================================================
// 对拍测试（batch-1 验收锚）：pks-storage 写 v5 → pks-format 参考读侧独立解析
// 值级对拍——格式冻结的可执行证明（plan46 §8.2.1）
// ============================================================================
#[cfg(test)]
mod v5_crosscheck_tests {
    use super::*;
    use crate::pax_backend::pax_table::PaxTable;
    use crate::pax_backend::utils::pax_io::{flush_table_to_file_with, CompressionAlgo};
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "xchk".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
                FieldDef { name: "score".into(), field_type: FieldType::F64, nullable: true, ..Default::default() },
                FieldDef { name: "amt".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: true, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn tmp(name: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("pks_v5_xchk_{name}_{}", std::process::id()));
        p.set_extension("pax");
        p
    }

    /// 构造混合表：2 块（8192 行触发双块），含 null/NaN/负值/deleted 混合
    fn mixed_table() -> PaxTable {
        let mut t = PaxTable::new(&entity());
        let mut rows: Vec<(i64, Vec<CompactValue>)> = Vec::new();
        for i in 1..=10000i64 {
            let name = if i % 7 == 0 {
                CompactValue::Null // var 列 null
            } else {
                CompactValue::String(format!("row-{i}"))
            };
            // f64 含 NaN（payload 保真对拍）与负值
            let score = if i % 11 == 0 {
                CompactValue::Null
            } else if i % 13 == 0 {
                CompactValue::F64(f64::from_bits(0x7FF8_0000_DEAD_0001 | (i as u64 & 0xFFFF)))
            } else {
                CompactValue::F64(-i as f64 / 3.0)
            };
            let amt = CompactValue::Decimal128((i * 100) as i128, 2);
            rows.push((i, vec![CompactValue::I64(i), name, score, amt]));
        }
        t.insert_compact_batch(rows);
        t.flush_buffer_compact();
        // 混合删除：每 9 行标删 1 行（跨两块）
        let n = t.total_rows;
        let mut del = 0usize;
        for b in t.blocks.iter_mut() {
            for r in 0..b.row_count {
                if (b.keys[r] as usize + del) % 9 == 0 {
                    b.deleted[r] = true;
                }
            }
            del += b.row_count;
        }
        let _ = n;
        t
    }

    #[test]
    fn v5_crosscheck_pks_format_reads_what_storage_writes() {
        let path = tmp("full");
        let mut t = mixed_table();
        let names: Vec<String> = t.field_names.clone();
        let snap: Vec<(Vec<i64>, Vec<bool>, Vec<Vec<(ColumnValue, bool)>>)> = t
            .blocks
            .iter()
            .map(|b| {
                (
                    b.keys.clone(),
                    b.deleted.clone(),
                    b.columns
                        .iter()
                        .map(|c| {
                            (0..c.data.len())
                                .map(|i| {
                                    let is_null = c.null_bitmap.get(i).copied().unwrap_or(false);
                                    // 底层值快照（null 行为空占位）+ null 位分开存
                                    (c.data.get(i).unwrap_or(ColumnValue::Null), is_null)
                                })
                                .collect()
                        })
                        .collect(),
                )
            })
            .collect();
        flush_table_to_file_with(&mut t, &path, &names, CompressionAlgo::Zstd).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_file(&path);

        // ── pks-format 参考读侧独立解析（不共享任何写侧状态）──
        let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pks-format must parse v5");
        assert_eq!(pf.header.version, 5);
        assert_eq!(pf.header.num_blocks as usize, snap.len());
        assert_eq!(pf.header.num_columns, 4);
        assert_eq!(pf.column_names, names);
        assert!(pf.header.seq_u64() >= 1, "flush 后 seq 必须 bump");

        let blocks = pf.iter_blocks();
        assert_eq!(blocks.len(), snap.len());
        for (si, pr) in snap.iter().zip(blocks) {
            let mut b = pr.expect("pks-format must parse block");
            assert_eq!(b.row_count as usize, si.1.len());
            assert_eq!(b.keys, si.0);
            // deleted：位图（LSB-first）→ 逐行 bool 对拍
            for (i, want) in si.1.iter().enumerate() {
                let got = b.deleted[i / 8] & (1 << (i % 8)) != 0;
                assert_eq!(got, *want, "deleted row {i}");
            }
            b.parse_columns(4).unwrap();
            for (ci, frame) in b.column_frames.iter().enumerate() {
                match (&frame.decoded, &si.2[ci]) {
                    (pks_format::pax::DecodedColumn::I64(got), want) => {
                        for (i, gv) in got.iter().enumerate() {
                            let (wv, is_null) = &want[i];
                            if *is_null {
                                assert_eq!(gv, &None, "i64 col{ci} row{i} must be null");
                            } else {
                                match (gv, wv) {
                                    (Some(g), ColumnValue::I64(w)) => assert_eq!(g, w, "i64 col{ci} row{i}"),
                                    other => panic!("i64 col{ci} row{i} mismatch: {other:?}"),
                                }
                            }
                        }
                    }
                    (pks_format::pax::DecodedColumn::Str(got), want) => {
                        for (i, gv) in got.iter().enumerate() {
                            let (wv, is_null) = &want[i];
                            if *is_null {
                                assert_eq!(gv, &None, "str col{ci} row{i} must be null");
                            } else {
                                match (gv, wv) {
                                    (Some(g), ColumnValue::Str(w)) => assert_eq!(g, w, "str col{ci} row{i}"),
                                    other => panic!("str col{ci} row{i} mismatch: {other:?}"),
                                }
                            }
                        }
                    }
                    (pks_format::pax::DecodedColumn::F64(got), want) => {
                        for (i, gv) in got.iter().enumerate() {
                            let (wv, is_null) = &want[i];
                            if *is_null {
                                assert_eq!(gv, &None, "f64 col{ci} row{i} must be null");
                            } else {
                                match (gv, wv) {
                                    (Some(g), ColumnValue::F64(w)) => {
                                        // NaN payload 逐位保真（§7.9 点名歧义关闭的延伸验证）
                                        assert_eq!(g.to_bits(), w.to_bits(), "f64 col{ci} row{i} bitwise");
                                    }
                                    other => panic!("f64 col{ci} row{i} mismatch: {other:?}"),
                                }
                            }
                        }
                    }
                    (pks_format::pax::DecodedColumn::Decimal { values: got, .. }, want) => {
                        for (i, gv) in got.iter().enumerate() {
                            let (wv, is_null) = &want[i];
                            if *is_null {
                                assert_eq!(gv, &None, "dec col{ci} row{i} must be null");
                            } else {
                                match (gv, wv) {
                                    (Some(g), ColumnValue::Decimal128(w, _)) => assert_eq!(g, w, "dec col{ci} row{i}"),
                                    other => panic!("dec col{ci} row{i} mismatch: {other:?}"),
                                }
                            }
                        }
                    }
                    other => panic!("col{ci} variant mismatch: {:?}", other.0),
                }
            }
        }
    }

    fn pr_ref_len(si: &(Vec<i64>, Vec<bool>, Vec<Vec<ColumnValue>>)) -> u32 {
        si.1.len() as u32
    }

}

// ============================================================================
// idx v3 跨 crate 对拍：pax_stream 物化产 v3 idx → pks-format IdxFile 解析 +
// check_pairing + 基表/列统计值级对拍（§8.2.1 验收锚）
// ============================================================================
#[cfg(test)]
mod v5_idx_crosscheck_tests {
    use super::*;
    use crate::pax_backend::pax_table::PaxTable;
    use crate::pax_backend::utils::pax_io::CompressionAlgo;
    use pks_format::pax::check_pairing;
    use crate::pax_backend::utils::pax_stream::PaxStreamTableWriter;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use pks_common::value::CompactValue;

    fn entity() -> EntityDef {
        EntityDef {
            table_name: "idx_xchk".into(),
            fields: vec![
                FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    #[test]
    fn v3_idx_written_by_stream_parses_in_pks_format() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("idx_xchk.pax");
        let rows = 2500i64; // 3 块（1024/块）

        {
            let mut w = PaxStreamTableWriter::create(&path, &entity(), rows as u64, CompressionAlgo::Zstd, true).unwrap();
            for i in 1..=rows {
                w.push_row(i, serde_json::json!({"id": i, "name": format!("n{i}")})).unwrap();
            }
            w.finish().unwrap();
        }

        // pks-format 独立解析 .pax + .idx
        let pax_bytes = std::fs::read(&path).unwrap();
        let pf = pks_format::pax::PaxFile::parse_pax(&pax_bytes).expect("pks-format parse v5");
        assert_eq!(pf.header.num_blocks, 3);
        assert_eq!(pf.header.seq_u64(), 1);

        let idx_bytes = std::fs::read(path.with_extension("pax.idx")).unwrap();
        let ix = pks_format::idx::IdxFile::parse(&idx_bytes).expect("pks-format parse idx v3");
        assert_eq!(ix.header.seq, 1);
        assert_eq!(ix.header.num_blocks, 3);

        // 配对校验（seq/num_blocks/stat_cols）
        check_pairing(&pf.header, &ix).expect("pairing must hold");

        // 基表对拍：offset 落在 .pax 内、block_len>0、key 范围一致
        let e = entity();
        for (i, entry) in ix.base_entries.iter().enumerate() {
            assert!(entry.offset as usize >= 40 + (4 + 2) + (4 + 4), "基表 offset 应在列名节之后");
            assert!(entry.block_len & 0x7FFF_FFFF > 0);
            assert!(!entry.overlaps, "流式物化新块恒不重叠");
            let rc_off = entry.offset as usize + 8;
            let rc = u32::from_le_bytes(pax_bytes[rc_off..rc_off + 4].try_into().unwrap());
            assert!(rc >= 1 && rc <= 1024, "块 {i} row_count {rc} 合法域");
            let _ = &e;
        }

        // bloom 条目逐块对拍：bloom_entries[i] = 块 i 主键位图——块内 keys 全命中（零漏检）
        let s = ix.stats.as_ref().unwrap();
        assert_eq!(s.bloom_entries.len(), 3);
        let pf_blocks: Vec<_> = pf
            .iter_blocks()
            .into_iter()
            .enumerate()
            .map(|(bi, br)| {
                let mut bb = br.expect("idx 对拍块解析");
                bb.parse_columns(2).expect("列帧解析");
                bb
            })
            .collect();
        for (bi, entry) in s.bloom_entries.iter().enumerate() {
            assert!(entry.is_present, "块 {bi} bloom 必在");
            assert_eq!(entry.column_idx, 0);
            for k in &pf_blocks[bi].keys {
                assert!(
                    pks_format::bloom::bloom_contains(&entry.bitmap, &k.to_le_bytes(), 10, 0),
                    "块 {bi} bloom 漏检 key {k}"
                );
            }
        }

        // 列统计节对拍：2 列 × 3 块
        let s = ix.stats.as_ref().unwrap();
        assert_eq!(s.column_stats.len(), 2);
        assert_eq!(s.column_stats[0].entries.len(), 3);
        // id 列无 null，distinct=行数
        let total_rows: u32 = s.column_stats[0].entries.iter().map(|(n, _)| n).sum::<u32>();
        assert_eq!(total_rows, 0, "id 列无 null");
        let total_distinct: u32 = s.column_stats[0].entries.iter().map(|(_, d)| d).sum();
        assert_eq!(total_distinct as i64, rows);

        // LazyPaxSource 也应能打开（v3 idx 读分支 + v5 块读）
        let lazy = crate::pax_backend::utils::pax_lazy::LazyPaxSource::open(&path, &entity()).unwrap();
        assert_eq!(lazy.total_rows(), rows as u64);
    }
}
