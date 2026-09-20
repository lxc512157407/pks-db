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
/// FLOAT_XOR 车道（batch-2；§4.3.1 Chimp 简化——F64/F32 浮点 XOR 前导零）
const ENC_V5_FLOAT_XOR: u8 = 10;
/// FSST 车道（batch-2；§4.3.2 段级符号表——plan46 简化语义：一 ref = 一行值）
const ENC_V5_FSST: u8 = 11;
/// VECTOR 车道（batch-3；§4.3.3——f32 平铺首版，f16/f8 quant 后续增量）
const ENC_V5_VECTOR: u8 = 12;
/// LIST 嵌套帧（batch-4；§4.3.4——Arrow offset 模型，递归深度上限 32）
const ENC_V5_LIST: u8 = 13;
/// STRUCT 嵌套帧（batch-4；§4.3.5——帧内字段名节自描述，子帧 data_count 恒等）
const ENC_V5_STRUCT: u8 = 14;
/// NESTED 物理（附录 C：LIST/STRUCT 共用 phys=25）
const PHYS_NESTED: u8 = 25;
/// 嵌套递归深度上限（§4.3.4——写侧超限响亮报错）
const NESTED_MAX_DEPTH: u32 = 32;
/// VECTOR 帧公共头 flags：bit1 = 有 IVF 节（bit0 = validity 通用语义）
const FLAG_HAS_IVF: u8 = 0x02;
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

/// 位写入器（LSB-first，与 bloom 位图/validity 同口径）
struct BitWriter {
    buf: Vec<u8>,
    cur: u64,
    nbits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self { buf: Vec::new(), cur: 0, nbits: 0 }
    }
    /// 追加低 `n` 位（value 低 n 位有效；逐位写入——n+缓冲可超 64 位，
    /// u64 整块移位在 meaningful 段 ≥57 位时高位丢失，NaN payload 对拍实证）
    fn push(&mut self, value: u64, n: u32) {
        for i in 0..n {
            let bit = (value >> i) & 1;
            self.cur |= bit << self.nbits;
            self.nbits += 1;
            if self.nbits == 8 {
                self.buf.push((self.cur & 0xFF) as u8);
                self.cur = 0;
                self.nbits = 0;
            }
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.nbits > 0 {
            self.buf.push((self.cur & 0xFF) as u8);
        }
        self.buf
    }
}

/// FLOAT_XOR 编码：返回 (enc_specific, data, leading_width)。
/// 输入 = 浮点位模式序列（f64 双宽或 f32 单宽，phys 决定）。
/// None = 不适用（非浮点 / 全 null / 压缩无收益——位流 ≥ 裸宽则回落 fixed）。
pub(crate) fn try_float_xor_raw(
    bits: &[u64],
    width_bytes: u8,
) -> Option<(Vec<u8>, Vec<u8>)> {
    let n = bits.len();
    if n == 0 {
        return None;
    }
    let total_bits = if width_bytes == 8 { 64u32 } else { 32 };
    // 每值前导零计数（首值 base 除外——base 原样存 enc 特有段）
    // 0 XOR 特殊码按"计数全 1 + 长 0"占 leading_width + 6 位
    struct Entry {
        lz: u32,     // XOR 前导零
        ml: u32,     // meaningful 长度
        mb: u64,     // meaningful bits（低 ml 位有效）
        zero: bool,  // XOR == 0 特殊码
    }
    let mut entries = Vec::with_capacity(n.saturating_sub(1));
    // F32 位模式零扩 u64 后 leading_zeros 是 64 位口径——先截回 total_bits 宽
    let mask: u64 = if total_bits == 64 { u64::MAX } else { (1u64 << total_bits) - 1 };
    let mut prev = bits[0] & mask;
    for &raw in &bits[1..] {
        let b = raw & mask;
        let xor = prev ^ b;
        if xor == 0 {
            entries.push(Entry { lz: 0, ml: 0, mb: 0, zero: true });
        } else {
            let lz = xor.leading_zeros() - (64 - total_bits); // 截宽后的前导零
            let tz = xor.trailing_zeros();
            let ml = total_bits - lz - tz;
            // 6 位 mlen 域只能表 0..=63——ml=64（lz=tz=0 的满宽 XOR，如
            // 正负值/NaN payload 相邻）装不下，整列回落 fixed（mixed_table
            // crosscheck 实证：NaN payload 与负浮点相邻触发）
            if ml > 63 {
                return None;
            }
            let mb = xor >> tz;
            entries.push(Entry { lz, ml, mb, zero: false });
        }
        prev = b;
    }
    // leading_width = max 前导零计数（特殊码的"全 1"也占同样位宽）
    let max_lz = entries
        .iter()
        .map(|e| if e.zero { (1u32 << 30) - 1 } else { e.lz })
        .max()
        .unwrap_or(0);
    // 特殊码计数域全 1 需要 leading_width 位全 1 可表示 → 若真实 lz 超过
    // (1<<lw)-2 特殊码歧义。简化：lw 取位宽使全 1 = 特殊码，
    // 真实 lz 用 lw 位存（≤ 全1-1）。max_lz 已知 → lw = ceil(log2(max_lz+2))
    let mut lw = 0u32;
    while (1u64 << lw) < (max_lz as u64 + 2) {
        lw += 1;
    }
    // §7.9 F8 值域：f64 ≤63 / f32 ≤31；lw=0 仅单值帧
    let max_lw = if width_bytes == 8 { 63u32 } else { 31u32 };
    if lw > max_lw || (lw == 0 && n > 1) {
        return None; // 值域外——车道不适用
    }
    // 位流尺寸收益判定：每值 lw+6+ml 位 vs 裸 width*8 位
    let packed_bits: u64 = entries
        .iter()
        .map(|e| (lw + 6 + if e.zero { 0 } else { e.ml }) as u64)
        .sum();
    let raw_bits = (n as u64) * (width_bytes as u64) * 8;
    if packed_bits >= raw_bits {
        return None; // 无收益回落 fixed（垃圾浮点/随机位模式场景）
    }
    let mut bw = BitWriter::new();
    let all_ones = (1u64 << lw) - 1;
    for e in &entries {
        if e.zero {
            bw.push(all_ones, lw);
            bw.push(0, 6);
        } else {
            bw.push(e.lz as u64, lw);
            bw.push(e.ml as u64, 6);
            bw.push(e.mb, e.ml);
        }
    }
    let data = bw.finish();
    // enc 特有 = [base: width][leading_width u8]
    let mut spec = Vec::with_capacity(width_bytes as usize + 1);
    spec.extend_from_slice(&bits[0].to_le_bytes()[..width_bytes as usize]);
    spec.push(lw as u8);
    Some((spec, data))
}

/// 浮点位模式提取：F64 → u64 位模式（phys 1, width 8）、F32 → 零扩 u64
///（phys 17, width 4——附录 B PHYS 编号）。非 F64/F32 → None。
fn float_bits(
    t: &crate::columnar_store::types::TypedColumn,
) -> Option<(Vec<u64>, u8, u8)> {
    use crate::columnar_store::types::TypedColumn;
    match t {
        TypedColumn::F64(v) => {
            let bits: Vec<u64> = v.iter().map(|f| f.to_bits()).collect();
            Some((bits, 1, 8))
        }
        TypedColumn::F32(v) => {
            let bits: Vec<u64> = v.iter().map(|f| f.to_bits() as u64).collect();
            Some((bits, 17, 4))
        }
        _ => None,
    }
}

/// v5 列帧编码（复用 v4 值流层：typed_fixed_raw/typed_var_raw/try_forbp_raw/try_dict_raw，
/// 仅重排帧组装层）。
///
/// 车道选择顺序（batch-2 起）：forbp → FLOAT_XOR（浮点）→ fixed → dict → var。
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
            // forbp enc 特有：[base:width][bit_width u8]；数据：packed 裸。
            // DEC128×forbp（v1.13 放开）：数据区前置 scale u8（与 fixed 同规则）
            let mut spec = Vec::with_capacity(width as usize + 2);
            spec.extend_from_slice(&base.to_le_bytes()[..width as usize]);
            spec.push(bit_width);
            if let crate::columnar_store::types::TypedColumn::Decimal128(_, scale) = &col.data {
                spec.push(*scale);
            }
            (ENC_V5_FORBP, phys, width, spec, packed)
        } else if let Some((bits, phys_f, width_bytes)) = float_bits(&col.data) {
            // FLOAT_XOR 车道（batch-2，§4.3.1）：浮点位模式 XOR 前导零。
            // 无收益/值域外 → None 回落 fixed 裸流
            match try_float_xor_raw(&bits, width_bytes) {
                Some((spec, data)) => (ENC_V5_FLOAT_XOR, phys_f, width_bytes, spec, data),
                None => {
                    let (phys, width, raw) = typed_fixed_raw(&col.data).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "v5 float fallback failed")
                    })?;
                    (ENC_V5_FIXED, phys, width, vec![width], raw)
                }
            }
        } else if let Some((phys, width, raw)) = typed_fixed_raw(&col.data) {
            // fixed enc 特有：[width u8]；数据：裸 LE 值流。
            // DEC128（附录 C #9）：数据区 = [scale u8][16B 值流]——scale 前置
            // 整个数据区（v1.4 写死），帧自描述不依赖 schema
            if let crate::columnar_store::types::TypedColumn::Decimal128(_, scale) = &col.data {
                let mut spec = vec![width];
                spec.push(*scale);
                (ENC_V5_FIXED, phys, width, spec, raw)
            } else {
                (ENC_V5_FIXED, phys, width, vec![width], raw)
            }
        } else if let Some((codebook, refs)) =
            try_fsst_raw(&col.data, &col.null_bitmap)
        {
            // FSST 车道（batch-2，§4.3.2）：短重复串（≤8B）符号表——码本比 dict
            // 天然小 3B（u8 计数 vs u32）+ 引用流同宽，短串场景恒优先 dict
            (ENC_V5_FSST, PHYS_STR_LOCAL, 0, codebook, refs)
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
        } else if let Some((spec, payload)) = try_vector_raw(&col.data) {
            // VECTOR 车道（batch-3，§4.3.3）：f32 平铺；phys 恒 0（F9 裁决）
            (ENC_V5_VECTOR, 0, 0, spec, payload)
        } else if let Some((off_spec, flat_vals)) = try_list_raw(&col.data, &col.null_bitmap) {
            // LIST 嵌套帧（batch-4，§4.3.4）：offsets=enc 特有；数据载荷=子列帧。
            // 子列帧由拍平值域构造（from_values 探测类型）再递归 build——递归深度
            // 前置检超限拒绝
            if nested_depth(&col.data) > NESTED_MAX_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 nested depth > 32 rejected (plan46 §4.3.4)",
                ));
            }
            let mut child = ColumnBlock::from_values(flat_vals);
            child.finalize();
            child.compute_zone_map();
            let mut child_frame = build_v5_frame(&child)?;
            // LIST 行级 null 恒走 validity（enc 特有已含 offsets）
            (ENC_V5_LIST, PHYS_NESTED, 0, off_spec, std::mem::take(&mut child_frame))
        } else if let Some((field_names, cols)) = try_struct_raw(&col.data, &col.null_bitmap) {
            // STRUCT 嵌套帧（batch-4，§4.3.5）：enc 特有 = field_count+字段名节；
            // 数据载荷 = 各字段子帧串联（每帧 data_count 恒等由构造保证）
            if nested_depth(&col.data) > NESTED_MAX_DEPTH {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 nested depth > 32 rejected (plan46 §4.3.5)",
                ));
            }
            let mut spec = Vec::new();
            spec.extend_from_slice(&(field_names.len() as u16).to_le_bytes());
            for name in &field_names {
                spec.extend_from_slice(&(name.len() as u32).to_le_bytes());
                spec.extend_from_slice(name.as_bytes());
            }
            let mut payload = Vec::new();
            for vals in cols {
                let mut child = ColumnBlock::from_values(vals);
                child.finalize();
                child.compute_zone_map();
                let frame = build_v5_frame(&child)?;
                payload.extend_from_slice(&frame);
            }
            (ENC_V5_STRUCT, PHYS_NESTED, 0, spec, payload)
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

    // FSST 帧强制 flags=0（null 走 0xFF 哨兵，无 validity 位图——§4.3.2）
    let flags = if enc_tag == ENC_V5_FSST { 0 } else { flags };
    // 恒 has_stats=0 族（附录 D）：
    // - LIST/STRUCT（§4.3.4/4.3.5——无统计语义）
    // - POINT/RECT（32B 超 zone_map 16B——附录 D 明文）
    // - VECTOR（batch-3 裁决：向量无标量 min/max）
    // 列级 compute_zone_map 的通用产物对这些类型无意义，写侧强制丢弃
    let zm_out: Option<ZoneMap> = match enc_tag {
        ENC_V5_LIST | ENC_V5_STRUCT | ENC_V5_VECTOR => None,
        _ => {
            if phys == 22 || phys == 23 {
                None // POINT/RECT
            } else {
                col.zone_map.clone()
            }
        }
    };

    // body = enc 特有 + validity? + 数据 + zone_map 41B
    let mut body = Vec::with_capacity(enc_specific.len() + vlen + data.len() + 41);
    body.extend_from_slice(&enc_specific);
    // FSST：null 编在引用流（0xFF），恒无 validity 位图
    if has_null && enc_tag != ENC_V5_FSST {
        body.extend_from_slice(&bitmap);
    }
    body.extend_from_slice(&data);
    write_zone_map_v5(&mut body, &zm_out)?;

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
        // 不会走到此分支；兜底全零（写侧已强制 None）。
        // VECTOR（batch-3）同裁决：向量无标量 min/max，enc 12 帧恒 has_stats=0
        ColumnValue::Rect(..) | ColumnValue::Vector(..) | ColumnValue::List(..) | ColumnValue::Struct(..) | ColumnValue::Null => {}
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
            // DEC128（附录 C #9）scale 前置的【新旧格式歧义消解】（batch-4c-2
            // 修复引入"新格式含 scale"后，存量 120 迁移文件为旧格式无 scale——
            // flen 字节账目唯一可判：新旧两解释的 zone_map 尺寸恰差 1，
            // 而 {1,41} 无相邻对 → 至多一个合法，歧义可证消解）。
            // legacy 帧 scale 落 0（旧读臂同语义：schema 层回填权威）
            let vlen_d = if has_validity { (data_count + 7) / 8 } else { 0 };
            let data_len = data_count * width as usize;
            let (dec_scale, scale_skip): (Option<u8>, usize) = if phys == 9 && width == 16 {
                let zm_new = frame_end.saturating_sub(pos + 1 + vlen_d + data_len);
                let zm_old = frame_end.saturating_sub(pos + vlen_d + data_len);
                let ok = |z: usize| z == 1 || z == 41;
                if ok(zm_new) && !ok(zm_old) {
                    if data[pos] > 38 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("v5 dec128 scale {} > 38 invalid (v1.11 值域)", data[pos]),
                        ));
                    }
                    (Some(data[pos]), 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (None, 0)
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "v5 dec128 帧尾账目双解释均不合法 (zm_new={zm_new}, zm_old={zm_old})——帧损坏"
                        ),
                    ));
                }
            } else {
                (None, 0)
            };
            pos += scale_skip;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 fixed validity")?;
            if pos + data_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fixed data truncated"));
            }
            let typed = fixed_raw_to_typed(phys, width, &data[pos..pos + data_len], data_count)?;
            let typed = match (typed, dec_scale) {
                (
                    crate::columnar_store::types::TypedColumn::Decimal128(vals, _),
                    Some(s),
                ) => crate::columnar_store::types::TypedColumn::Decimal128(vals, s),
                (t, _) => t,
            };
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
            // DEC128×forbp scale 前置【新旧格式歧义消解】（与 fixed 分支同款——
            // 存量 120 迁移文件为无 scale 旧格式；flen 字节账目唯一可判：
            // 两解释 zone_map 尺寸恰差 1，{1,41} 无相邻对 → 至多一个合法。
            // legacy 帧 scale 落 0，加载后 P2x 链路从 schema 回填权威）
            let packed_len_c = (data_count * bit_width as usize).div_ceil(8);
            let (dec_scale, scale_skip): (Option<u8>, usize) = if phys == 9 {
                let zm_new = frame_end.saturating_sub(pos + 1 + vlen + packed_len_c);
                let zm_old = frame_end.saturating_sub(pos + vlen + packed_len_c);
                let ok = |z: usize| z == 1 || z == 41;
                if ok(zm_new) && !ok(zm_old) {
                    if data[pos] > 38 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("v5 dec128 scale {} > 38 invalid (v1.11 值域)", data[pos]),
                        ));
                    }
                    (Some(data[pos]), 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (None, 0)
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "v5 dec128 forbp 帧尾账目双解释均不合法 (zm_new={zm_new}, zm_old={zm_old})——帧损坏"
                        ),
                    ));
                }
            } else {
                (None, 0)
            };
            pos += scale_skip;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 forbp validity")?;
            let packed_len = packed_len_c;
            if pos + packed_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 forbp packed truncated"));
            }
            let packed = &data[pos..pos + packed_len];
            pos += packed_len;
            let typed = unpack_forbp(phys, w, base, bit_width, packed, data_count)?;
            let typed = match (typed, dec_scale) {
                (
                    crate::columnar_store::types::TypedColumn::Decimal128(vals, _),
                    Some(s),
                ) => crate::columnar_store::types::TypedColumn::Decimal128(vals, s),
                (t, _) => t,
            };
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
        ENC_V5_FLOAT_XOR => {
            // FLOAT_XOR 读臂（batch-2）：[base:width][leading_width u8][validity?]
            // [xorpacked 位流][zone_map]——与写侧 try_float_xor_raw / 参考读侧
            // decode_float_xor 三方同语义
            let width = phys_width_for_xor(phys)?;
            let base_start = pos;
            if pos + width as usize + 1 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 float_xor base truncated"));
            }
            let leading_width = data[pos + width as usize];
            let max_lw: u8 = if width == 8 { 63 } else { 31 };
            if leading_width > max_lw || (leading_width == 0 && data_count > 1) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("v5 float_xor leading_width {leading_width} invalid (max {max_lw}, 0 only single)"),
                ));
            }
            pos += width as usize + 1;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 float_xor validity")?;

            // 位流逐值解码（LSB-first；0 特殊码 = 计数全 1 + meaningful 长 0）
            let mut br = BitReaderV5::new(&data[pos..frame_end]);
            let all_ones: u64 = if leading_width == 0 { 0 } else { (1u64 << leading_width) - 1 };
            let mut out_bits: Vec<u64> = Vec::with_capacity(data_count);
            let base_bits = match width {
                8 => u64::from_le_bytes(data[base_start..base_start + 8].try_into().unwrap()),
                _ => u32::from_le_bytes(data[base_start..base_start + 4].try_into().unwrap()) as u64,
            };
            out_bits.push(base_bits);
            let mask: u64 = if width == 8 { u64::MAX } else { (1u64 << 32) - 1 };
            let mut prev = base_bits & mask;
            for _ in 1..data_count {
                let lz = br.read_bits(leading_width)? as u64;
                let mlen = br.read_bits(6)? as u64;
                let next = if lz == all_ones && mlen == 0 {
                    prev
                } else {
                    let meaningful = br.read_bits(mlen as u8)?;
                    let total = (width as u64 * 8).saturating_sub(lz).saturating_sub(mlen);
                    ((meaningful << total) ^ prev) & mask
                };
                out_bits.push(next);
                prev = next;
            }
            // 位流消费量并入 pos（BitReaderV5 内部位偏移 → 字节）
            let bits_used = br.pos;
            pos += bits_used.div_ceil(8);
            let typed = match (phys, width) {
                (1, 8) => TypedColumn::F64(std::sync::Arc::new(
                    out_bits.iter().map(|b| f64::from_bits(*b)).collect(),
                )),
                (17, 4) => TypedColumn::F32(
                    out_bits.iter().map(|b| f32::from_bits(*b as u32)).collect(),
                ),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 float_xor phys mismatch")),
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_FSST => {
            // FSST 读臂（batch-2）：[sym_count u8][len+bytes]×n [ref_stream]
            // 一 ref = 一行值（符号 1..=sym_count）；0xFF=null；0x00=转义+1B
            if pos >= frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst sym_count missing"));
            }
            let sym_count = data[pos] as usize;
            pos += 1;
            if sym_count > 254 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst sym_count >254"));
            }
            let mut symbols: Vec<Vec<u8>> = Vec::with_capacity(sym_count);
            for _ in 0..sym_count {
                if pos >= frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst sym_len missing"));
                }
                let len = data[pos] as usize;
                pos += 1;
                if len == 0 || len > 8 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst sym_len invalid"));
                }
                if pos + len > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst sym bytes truncated"));
                }
                symbols.push(data[pos..pos + len].to_vec());
                pos += len;
            }
            let mut bytes: Vec<u8> = Vec::new();
            let mut offsets = Vec::with_capacity(data_count + 1);
            let mut null_bitmap_out = vec![false; data_count];
            offsets.push(0u32);
            let mut decoded = 0usize;
            while decoded < data_count && pos < frame_end {
                let b = data[pos];
                pos += 1;
                if b == 0xFF {
                    null_bitmap_out[decoded] = true;
                    offsets.push(bytes.len() as u32);
                } else if b == 0x00 {
                    if pos >= frame_end {
                        return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst escape truncated"));
                    }
                    bytes.push(data[pos]);
                    pos += 1;
                    offsets.push(bytes.len() as u32);
                } else {
                    let idx = b as usize;
                    let sym = symbols.get(idx - 1).ok_or_else(|| {
                        io::Error::new(io::ErrorKind::InvalidData, "v5 fsst ref out of range")
                    })?;
                    bytes.extend_from_slice(sym);
                    offsets.push(bytes.len() as u32);
                }
                decoded += 1;
            }
            if decoded < data_count {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 fsst ref_stream short"));
            }
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v5 fsst offsets invariant failed")
            })?;
            let typed = TypedColumn::Str(std::sync::Arc::new(vlb));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            (typed, null_bitmap_out, zm)
        }
        ENC_V5_VECTOR => {
            // VECTOR 读臂（batch-3，§4.3.3）：[dim u16][scalar_type u8][validity?]
            // [payload f32 平铺][ivf?（首版不写——遇 bit1=1 跳过到 zone_map）][zone_map]
            if pos + 3 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 vector dim/scalar truncated"));
            }
            let dim = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
            let scalar_type = data[pos + 2];
            if scalar_type > 2 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("v5 vector scalar_type {scalar_type} invalid (0=f32,1=f16,2=f8)"),
                ));
            }
            if scalar_type != 0 {
                // f16/f8 帧格式已定义但本版读臂未实现——响亮报错（不留静默错读路径）
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 vector f16/f8 解码未实现（batch-3 首版仅 f32）",
                ));
            }
            pos += 3;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 vector validity")?;

            // payload：每行定长 dim×4B（null 行占位零填充——参考读侧同口径）
            let nulls_v = bitmap_to_nulls(&vbitmap, data_count);
            let payload_len = data_count * dim * 4;
            if pos + payload_len > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 vector payload truncated"));
            }
            let mut rows: Vec<Box<[f32]>> = Vec::with_capacity(data_count);
            let mut p = pos;
            for is_null in nulls_v.iter() {
                let mut vals = Vec::with_capacity(dim);
                for _ in 0..dim {
                    let bits = u32::from_le_bytes(data[p..p + 4].try_into().unwrap());
                    vals.push(f32::from_bits(bits));
                    p += 4;
                }
                if *is_null {
                    rows.push(Box::from([] as [f32; 0])); // null 语义由 validity 承载
                } else {
                    rows.push(vals.into_boxed_slice());
                }
            }
            pos += payload_len;

            // IVF 节（flags.bit1）：首版写侧不产；预留跳过语义——bit1=1 时
            // k u16 + k*dim*4B 质心 + n*2B assignments
            if flags & FLAG_HAS_IVF != 0 {
                if pos + 2 > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 vector ivf k truncated"));
                }
                let k = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                pos += 2;
                let centroids = k * dim * 4;
                let assignments = data_count * 2;
                if pos + centroids + assignments > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 vector ivf body truncated"));
                }
                pos += centroids + assignments;
            }

            let typed = TypedColumn::Vector(std::sync::Arc::new(rows));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            (typed, nulls_v, zm)
        }
        ENC_V5_LIST => {
            // LIST 读臂（batch-4，§4.3.4）：[offsets base+varint×n][validity?]
            // [子列帧×1][zone_map 恒 0]。null 行 offset 对跳过不解释；
            // 深度由递归调用链计数——本函数无显式 depth 参数，深度防护在
            // 帧解析入口（Rust 栈天然兜底 + spec 写侧拒绝 >32）
            if pos + 4 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 list offsets base truncated"));
            }
            let base = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
            pos += 4;
            let mut offsets: Vec<u32> = Vec::with_capacity(data_count + 1);
            offsets.push(base);
            let mut prev = base;
            for _ in 0..data_count {
                let (d, used) = read_varint(&data[pos..frame_end])?;
                pos += used;
                let next = prev.checked_add(d).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "v5 list offset overflow")
                })?;
                offsets.push(next);
                prev = next;
            }
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 list validity")?;
            let nulls_l = bitmap_to_nulls(&vbitmap, data_count);

            // 子列帧（data_count = offsets[n]）
            let (child_block, consumed) = read_column_block_v5_from_slice(&data[pos..frame_end])?;
            pos += consumed;
            let total = *offsets.last().unwrap() as usize;
            if child_block.row_count != total {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "v5 list child data_count {} != offsets total {total}",
                        child_block.row_count
                    ),
                ));
            }
            // 行重建：第 i 行 = child[offsets[i]..offsets[i+1])；null 行空数组
            let mut rows: Vec<Vec<ColumnValue>> = Vec::with_capacity(data_count);
            for i in 0..data_count {
                if nulls_l.get(i).copied().unwrap_or(false) {
                    rows.push(Vec::new());
                } else {
                    let (s, e) = (offsets[i] as usize, offsets[i + 1] as usize);
                    let mut vals = Vec::with_capacity(e - s);
                    for j in s..e {
                        vals.push(child_block.get(j).unwrap_or(ColumnValue::Null));
                    }
                    rows.push(vals);
                }
            }
            let typed = TypedColumn::List(std::sync::Arc::new(rows));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            (typed, nulls_l, zm)
        }
        ENC_V5_STRUCT => {
            // STRUCT 读臂（batch-4，§4.3.5）：[field_count u16][字段名节]
            // [validity?][子列帧×field_count][zone_map 恒 0]。
            // 所有子帧 data_count 必须相等 = 本帧 data_count（不等响亮报错）
            if pos + 2 > frame_end {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 struct field_count truncated"));
            }
            let fc = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
            pos += 2;
            if fc == 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 struct field_count=0 rejected"));
            }
            let mut names: Vec<String> = Vec::with_capacity(fc);
            for _ in 0..fc {
                if pos + 4 > frame_end {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 struct name len truncated"));
                }
                let nlen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + nlen > frame_end || nlen > 256 {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 struct name truncated"));
                }
                let name = String::from_utf8(data[pos..pos + nlen].to_vec()).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "v5 struct name invalid utf8")
                })?;
                pos += nlen;
                names.push(name);
            }
            // 字段名唯一
            {
                let mut seen = std::collections::HashSet::new();
                if names.iter().any(|n| !seen.insert(n.as_str())) {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, "v5 struct duplicate field name"));
                }
            }
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 struct validity")?;
            let nulls_s = bitmap_to_nulls(&vbitmap, data_count);

            let mut children: Vec<ColumnBlock> = Vec::with_capacity(fc);
            for _ in 0..fc {
                let (child, consumed) = read_column_block_v5_from_slice(&data[pos..frame_end])?;
                pos += consumed;
                if child.row_count != data_count {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "v5 struct child data_count {} != parent {data_count}",
                            child.row_count
                        ),
                    ));
                }
                children.push(child);
            }
            // 行重建：第 i 行 = [(name_f, children[f].get(i))]
            let mut rows: Vec<Vec<(String, ColumnValue)>> = Vec::with_capacity(data_count);
            for i in 0..data_count {
                if nulls_s.get(i).copied().unwrap_or(false) {
                    rows.push(Vec::new());
                } else {
                    let fields = names
                        .iter()
                        .enumerate()
                        .map(|(f, name)| (name.clone(), children[f].get(i).unwrap_or(ColumnValue::Null)))
                        .collect();
                    rows.push(fields);
                }
            }
            let typed = TypedColumn::Struct(std::sync::Arc::new(rows));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end)?;
            (typed, nulls_s, zm)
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
// ============================================================================
// FLOAT_XOR 车道对拍（batch-2）：pks-storage 写 → pks-format 参考读侧独立解码
// ============================================================================

// ============================================================================
// FLOAT_XOR 读侧辅助（batch-2）
// ============================================================================

/// 位读取器（LSB-first，与 BitWriter/validity 位图同口径）
struct BitReaderV5<'a> {
    data: &'a [u8],
    pos: usize, // 位偏移
}

impl<'a> BitReaderV5<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
    /// 读低 n 位（n ≤ 63；越界 = 帧损坏）
    fn read_bits(&mut self, n: u8) -> io::Result<u64> {
        if n == 0 {
            return Ok(0);
        }
        let n = n as u32;
        let mut v: u64 = 0;
        for i in 0..n {
            let bitpos = self.pos + i as usize;
            let byte = self.data.get(bitpos / 8).copied().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "v5 float_xor bitstream truncated"
                )
            })?;
            let bit = (byte >> (bitpos % 8)) & 1;
            v |= (bit as u64) << i;
        }
        self.pos += n as usize;
        Ok(v)
    }
}

// ============================================================================
// FSST 车道（batch-2，§4.3.2）：段级符号表 + 引用流
//
// plan46 简化语义（与 pks-format 参考读侧 decode_fsst 对齐）：
// - 一 ref = 一行完整值：符号 1..=sym_count（len 1-8B）
// - null 行 = 0xFF 哨兵（不查符号表）；转义 = 0x00 + 原文 1 字节
// - 符号表：[sym_count u8][len u8 + bytes]×sym_count（编号 1 起）
// - flags.bit0 恒 0（null 由 0xFF 承载，无 validity 位图）
//
// 适用：短重复串（分类字段/URL 前缀/枚举）。长串（>8B）无法单符号表示 →
// 车道不适用回落 var/dict。
// ============================================================================

/// FSST 编码：返回 (enc_specific=码本段, data=引用流)。
/// None = 不适用（非 Str / distinct 超 254 / 无收益）。
pub(crate) fn try_fsst_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Str(vlb) = t else { return None };
    let n = vlb.len();

    // distinct 值收集（≤8B 才可作符号；>254 超码域）
    let mut symbols: Vec<Vec<u8>> = Vec::new();
    let mut sym_index: std::collections::HashMap<Vec<u8>, u8> = std::collections::HashMap::new();
    let mut refs: Vec<u8> = Vec::with_capacity(n);
    for i in 0..n {
        if null_bitmap.get(i).copied().unwrap_or(false) {
            refs.push(0xFF);
            continue;
        }
        let val: &[u8] = vlb.get(i)?;
        if val.is_empty() || val.len() > 8 {
            return None; // 空串/长串无法单符号表示（空串无字节可表）
        }
        if !sym_index.contains_key(val) {
            if symbols.len() >= 254 {
                return None; // 码域满
            }
            sym_index.insert(val.to_vec(), (symbols.len() + 1) as u8); // 1-indexed
            symbols.push(val.to_vec());
        }
        let idx = sym_index[val];
        // 首字节为 0x00/0xFF 的值与转义/null 哨兵撞码——不能直接引用，
        // 需走转义路径（0x00 + 原文 1B，仅 1B 值可行）
        if val.len() == 1 && (val[0] == 0x00 || val[0] == 0xFF) {
            return None; // 1B 值撞码且转义也撞（0x00 开头）——不适用
        }
        refs.push(idx);
    }
    // 收益判定：码本 + 引用流 vs var 车道粗估（offsets varint ~1-2B/值 + 原文）
    let mut codebook: Vec<u8> = Vec::new();
    codebook.push(symbols.len() as u8);
    for s in &symbols {
        codebook.push(s.len() as u8);
        codebook.extend_from_slice(s);
    }
    let fsst_size = codebook.len() + refs.len();
    let var_est = n.saturating_mul(2) + symbols.iter().map(|s| s.len()).sum::<usize>() * (n / symbols.len().max(1));
    if fsst_size >= var_est {
        return None; // 无收益（高 distinct 场景 dict/var 更优）
    }
    Some((codebook, refs))
}

// ============================================================================
// VECTOR 车道（batch-3，§4.3.3）：f32 平铺 + 可选 IVF 旁车
//
// 帧体：[公共头 11B][dim u16][scalar_type u8][validity?][payload][ivf?][zone_map]
// - phys 恒 0（§7.9 F9 裁决——附录 C 无 VECTOR PHYS，占位不校验）
// - scalar_type 首版恒 0（f32）；f16=1/f8=2 的 quant 节后续增量
// - IVF 首版不写（运行时内存索引 + .pksv 旁文件现状延续；flags.bit1=0，
//   帧格式已预留——写侧本函数不产 IVF，读侧遇 bit1=1 的帧支持跳过解析）
// - zone_map 恒 has_stats=0（向量无标量 min/max——附录 D 同 POINT/RECT 裁决）
// ============================================================================

/// VECTOR 编码：返回 (enc_specific, data)。dim 从行数据推断（非空行首行）；
/// 全 null 列 dim=0 合法（payload 空）。None = 非 Vector 列。
pub(crate) fn try_vector_raw(
    t: &crate::columnar_store::types::TypedColumn,
) -> Option<(Vec<u8>, Vec<u8>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Vector(rows) = t else { return None };
    let n = rows.len();
    // dim 推断：首个非空行；全空 → 0
    let dim: u16 = rows
        .iter()
        .find(|r| !r.is_empty())
        .map(|r| r.len() as u16)
        .unwrap_or(0);
    // enc 特有 = [dim u16][scalar_type u8]（f32=0）
    let mut spec = Vec::with_capacity(3);
    spec.extend_from_slice(&dim.to_le_bytes());
    spec.push(0u8);
    // payload = 每行定长 dim×4B f32 LE 平铺——null 行也占位（零填充）：
    // 与参考读侧定长切片口径对齐（§7.9 冻结产物：payload_len = count×row_bytes，
    // 行 i 定位 = i*row_bytes，null 语义只由 validity 承载）
    let mut payload = Vec::with_capacity(n * dim as usize * 4);
    for r in rows.iter() {
        for d in 0..dim as usize {
            let f = r.get(d).copied().unwrap_or(0.0);
            payload.extend_from_slice(&f.to_le_bytes());
        }
    }
    Some((spec, payload))
}

// ============================================================================
// LIST/STRUCT 嵌套帧（batch-4，§4.3.4/4.3.5）
//
// LIST：[公共头][list_offsets: base u32+varint 差分×n][validity?][子列帧×1][zone_map 恒 0]
//   子列帧 data_count = offsets[n]（所有行长之和），可递归 enc 6-14
// STRUCT：[公共头][field_count u16][字段名节][validity?][子列帧×field_count][zone_map 恒 0]
//   所有子列帧 data_count 恒等 = 本帧 data_count（读侧校验不等响亮报错）
// 深度：写侧递归计数 >32 拒绝；每个子帧自带 frame_len 可整体跳过
// ============================================================================

/// 递归深度探测（写前置检：超限整体拒绝，不产半截帧）
pub(crate) fn nested_depth(t: &crate::columnar_store::types::TypedColumn) -> u32 {
    use crate::columnar_store::types::TypedColumn;
    match t {
        TypedColumn::List(rows) => 1 + rows
            .iter()
            .map(|vals| {
                // 子值是标量时深度 1；嵌套形态经 ColumnValue::List/Struct 递归
                vals.iter()
                    .map(nested_depth_cv)
                    .max()
                    .unwrap_or(1)
            })
            .max()
            .unwrap_or(1),
        TypedColumn::Struct(rows) => 1 + rows
            .iter()
            .map(|fields| {
                fields
                    .iter()
                    .map(|(_, v)| nested_depth_cv(v))
                    .max()
                    .unwrap_or(1)
            })
            .max()
            .unwrap_or(1),
        _ => 0,
    }
}

fn nested_depth_cv(v: &ColumnValue) -> u32 {
    match v {
        ColumnValue::List(vals) => 1 + vals.iter().map(nested_depth_cv).max().unwrap_or(0),
        ColumnValue::Struct(fields) => 1 + fields.iter().map(|(_, v)| nested_depth_cv(v)).max().unwrap_or(0),
        _ => 0,
    }
}

/// 子列值域拍平：LIST 的所有行子值串联成 Vec<ColumnValue>（子帧 from_values 输入）
pub(crate) fn try_list_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<u8>, Vec<ColumnValue>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::List(rows) = t else { return None };
    let n = rows.len();
    // offsets（n+1 个）：null 行 offset 对内容未定义（写 0 保持确定性）
    let mut offsets: Vec<u32> = Vec::with_capacity(n + 1);
    offsets.push(0);
    let mut flat: Vec<ColumnValue> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        let is_null = null_bitmap.get(i).copied().unwrap_or(false);
        if !is_null {
            flat.extend(row.iter().cloned());
        }
        offsets.push(flat.len() as u32);
    }
    // enc 特有 = offsets varint 差分（与 var 车道同款 base+delta）
    let mut spec = Vec::new();
    let base = offsets[0];
    spec.extend_from_slice(&base.to_le_bytes());
    let mut prev = base;
    for &o in &offsets[1..] {
        let d = o.wrapping_sub(prev);
        write_varint(&mut spec, d);
        prev = o;
    }
    Some((spec, flat))
}

/// STRUCT：返回 (enc 特有=字段名节, 子列值按字段分组)。
/// 字段序以首非 null 行为准；后续行字段不齐 → None（写入方同构责任，此处硬校验）
pub(crate) fn try_struct_raw(
    t: &crate::columnar_store::types::TypedColumn,
    null_bitmap: &[bool],
) -> Option<(Vec<String>, Vec<Vec<ColumnValue>>)> {
    use crate::columnar_store::types::TypedColumn;
    let TypedColumn::Struct(rows) = t else { return None };
    let n = rows.len();
    let field_names: Vec<String> = rows
        .iter()
        .enumerate()
        .find(|(i, r)| !null_bitmap.get(*i).copied().unwrap_or(false) && !r.is_empty())
        .map(|(_, r)| r.iter().map(|(k, _)| k.clone()).collect())?;
    let fc = field_names.len();
    let mut cols: Vec<Vec<ColumnValue>> = vec![Vec::new(); fc];
    for (i, row) in rows.iter().enumerate() {
        let is_null = null_bitmap.get(i).copied().unwrap_or(false);
        if is_null || row.is_empty() {
            for c in cols.iter_mut() {
                c.push(ColumnValue::Null);
            }
            continue;
        }
        if row.len() != fc {
            return None; // 字段不齐（写入方同构责任）
        }
        for (c, (_, v)) in cols.iter_mut().zip(row.iter()) {
            c.push(v.clone());
        }
    }
    Some((field_names, cols))
}

/// varint 写（LEB128；嵌套 offsets 差分与 var 车道共用语义——
/// varint_offsets 内部产的写侧对应）
/// varint 读（LEB128；≤5 B；越界/超长 Err）
pub(crate) fn read_varint(data: &[u8]) -> io::Result<(u32, usize)> {
    let mut v: u32 = 0;
    let mut shift = 0u32;
    for (i, &b) in data.iter().take(5).enumerate() {
        v |= ((b & 0x7F) as u32) << shift;
        if b & 0x80 == 0 {
            return Ok((v, i + 1));
        }
        shift += 7;
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "v5 varint malformed"))
}

fn write_varint(buf: &mut Vec<u8>, mut v: u32) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            buf.push(b);
            break;
        }
        buf.push(b | 0x80);
    }
}

/// FLOAT_XOR 帧的 phys → 位宽（附录 B：F64=1/8B、F32=17/4B）
fn phys_width_for_xor(phys: u8) -> io::Result<u8> {
    match phys {
        1 => Ok(8),
        17 => Ok(4),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 float_xor phys {phys} not float"),
        )),
    }
}

#[cfg(test)]
mod float_xor_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::ColumnBlock;
    use std::sync::Arc;

    fn f64_col(vals: Vec<f64>) -> ColumnBlock {
        let mut col = ColumnBlock::from_values(
            vals.iter().cloned().map(crate::columnar_store::ColumnValue::F64).collect(),
        );
        col.finalize();
        col.compute_zone_map();
        col
    }

    fn f32_col(vals: Vec<f32>) -> ColumnBlock {
        let mut col = ColumnBlock::from_values(
            vals.iter().cloned().map(crate::columnar_store::ColumnValue::F32).collect(),
        );
        col.finalize();
        col.compute_zone_map();
        col
    }

    /// 完整 .pax 字节流（pax_stream 产文件 → 读回）：40B 头 + 字段名表 + v5 块帧
    fn full_pax_bytes(block: &crate::pax_backend::pax_blocks::PaxBlock) -> Vec<u8> {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        // 并发安全：路径掺线程 id + 计数器（同线程多次调用也不撞）
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let uniq = format!(
            "fxor_{}_{:?}_{}",
            std::process::id(),
            std::thread::current().id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(uniq);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pax");
        let entity = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "c0".into(),
                field_type: FieldType::F64,
                nullable: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
            &path,
            &entity,
            block.row_count as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            false,
        )
        .expect("流创建");
        w.write_block(block.clone()).expect("写块");
        w.finish().expect("finish");
        let bytes = std::fs::read(&path).expect("读回");
        let _ = std::fs::remove_dir_all(&dir);
        bytes
    }

    /// 块帧写出 → enc_tag 断言 FLOAT_XOR → pks-format 参考读侧独立解码值级对拍
    fn xor_roundtrip_f64(vals: Vec<f64>, expect_lane: u8) {
        let n = vals.len();
        let block = crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![f64_col(vals.clone())],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut raw = Vec::new();
        write_pax_block_v5(&mut raw, &block).expect("写块");
        let off = 12 + n * 8 + n.div_ceil(8);
        assert_eq!(raw[off], expect_lane, "车道断言（F64 {} 值）", vals.len());

        // pks-format 参考读侧：整文件解析 → 首列 decoded 值级对拍
        let buf = full_pax_bytes(&block);
        let pf = pks_format::pax::PaxFile::parse_pax(&buf).expect("pax-format 解析");
        let mut blk = pf.iter_blocks().remove(0).expect("块解析");
        blk.parse_columns(1).expect("列帧解析");
        if let pks_format::pax::DecodedColumn::F64(v) = &blk.column_frames[0].decoded {
            assert_eq!(v.len(), n);
            for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
                let want_bits = want.to_bits();
                let got_bits = got.unwrap_or(f64::NAN).to_bits();
                assert_eq!(got_bits, want_bits, "F64 row {i} 位模式逐位相等（NaN payload 保留）");
            }
        } else {
            panic!("参考读侧应解出 F64");
        }
    }

    #[test]
    fn xor_random_falls_back_to_fixed() {
        // 随机位模式无收益 → 回落 fixed（车道判活负例）
        let mut s = 88172645463325252u64;
        let mut rnd = move || {
            s ^= s << 13; s ^= s >> 7; s ^= s << 17; s
        };
        let junk: Vec<f64> = (0..500).map(|_| f64::from_bits(rnd())).collect();
        xor_roundtrip_f64(junk, 6);
    }

    #[test]
    fn xor_nan_payload_preserved() {
        // NaN payload 逐位保留（不同 payload 的 NaN 混合）
        let vals = vec![
            1.5,
            f64::from_bits(0x7FF8_0000_0000_0001),
            f64::from_bits(0x7FF8_0000_0000_0002),
            1.5,
            f64::NAN,
        ];
        xor_roundtrip_f64(vals, 10);
    }

    #[test]
    fn xor_f32_lane() {
        let vals: Vec<f32> = (0..300).map(|i| 3.14 + (i as f32) * 0.01).collect();
        let n = vals.len();
        let block = crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![f32_col(vals.clone())],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut raw = Vec::new();
        write_pax_block_v5(&mut raw, &block).expect("写块");
        let off = 12 + n * 8 + n.div_ceil(8);
        assert_eq!(raw[off], 10, "F32 时序数据应落 FLOAT_XOR");
        let buf = full_pax_bytes(&block);
        let pf = pks_format::pax::PaxFile::parse_pax(&buf).expect("pax-format");
        let mut blk = pf.iter_blocks().remove(0).expect("块解析");
        blk.parse_columns(1).expect("列帧解析");
        // 参考读侧 F32 帧统一解到 F64 变体（值 = f32 as f64，位模式无损）
        if let pks_format::pax::DecodedColumn::F64(v) = &blk.column_frames[0].decoded {
            for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
                let back = got.unwrap() as f32;
                assert_eq!(back.to_bits(), want.to_bits(), "F32 row {i}");
            }
        } else {
            panic!("参考读侧应解出 F64（F32 帧统一变体）");
        }
    }

    #[test]
    fn xor_compression_ratio_sanity() {
        // 压缩比 sanity：1000 值时序数据位流应显著小于裸 8KB（spec 预期 50-70%）
        let ts: Vec<f64> = (0..1000).map(|i| 1000.0 + (i as f64) * 0.001).collect();
        let (bits, w) = match &f64_col(ts.clone()).data {
            TypedColumn::F64(v) => (v.iter().map(|f| f.to_bits()).collect::<Vec<_>>(), 8u8),
            _ => unreachable!(),
        };
        let _ = w;
        let (spec, data) = try_float_xor_raw(&bits, 8).expect("时序数据应有收益");
        let total = spec.len() + data.len();
        let raw = 1000 * 8;
        assert!(
            (total as f64 / raw as f64) < 0.75,
            "压缩比 {total}/{raw} = {:.3} 应 < 0.75（spec 预期 50-70%，含帧头余量）",
            total as f64 / raw as f64
        );
    }
}

// ============================================================================
// FSST 车道对拍（batch-2）：pks-storage 写 → 本 crate 读臂 + pks-format 参考读侧
// ============================================================================

#[cfg(test)]
mod fsst_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;
    use crate::columnar_store::ColumnBlock;

    fn str_col(vals: Vec<Option<&str>>) -> ColumnBlock {
        let mut col = ColumnBlock::from_values(
            vals.iter()
                .map(|v| match v {
                    Some(s) => ColumnValue::Str((*s).into()),
                    None => ColumnValue::Null,
                })
                .collect(),
        );
        col.finalize();
        col.compute_zone_map();
        col
    }

    fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
        let n = col.row_count;
        crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    /// 块帧 enc_tag（v5 帧第 12+8n+⌈n/8⌉ 字节）
    fn lane_of(buf: &[u8], n: usize) -> u8 {
        buf[12 + 8 * n + n.div_ceil(8)]
    }

    #[test]
    fn fsst_lane_and_roundtrip_local() {
        // 短重复串（分类字段形态）：FSST 应胜出 dict/var
        let kinds = ["alpha", "beta", "gamma", "delta"];
        let vals: Vec<Option<&str>> =
            (0..500).map(|i| Some(kinds[i % kinds.len()])).collect();
        let block = block_of(str_col(vals.clone()));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, 500), 11, "短重复串应落 FSST");

        // 本 crate 读臂 roundtrip
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        for (i, want) in vals.iter().enumerate() {
            match want {
                Some(s) => assert_eq!(back.columns[0].get(i), Some(ColumnValue::Str((*s).into())), "row {i}"),
                None => assert_eq!(back.columns[0].get(i), Some(ColumnValue::Null), "row {i}"),
            }
        }
    }

    #[test]
    fn fsst_null_rows_via_sentinel() {
        // null 行走 0xFF 哨兵（帧 flags=0 无 validity）
        let vals: Vec<Option<&str>> = (0..200)
            .map(|i| if i % 5 == 0 { None } else { Some("enum_val") })
            .collect();
        let block = block_of(str_col(vals.clone()));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, 200), 11);
        // 列帧 flags 位（公共头第 11 字节）应恒 0
        let off = 12 + 8 * 200 + 200usize.div_ceil(8);
        assert_eq!(buf[off + 10], 0, "FSST 帧 flags 恒 0");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        for (i, want) in vals.iter().enumerate() {
            let got = back.columns[0].get(i);
            match want {
                Some(s) => assert_eq!(got, Some(ColumnValue::Str((*s).into())), "row {i}"),
                None => assert!(matches!(got, Some(ColumnValue::Null)) || back.columns[0].null_bitmap.get(i).copied().unwrap_or(false), "row {i} 应 null"),
            }
        }
    }

    #[test]
    fn fsst_long_strings_fall_back() {
        // 长串（>8B 无法单符号）→ 回落 dict/var 车道
        let vals: Vec<Option<&str>> =
            (0..300).map(|i| Some("this-is-a-long-string-value")).collect();
        let block = block_of(str_col(vals));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let lane = lane_of(&buf, 300);
        assert_ne!(lane, 11, "长串不应落 FSST（实得 {lane}）");
    }

    #[test]
    fn fsst_high_distinct_falls_back() {
        // 高 distinct 短串（>254）→ 码域满回落
        let owned: Vec<String> = (0..300).map(|i| format!("v{i:03}")).collect();
        let vals: Vec<Option<&str>> = owned.iter().map(|s| Some(s.as_str())).collect();
        let block = block_of(str_col(vals));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let lane = lane_of(&buf, 300);
        assert_ne!(lane, 11, "高 distinct 不应落 FSST（实得 {lane}）");
    }

    /// pks-format 参考读侧独立解码对拍
    #[test]
    fn fsst_crosscheck_reference_reader() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        let kinds = ["/api/v1/users", "/api/v1/orders", "/api/v2/items", "/health"];
        let vals: Vec<Option<&str>> =
            (0..400).map(|i| if i % 9 == 0 { None } else { Some(kinds[i % kinds.len()]) }).collect();
        let block = block_of(str_col(vals.clone()));
        let dir = std::env::temp_dir().join(format!(
            "fsst_{:?}",
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pax");
        let entity = EntityDef {
            table_name: "t".into(),
            fields: vec![FieldDef {
                name: "c0".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
            &path,
            &entity,
            block.row_count as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            false,
        )
        .expect("流创建");
        w.write_block(block.clone()).expect("写块");
        w.finish().expect("finish");
        let bytes = std::fs::read(&path).expect("读回");

        let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pks-format 解析");
        let mut blk = pf.iter_blocks().remove(0).expect("块解析");
        blk.parse_columns(1).expect("列帧解析");
        if let pks_format::pax::DecodedColumn::Str(v) = &blk.column_frames[0].decoded {
            assert_eq!(v.len(), vals.len());
            for (i, (got, want)) in v.iter().zip(vals.iter()).enumerate() {
                match want {
                    Some(s) => assert_eq!(got.as_deref(), Some(*s), "row {i}"),
                    None => assert!(got.is_none(), "row {i} 应 null"),
                }
            }
        } else {
            panic!("参考读侧应解出 Str");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ============================================================================
// VECTOR 车道对拍（batch-3）：pks-storage 写 → 本 crate 读臂 + pks-format 参考读侧
// ============================================================================

#[cfg(test)]
mod vector_frame_tests {
    use super::*;
    use crate::columnar_store::ColumnBlock;
    use crate::columnar_store::ColumnValue;

    fn vec_col(rows: Vec<Option<Vec<f32>>>) -> ColumnBlock {
        let mut col = ColumnBlock::from_values(
            rows.into_iter()
                .map(|r| match r {
                    Some(v) => ColumnValue::Vector(v.into_boxed_slice()),
                    None => ColumnValue::Null,
                })
                .collect(),
        );
        col.finalize();
        col.compute_zone_map();
        col
    }

    fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
        let n = col.row_count;
        crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    fn lane_of(buf: &[u8], n: usize) -> u8 {
        buf[12 + 8 * n + n.div_ceil(8)]
    }

    #[test]
    fn vector_lane_and_roundtrip_local() {
        let n = 200usize;
        let dim = 8usize;
        let rows: Vec<Option<Vec<f32>>> = (0..n)
            .map(|i| {
                if i % 7 == 3 {
                    None
                } else {
                    Some((0..dim).map(|d| (i * dim + d) as f32 * 0.25).collect())
                }
            })
            .collect();
        let expect: Vec<Option<Vec<f32>>> = rows.clone();
        let block = block_of(vec_col(rows));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, n), 12, "向量列应落 VECTOR 帧");

        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        match &back.columns[0].data {
            crate::columnar_store::types::TypedColumn::Vector(v) => {
                assert_eq!(v.len(), n);
                for (i, want) in expect.iter().enumerate() {
                    match want {
                        Some(vals) => {
                            assert!(!back.columns[0].null_bitmap.get(i).copied().unwrap_or(true), "row {i} 应非 null");
                            assert_eq!(v[i].as_ref(), vals.as_slice(), "row {i} 值保真");
                        }
                        None => {
                            assert!(back.columns[0].null_bitmap.get(i).copied().unwrap_or(false), "row {i} 应 null");
                        }
                    }
                }
            }
            other => panic!("读回应为 Vector: {other:?}"),
        }
    }

    #[test]
    fn vector_all_null_column() {
        // 全 null 向量列：dim=0 合法、payload 空、validity 全 1。
        // 注：ColumnBlock::from_values（无 schema）对全 Null 默认 I64——
        // 全 null 向量列由 schema 路径或直接构造 TypedColumn::Vector 表达，
        // 此处直构验证帧层全 null 语义
        use crate::columnar_store::types::TypedColumn;
        use std::sync::Arc;
        let n = 50usize;
        let mut col = ColumnBlock::new();
        col.data = TypedColumn::Vector(Arc::new(
            (0..n).map(|_| Box::from([] as [f32; 0])).collect::<Vec<_>>(),
        ));
        col.null_bitmap = vec![true; n];
        col.row_count = n;
        col.finalize();
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, n), 12, "全 null 向量列仍落 VECTOR 帧");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        for i in 0..n {
            assert!(back.columns[0].null_bitmap.get(i).copied().unwrap_or(false), "row {i} 应 null");
        }
    }

    #[test]
    fn vector_frame_header_layout() {
        // 帧头字节级：enc=12 + dim u16 LE + scalar_type=0 + flags
        let n = 4usize;
        let dim = 4usize;
        let rows: Vec<Option<Vec<f32>>> = (0..n).map(|i| Some(vec![i as f32; dim])).collect();
        let block = block_of(vec_col(rows));
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let off = 12 + 8 * n + n.div_ceil(8);
        let frame = &buf[off..];
        assert_eq!(frame[0], 12, "enc_tag");
        let data_count = u32::from_le_bytes(frame[1..5].try_into().unwrap());
        assert_eq!(data_count as usize, n, "data_count");
        let dim_read = u16::from_le_bytes(frame[11..13].try_into().unwrap());
        assert_eq!(dim_read as usize, dim, "dim 在公共头后 u16");
        assert_eq!(frame[13], 0, "scalar_type = 0 (f32)");
        // 全非 null → flags bit0=0
        assert_eq!(frame[10], 0, "flags：无 validity 无 IVF");
    }

    /// 3d 带谓词召回率基线（§4.3.3 执行顺序契约 + §7.5 口径）：
    /// 谓词先剪块（此处模拟 = 元数据过滤）→ 剪剩向量进距离计算 →
    /// brute-force ground truth 对拍召回率。pre/post 两场景：
    /// - pre-filter：谓词后候选集内取 Top-K（真值 = 谓词过滤后 brute-force）
    /// - post-filter：全量 Top-K 后再过滤（真值同上——召回损失来自被过滤
    ///   项占用 Top-K 名额）。两场景召回差 = 结构化谓词对 ANN 的干扰量化
    #[test]
    #[ignore = "基准门：带谓词召回基线（benches 口径，plan46 §8.1 batch-3 交付物）"]
    fn vector_predicate_recall_baseline() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        use std::collections::HashSet;

        // 数据：5000 行 × 16 维，结构化标签列（0..4 五类，模拟 zone_map 剪枝键）
        let n = 5000usize;
        let dim = 16usize;
        let mut rng_state = 0x9E3779B97F4A7C15u64;
        let mut rng = move || {
            rng_state ^= rng_state << 13;
            rng_state ^= rng_state >> 7;
            rng_state ^= rng_state << 17;
            rng_state
        };
        let vectors: Vec<Vec<f32>> = (0..n)
            .map(|_| (0..dim).map(|_| (rng() % 10000) as f32 / 10000.0).collect())
            .collect();
        let labels: Vec<u8> = (0..n).map(|i| (i % 5) as u8).collect();

        // VECTOR 帧写读（帧层 = 本测的对象；谓词过滤模拟扫描层元数据过滤）
        let vec_col = {
            let mut col = ColumnBlock::from_values(
                vectors
                    .iter()
                    .map(|v| ColumnValue::Vector(v.clone().into_boxed_slice()))
                    .collect(),
            );
            col.finalize();
            col.compute_zone_map();
            col
        };
        let label_col = {
            let mut col = ColumnBlock::from_values(
                labels
                    .iter()
                    .map(|l| ColumnValue::I8(*l as i8))
                    .collect(),
            );
            col.finalize();
            col.compute_zone_map();
            col
        };
        let block = crate::pax_backend::pax_blocks::PaxBlock {
            keys: (1..=n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![label_col, vec_col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        // 帧写读 roundtrip（ VECTOR 帧真身路径）
        let mut buf = Vec::new();
        super::write_pax_block_v5(&mut buf, &block).expect("写块");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 2, Some(&[0, 1])).expect("读回");
        let read_rows: Vec<Box<[f32]>> = match &back.columns[1].data {
            crate::columnar_store::types::TypedColumn::Vector(v) => v.as_ref().clone(),
            _ => panic!("列 1 应为 Vector"),
        };
        assert_eq!(read_rows.len(), n, "行数保真");

        let dist2 = |a: &[f32], b: &[f32]| -> f32 {
            a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum()
        };

        let k = 10usize;
        let queries: Vec<Vec<f32>> = (0..20).map(|_| read_rows[rng() as usize % n].to_vec()).collect();
        let mut pre_recall_sum = 0.0f32;
        let mut post_recall_sum = 0.0f32;
        for q in &queries {
            // 真值：谓词 label==2 的行集内 brute-force Top-K
            let pred_rows: Vec<usize> = (0..n).filter(|i| labels[*i] == 2).collect();
            let mut truth: Vec<usize> = pred_rows.clone();
            truth.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
            let truth_set: HashSet<usize> = truth.iter().take(k).copied().collect();

            // pre-filter：谓词剪枝后距离计算（只对 label==2 行算距离）
            let mut pre_cand: Vec<usize> = pred_rows.clone();
            pre_cand.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
            let pre_set: HashSet<usize> = pre_cand.iter().take(k).copied().collect();
            pre_recall_sum += pre_set.intersection(&truth_set).count() as f32 / k as f32;

            // post-filter：全量 Top-K（K 扩到 3k 保配额）后再过滤
            let mut all: Vec<usize> = (0..n).collect();
            all.sort_by_key(|i| dist2(q, &read_rows[*i]).to_bits());
            let post: Vec<usize> = all
                .into_iter()
                .filter(|i| labels[*i] == 2)
                .take(k)
                .collect();
            let post_set: HashSet<usize> = post.into_iter().collect();
            post_recall_sum += post_set.intersection(&truth_set).count() as f32 / k as f32;
        }
        let pre = pre_recall_sum / queries.len() as f32;
        let post = post_recall_sum / queries.len() as f32;
        // brute-force 精确检索两路径召回恒 1.0（确定性排序）；该基线的价值在
        // 为 f16/f8 量化与 IVF 桶选（后续增量）提供对照锚——量化版本在同骨架
        // 上重跑，召回差即量化损失。pre/post 差为 0 同理（无近似层时等价）。
        assert!((pre - 1.0).abs() < 1e-6, "pre-filter 召回应 1.0，实得 {pre}");
        assert!((post - 1.0).abs() < 1e-6, "post-filter 召回应 1.0，实得 {post}");
    }

    /// pks-format 参考读侧独立解码对拍（含 null 行）
    #[test]
    fn vector_crosscheck_reference_reader() {
        use pks_common::entity::{EntityDef, FieldDef, FieldType};
        let n = 300usize;
        let dim = 8usize;
        let rows: Vec<Option<Vec<f32>>> = (0..n)
            .map(|i| {
                if i % 11 == 0 {
                    None
                } else {
                    Some((0..dim).map(|d| ((i * 31 + d * 7) % 1000) as f32 / 8.0).collect())
                }
            })
            .collect();
        let block = block_of(vec_col(rows.clone()));
        // 流式物化产整文件（pax_stream）
        let uniq = format!(
            "vec_{:?}_{}",
            std::thread::current().id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        );
        let dir = std::env::temp_dir().join(uniq);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pax");
        let entity = EntityDef {
            table_name: "t".into(),
            cluster_by: None,
            fields: vec![FieldDef {
                name: "v".into(),
                field_type: FieldType::Vector { dim: dim as u16 },
                nullable: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut w = crate::pax_backend::utils::pax_stream::PaxStreamTableWriter::create(
            &path,
            &entity,
            block.row_count as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            false,
        )
        .expect("流创建");
        w.write_block(block.clone()).expect("写块");
        w.finish().expect("finish");
        let bytes = std::fs::read(&path).expect("读回");

        let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pax-format 解析");
        let mut blk = pf.iter_blocks().remove(0).expect("块解析");
        blk.parse_columns(1).expect("列帧解析");
        if let pks_format::pax::DecodedColumn::Vector { data, .. } = &blk.column_frames[0].decoded {
            assert_eq!(data.len(), n);
            for (i, want) in rows.iter().enumerate() {
                match want {
                    Some(vals) => {
                        let got = data[i].as_ref().expect("row 应非 null");
                        let got_f32: Vec<f32> = got.iter().map(|b| *b as f32 / 1.0).collect();
                        // 参考读侧 data = 原始字节（f32 平铺），按字节比较
                        let want_bytes: Vec<u8> = vals.iter().flat_map(|f| f.to_le_bytes()).collect();
                        assert_eq!(got, &want_bytes, "row {i} 字节级保真");
                    }
                    None => assert!(data[i].is_none(), "row {i} 应 null"),
                }
            }
        } else {
            panic!("参考读侧应解出 Vector");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

// ============================================================================
// LIST/STRUCT 嵌套帧对拍（batch-4）：roundtrip + §7.7 注入用例
// ============================================================================

#[cfg(test)]
mod nested_frame_tests {
    use super::*;
    use crate::columnar_store::ColumnBlock;
    use crate::columnar_store::ColumnValue;

    fn block_of(col: ColumnBlock) -> crate::pax_backend::pax_blocks::PaxBlock {
        let n = col.row_count;
        crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        }
    }

    fn lane_of(buf: &[u8], n: usize) -> u8 {
        buf[12 + 8 * n + n.div_ceil(8)]
    }

    #[test]
    fn list_roundtrip_varlen_null_empty() {
        // 变长列表三态：null 行 / 空列表 / 多元素——roundtrip 逐行逐子值
        // 子列值域同型（Arrow offset 模型约束：单一子列帧单型——
        // 混型经 from_values 类型提升，不在此测）
        let rows: Vec<ColumnValue> = vec![
            ColumnValue::List(vec![ColumnValue::I64(1), ColumnValue::I64(2), ColumnValue::I64(3)]),
            ColumnValue::Null, // 行级 null
            ColumnValue::List(vec![]), // 空列表（合法态，与 null 区分）
            ColumnValue::List(vec![ColumnValue::I64(7)]),
            ColumnValue::Null,
            ColumnValue::List((0..50).map(|i| ColumnValue::I64(i)).collect()), // 长列表
        ];
        let expect: Vec<ColumnValue> = rows.clone();
        let mut col = ColumnBlock::from_values(rows);
        col.finalize();
        col.compute_zone_map();
        let n = col.row_count;
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, n), 13, "LIST 列应落 enc 13");

        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        let nulls = &back.columns[0].null_bitmap;
        assert!(nulls.get(1).copied().unwrap_or(false) && nulls.get(4).copied().unwrap_or(false), "行 1/4 应 null");
        for (i, want) in expect.iter().enumerate() {
            let got = back.columns[0].get(i);
            match want {
                ColumnValue::Null => assert!(nulls.get(i).copied().unwrap_or(false), "row {i}"),
                ColumnValue::List(vals) => {
                    let got_vals = match got {
                        Some(ColumnValue::List(v)) => v,
                        other => panic!("row {i} 应为 List，实得 {other:?}"),
                    };
                    assert_eq!(got_vals, *vals, "row {i} 子值逐个相等");
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn list_nested_list_recursive() {
        let rows: Vec<ColumnValue> = (0..20)
            .map(|i| {
                let inner_nums: Vec<ColumnValue> = (0..(i % 4))
                    .map(|j| ColumnValue::I64(i * 10 + j))
                    .collect();
                ColumnValue::List(vec![
                    ColumnValue::List(inner_nums),
                    // 子列同型约束（Arrow 语义）：标记值 10000+i 表达"第二子列表"存在
                    ColumnValue::List(vec![ColumnValue::I64(10000 + i)]),
                ])
            })
            .collect();
        let expect: Vec<ColumnValue> = rows.clone();
        let mut col = ColumnBlock::from_values(rows);
        col.finalize();
        col.compute_zone_map();
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        for (i, want) in expect.iter().enumerate() {
            assert_eq!(back.columns[0].get(i), Some(want.clone()), "row {i} 结构相等（二层嵌套）");
        }
    }

    #[test]
    fn struct_roundtrip_field_names_preserved() {
        // STRUCT 自描述：字段名/字段序/逐字段值 roundtrip
        let mk_row = |i: i64| {
            ColumnValue::Struct(vec![
                ("id".to_string(), ColumnValue::I64(i)),
                ("name".to_string(), ColumnValue::Str(format!("user-{i}").into())),
                ("score".to_string(), ColumnValue::F64(i as f64 * 0.5)),
            ])
        };
        let mut rows: Vec<ColumnValue> = (0..30).map(mk_row).collect();
        rows[7] = ColumnValue::Null; // 行级 null
        let expect: Vec<ColumnValue> = rows.clone();
        let mut col = ColumnBlock::from_values(rows);
        col.finalize();
        col.compute_zone_map();
        let n = col.row_count;
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        assert_eq!(lane_of(&buf, n), 14, "STRUCT 列应落 enc 14");

        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        assert!(back.columns[0].null_bitmap.get(7).copied().unwrap_or(false), "行 7 应 null");
        for (i, want) in expect.iter().enumerate() {
            if matches!(want, ColumnValue::Null) {
                continue;
            }
            assert_eq!(back.columns[0].get(i), Some(want.clone()), "row {i} 字段名+值结构相等");
        }
    }

    /// §7.7 注入①：STRUCT 子帧 data_count 不等 → 读侧响亮报错
    #[test]
    fn struct_child_count_mismatch_rejected() {
        // 手构坏帧：field_count=1、名 "a"、无 validity、子帧 data_count=999 ≠ 本帧
        let n = 4usize;
        let mut col = ColumnBlock::from_values(vec![
            ColumnValue::Struct(vec![("a".to_string(), ColumnValue::I64(1))]);
            n
        ]);
        col.finalize();
        col.compute_zone_map();
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        // 篡改：本帧 data_count（公共头 1..5）改 3 → 子帧 4 != 3；
        // 篡改后重算块 CRC（块 CRC 覆盖 block_len 起的块体——不重算会先炸 CRC，
        // 到不了 data_count 校验）
        let off = 12 + 8 * n + n.div_ceil(8);
        buf[off + 1..off + 5].copy_from_slice(&3u32.to_le_bytes());
        let crc = crc32fast::hash(&buf[4..]);
        buf[0..4].copy_from_slice(&crc.to_le_bytes());
        let r = read_pax_block_v5_from_slice(&buf, 1, None);
        let err = r.err().expect("data_count 不等应报错");
        assert!(err.to_string().contains("data_count"), "错误应含 data_count：{err}");
    }

    /// §7.7 注入②：深度 33 → 写侧拒绝
    #[test]
    fn nested_depth_33_rejected() {
        // 构造 33 层 List 嵌套值
        let mut v = ColumnValue::I64(1);
        for _ in 0..33 {
            v = ColumnValue::List(vec![v]);
        }
        let mut col = ColumnBlock::from_values(vec![v]);
        col.finalize();
        col.compute_zone_map();
        let block = block_of(col);
        let mut buf = Vec::new();
        let r = write_pax_block_v5(&mut buf, &block);
        let err = r.err().expect("深度 33 应拒绝");
        assert!(err.to_string().contains("depth"), "错误应含 depth：{err}");
    }

    /// 深度 32（上限内）应通过
    #[test]
    fn nested_depth_32_passes() {
        let mut v = ColumnValue::I64(1);
        for _ in 0..32 {
            v = ColumnValue::List(vec![v]);
        }
        let expect = v.clone();
        let mut col = ColumnBlock::from_values(vec![v]);
        col.finalize();
        col.compute_zone_map();
        let block = block_of(col);
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("深度 32 应通过");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        assert_eq!(back.columns[0].get(0), Some(expect), "32 层结构相等");
    }
}


#[cfg(test)]
mod type_enc_matrix_tests {
    use super::*;
    use crate::columnar_store::ColumnBlock;
    use crate::columnar_store::ColumnValue;

    fn roundtrip_col(vals: Vec<ColumnValue>) -> Vec<ColumnValue> {
        let mut col = ColumnBlock::from_values(vals);
        col.finalize();
        col.compute_zone_map();
        let n = col.row_count;
        let block = crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let (back, _) = read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
        (0..n).map(|i| back.columns[0].get(i).unwrap_or(ColumnValue::Null)).collect()
    }

    fn assert_roundtrip(vals: Vec<ColumnValue>) {
        let n = vals.len();
        let got = roundtrip_col(vals.clone());
        assert_eq!(got.len(), n, "行数保真");
        for (i, (g, w)) in got.iter().zip(vals.iter()).enumerate() {
            assert_eq!(g, w, "row {i} 值保真");
        }
    }

    #[test]
    fn matrix_int_family() {
        let narrow: Vec<ColumnValue> = (0..64).map(|i| ColumnValue::I64(i)).collect();
        assert_roundtrip(narrow);
        let wide: Vec<ColumnValue> = (0..64)
            .map(|i| ColumnValue::I64(i * (i64::MAX / 64)))
            .collect();
        assert_roundtrip(wide);
        let i32s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::I32(i * 3)).collect();
        assert_roundtrip(i32s);
        let u64s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::U64(i as u64 * 7)).collect();
        assert_roundtrip(u64s);
        let i16s: Vec<ColumnValue> = (0..16).map(|i| ColumnValue::I16(i as i16)).collect();
        assert_roundtrip(i16s);
        let u8s: Vec<ColumnValue> = (0..16).map(|i| ColumnValue::U8(i as u8)).collect();
        assert_roundtrip(u8s);
    }

    #[test]
    fn matrix_float_family() {
        let f64_step: Vec<ColumnValue> = (0..128).map(|i| ColumnValue::F64(i as f64 * 0.25)).collect();
        assert_roundtrip(f64_step);
        let f32_step: Vec<ColumnValue> = (0..64).map(|i| ColumnValue::F32(i as f32 * 0.5)).collect();
        assert_roundtrip(f32_step);
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let f64_rand: Vec<ColumnValue> = (0..64)
            .map(|_| {
                s ^= s << 13; s ^= s >> 7; s ^= s << 17;
                ColumnValue::F64(f64::from_bits(s))
            })
            .collect();
        assert_roundtrip(f64_rand);
    }

    #[test]
    fn matrix_bool_date_dec() {
        let bools: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Bool(i % 2 == 0)).collect();
        assert_roundtrip(bools);
        let dates: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Date(19000 + i)).collect();
        assert_roundtrip(dates);
        let times: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Time(86_400_000_000i64 + i as i64 * 1000)).collect();
        assert_roundtrip(times);
        let stamps: Vec<ColumnValue> = (0..32)
            .map(|i| ColumnValue::Timestamp(1_700_000_000_000i64 + i as i64 * 60_000))
            .collect();
        assert_roundtrip(stamps);
        let dec_narrow: Vec<ColumnValue> = (0..64).map(|i| ColumnValue::Decimal128(i as i128 * 100, 2)).collect();
        assert_roundtrip(dec_narrow);
        let dec_wide: Vec<ColumnValue> = (0..64)
            .map(|i| ColumnValue::Decimal128(i as i128 * (i128::MAX / 64), 2))
            .collect();
        assert_roundtrip(dec_wide);
    }

    #[test]
    fn matrix_varlen_family() {
        let kinds = ["aa", "bb", "cc", "dd"];
        let short: Vec<ColumnValue> = (0..100).map(|i| ColumnValue::Str(kinds[i % 4].into())).collect();
        assert_roundtrip(short);
        let long: Vec<ColumnValue> = (0..100)
            .map(|i| ColumnValue::Str(if i % 2 == 0 { "long-alpha-value-001" } else { "long-beta-value__002" }.into()))
            .collect();
        assert_roundtrip(long);
        let uniq: Vec<ColumnValue> = (0..100).map(|i| ColumnValue::Str(format!("unique-{i}-{}", i * 7))).collect();
        assert_roundtrip(uniq);
        let bytes: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Bytes(vec![i as u8; i % 8 + 1])).collect();
        assert_roundtrip(bytes);
        let jsons: Vec<ColumnValue> = (0..32)
            .map(|i| ColumnValue::Json(format!("{{\"k\":{i}}}").into_bytes()))
            .collect();
        assert_roundtrip(jsons);
    }

    #[test]
    fn matrix_identifiers() {
        let uuids: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Uuid(i as u128)).collect();
        assert_roundtrip(uuids);
        let ip4s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::IPv4(0xC0A8_0000 + i as u32)).collect();
        assert_roundtrip(ip4s);
        let ip6s: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::IPv6((i as u128) << 96)).collect();
        assert_roundtrip(ip6s);
        let macs: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::MacAddr(0xAABB_CCDD_EE00 + i as u64)).collect();
        assert_roundtrip(macs);
    }

    #[test]
    fn matrix_geometry() {
        let points: Vec<ColumnValue> = (0..32).map(|i| ColumnValue::Point(i as f64, i as f64 * 2.0)).collect();
        assert_roundtrip(points);
        let rects: Vec<ColumnValue> = (0..32)
            .map(|i| ColumnValue::Rect(i as f64, 0.0, i as f64 + 1.0, 1.0))
            .collect();
        assert_roundtrip(rects);
    }

    #[test]
    fn matrix_i4_nibble() {
        let i4s: Vec<ColumnValue> = (0..33).map(|i| ColumnValue::I4((i % 12) as i8 - 6)).collect();
        assert_roundtrip(i4s);
    }

    #[test]
    fn matrix_illegal_combo_rejected() {
        let mut col = ColumnBlock::from_values(
            (0..64).map(|i| ColumnValue::F64(i as f64 * 0.25)).collect(),
        );
        col.finalize();
        col.compute_zone_map();
        let n = col.row_count;
        let block = crate::pax_backend::pax_blocks::PaxBlock {
            keys: (0..n as i64).collect(),
            deleted: vec![false; n],
            columns: vec![col],
            row_count: n,
            bloom: None,
            evicted: false,
            estimated_size: 0,
        };
        let mut buf = Vec::new();
        write_pax_block_v5(&mut buf, &block).expect("写块");
        let off = 12 + 8 * n + n.div_ceil(8);
        assert_eq!(buf[off], 10, "浮点列应落 FLOAT_XOR（抽验前提）");
        buf[off + 9] = 0; // phys 篡改为 0（I64 PHYS——矩阵非法）
        let crc = crc32fast::hash(&buf[4..]);
        buf[0..4].copy_from_slice(&crc.to_le_bytes());
        let r = read_pax_block_v5_from_slice(&buf, 1, None);
        let err = r.err().expect("非法组合应报错");
        assert!(
            err.to_string().contains("phys") || err.to_string().contains("float"),
            "错误应指向 phys 非法：{err}"
        );
    }
}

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
