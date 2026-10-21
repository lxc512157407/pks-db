//! v5 列帧解码组（自 pax_io_v5.rs 1:1 下沉）：read/skip + validity + forbp 反打包。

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
use super::codec::phys_width_for_xor;
use super::codec::{BitReaderV5, read_varint};
use super::encode_aux::parse_zone_map_v5;
use super::lanes::V5_VAR_SEG_NS;
use super::lanes::with_v5_zstd;

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 frame header truncated",
        ));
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 frame truncated",
        ));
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 frame header truncated",
        ));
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "v5 frame_len invalid/truncated",
        ));
    }
    if flags & !(FLAG_HAS_VALIDITY | FLAG_VAR_ZSTD) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v5 flags {flags:#04x} has reserved bits set (possible corruption)"),
        ));
    }

    let has_validity = flags & FLAG_HAS_VALIDITY != 0;
    let vlen = if has_validity {
        data_count.div_ceil(8)
    } else {
        0
    };
    let frame_end = frame_len;
    // zone_map 起点 = frame_end - (1 或 41)——由数据消费后自然对齐，先解 enc 特有
    let mut pos = 11usize;

    let (typed, null_bitmap, zone_map) = match enc_tag {
        ENC_V5_FIXED => {
            if pos + 1 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fixed width truncated",
                ));
            }
            let width = data[pos];
            pos += 1;
            // DEC128（附录 C #9）scale 前置的【新旧格式歧义消解】（batch-4c-2
            // 修复引入"新格式含 scale"后，存量 120 迁移文件为旧格式无 scale——
            // flen 字节账目唯一可判：新旧两解释的 zone_map 尺寸恰差 1，
            // 而 {1,41} 无相邻对 → 至多一个合法，歧义可证消解）。
            // legacy 帧 scale 落 0（旧读臂同语义：schema 层回填权威）
            let vlen_d = if has_validity {
                (data_count + 7) / 8
            } else {
                0
            };
            let data_len = data_count * width as usize;
            let (dec_scale, scale_skip): (Option<u8>, usize) = if phys == 9 && width == 16 {
                let zm_new = frame_end.saturating_sub(pos + 1 + vlen_d + data_len);
                let zm_old = frame_end.saturating_sub(pos + vlen_d + data_len);
                let ok = |z: usize| z == 1 || z == 41;
                if ok(zm_new) && !ok(zm_old) {
                    if data[pos] > 38 {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            pks_common::i18n::msg("v5 dec128 scale {0} > 38 invalid (v1.11 range)", &[&data[pos].to_string()]),
                        ));
                    }
                    (Some(data[pos]), 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (None, 0)
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        pks_common::i18n::msg("v5 dec128 frame-tail accounting has no legal interpretation (zm_new={0}, zm_old={1}) — frame corrupt", &[&zm_new.to_string(), &zm_old.to_string()]),
                    ));
                }
            } else {
                (None, 0)
            };
            pos += scale_skip;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 fixed validity")?;
            if pos + data_len > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fixed data truncated",
                ));
            }
            let typed = fixed_raw_to_typed(phys, width, &data[pos..pos + data_len], data_count)?;
            let typed = match (typed, dec_scale) {
                (crate::columnar_store::types::TypedColumn::Decimal128(vals, _), Some(s)) => {
                    crate::columnar_store::types::TypedColumn::Decimal128(vals, s)
                }
                (t, _) => t,
            };
            pos += data_len;
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, dec_scale)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_FORBP => {
            let w = phys_width(phys)?;
            if pos + w + 1 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 forbp base truncated",
                ));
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
                            pks_common::i18n::msg("v5 dec128 scale {0} > 38 invalid (v1.11 range)", &[&data[pos].to_string()]),
                        ));
                    }
                    (Some(data[pos]), 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (None, 0)
                } else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        pks_common::i18n::msg("v5 dec128 forbp frame-tail accounting has no legal interpretation (zm_new={0}, zm_old={1}) — frame corrupt", &[&zm_new.to_string(), &zm_old.to_string()]),
                    ));
                }
            } else {
                (None, 0)
            };
            pos += scale_skip;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 forbp validity")?;
            let packed_len = packed_len_c;
            if pos + packed_len > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 forbp packed truncated",
                ));
            }
            let packed = &data[pos..pos + packed_len];
            pos += packed_len;
            let typed = unpack_forbp(phys, w, base, bit_width, packed, data_count, dec_scale)?;
            let typed = match (typed, dec_scale) {
                (crate::columnar_store::types::TypedColumn::Decimal128(vals, _), Some(s)) => {
                    crate::columnar_store::types::TypedColumn::Decimal128(vals, s)
                }
                (t, _) => t,
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, dec_scale)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_DICT => {
            if pos + 4 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 dict distinct truncated",
                ));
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
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 dict len truncated",
                    ));
                }
                let len = data[pos] as usize;
                pos += 1;
                if pos + len > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 dict bytes truncated",
                    ));
                }
                codebook.push(data[pos..pos + len].to_vec());
                pos += len;
            }
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 dict validity")?;
            if pos + data_count > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 dict codes truncated",
                ));
            }
            let codes = &data[pos..pos + data_count];
            pos += data_count;
            // 展开回 VarLenBuffer（与 v4 dict 读侧同款内存形态）。
            // 二十八期：两遍展开——第一遍量总字节（纯码本查长，无写内存），
            // 第二遍精确预分配后拷贝。原单遍 Vec::new() 倍增重分配在
            // 1024 行 × ~10B 值场景 ~10 次重分配+全量搬运（DICT 车道
            // 5.4us/帧 的主税之一）。语义逐字节不变（同码同序同展开）。
            let lens: Vec<u8> = codebook.iter().map(|v| v.len() as u8).collect();
            let mut total = 0usize;
            {
                // 第一遍：仅 null/码域校验 + 总长累计（null 行 0 字节）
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
                        total += lens[c as usize - 1] as usize;
                    }
                }
            }
            let mut offsets = Vec::with_capacity(data_count + 1);
            let mut bytes = Vec::with_capacity(total);
            offsets.push(0u32);
            for (i, &c) in codes.iter().enumerate() {
                let is_null = has_validity && vbitmap[i / 8] & (1 << (i % 8)) != 0;
                if !is_null {
                    let v = &codebook[c as usize - 1];
                    bytes.extend_from_slice(v);
                }
                offsets.push(bytes.len() as u32);
            }
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 dict offsets invariant failed",
                )
            })?;
            let typed = match phys {
                PHYS_STR_LOCAL => TypedColumn::Str(std::sync::Arc::new(vlb)),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("v5 dict unknown phys {phys}"),
                    ));
                }
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_VAR => {
            // enc 特有 = offsets（base u32 + varint × data_count）
            if pos + 4 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 var base truncated",
                ));
            }
            let mut offsets = Vec::with_capacity(data_count + 1);
            offsets.push(u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()));
            pos += 4;
            // varint offsets 快路径（BATCH-15 VAR 二次优化）：字符串 offsets 差分
            // 绝大多数是单字节（delta < 128）——内联判定避免逐值跨 crate 调用 +
            // 切片构造。每个 varint 至少占 1B，故一次性预检 data_count 字节后
            // 循环内单字节路径免边界检查；多字节路径仍走 pks_format 通用解码
            // （语义逐字节一致，含 >5 连续位的拒绝）。
            if pos + data_count > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 var offsets truncated",
                ));
            }
            let t_off = std::time::Instant::now();
            let mut cur = offsets[0];
            for _ in 0..data_count {
                let b = data[pos];
                let d: u32 = if b < 0x80 {
                    pos += 1;
                    b as u32
                } else {
                    let (v, used) = pks_format::varint_u32_from_slice(&data[pos..frame_end])
                        .map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "v5 var delta truncated")
                        })?;
                    pos += used;
                    v
                };
                cur = cur.checked_add(d).ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "v5 var offset overflow")
                })?;
                offsets.push(cur);
            }
            V5_VAR_SEG_NS[0].fetch_add(t_off.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let t_val = std::time::Instant::now();
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 var validity")?;
            V5_VAR_SEG_NS[1].fetch_add(t_val.elapsed().as_nanos() as u64, Ordering::Relaxed);
            // 数据段：flags.2 = zstd 压缩（BATCH-15）——[raw_len u32][comp_len u32][流]；
            // 旧帧无位 = 裸流（长度 = offsets 尾），前后兼容
            let bytes_len = *offsets.last().unwrap() as usize;
            let bytes = if flags & FLAG_VAR_ZSTD != 0 {
                if pos + 8 > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 var zstd header truncated",
                    ));
                }
                let raw_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                let comp_len =
                    u32::from_le_bytes(data[pos + 4..pos + 8].try_into().unwrap()) as usize;
                pos += 8;
                if pos + comp_len > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 var zstd stream truncated",
                    ));
                }
                // 二十七期：zstd 解压上下文 thread_local 复用（v4 侧
                // with_zstd_decompressor 同款，plan38 S4 已证收益——v5 接线
                // 时漏了）。裸 bulk::decompress 每次新建 DCtx（~1-2us 固定
                // 开销），VAR 帧均 ~4KB 级、解压本体仅 ~2us，上下文构建
                // 占比近半——复用后单帧可省 30%+
                let t_z = std::time::Instant::now();
                let decompressed = with_v5_zstd(|dec| {
                    dec.decompress(&data[pos..pos + comp_len], raw_len)
                        .map_err(|e| {
                            io::Error::new(
                                io::ErrorKind::InvalidData,
                                format!("v5 var zstd decompress failed: {e}"),
                            )
                        })
                })?;
                V5_VAR_SEG_NS[2].fetch_add(t_z.elapsed().as_nanos() as u64, Ordering::Relaxed);
                pos += comp_len;
                if decompressed.len() != bytes_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        pks_common::i18n::msg(
                            "v5 var zstd raw_len {0} != offsets tail {1} (possible corruption)",
                            &[&raw_len.to_string(), &bytes_len.to_string()],
                        ),
                    ));
                }
                decompressed
            } else {
                if pos + bytes_len > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 var bytes truncated",
                    ));
                }
                let b = data[pos..pos + bytes_len].to_vec();
                pos += bytes_len;
                b
            };
            let t_b = std::time::Instant::now();
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 var offsets invariant failed",
                )
            })?;
            V5_VAR_SEG_NS[3].fetch_add(t_b.elapsed().as_nanos() as u64, Ordering::Relaxed);
            let typed = match phys {
                PHYS_STR_LOCAL => TypedColumn::Str(std::sync::Arc::new(vlb)),
                PHYS_BYTES_LOCAL => TypedColumn::Bytes(vlb),
                PHYS_JSON_LOCAL => TypedColumn::Json(vlb),
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("v5 var unknown phys {phys}"),
                    ));
                }
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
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
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 float_xor base truncated",
                ));
            }
            let leading_width = data[pos + width as usize];
            let max_lw: u8 = if width == 8 { 63 } else { 31 };
            if leading_width > max_lw || (leading_width == 0 && data_count > 1) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "v5 float_xor leading_width {leading_width} invalid (max {max_lw}, 0 only single)"
                    ),
                ));
            }
            pos += width as usize + 1;
            let vbitmap =
                take_validity(data, &mut pos, vlen, has_validity, "v5 float_xor validity")?;

            // 位流逐值解码（LSB-first；0 特殊码 = 计数全 1 + meaningful 长 0）
            let mut br = BitReaderV5::new(&data[pos..frame_end]);
            let all_ones: u64 = if leading_width == 0 {
                0
            } else {
                (1u64 << leading_width) - 1
            };
            let mut out_bits: Vec<u64> = Vec::with_capacity(data_count);
            let base_bits = match width {
                8 => u64::from_le_bytes(data[base_start..base_start + 8].try_into().unwrap()),
                _ => {
                    u32::from_le_bytes(data[base_start..base_start + 4].try_into().unwrap()) as u64
                }
            };
            out_bits.push(base_bits);
            let mask: u64 = if width == 8 {
                u64::MAX
            } else {
                (1u64 << 32) - 1
            };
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
                (17, 4) => {
                    TypedColumn::F32(out_bits.iter().map(|b| f32::from_bits(*b as u32)).collect())
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 float_xor phys mismatch",
                    ));
                }
            };
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            let nulls = bitmap_to_nulls(&vbitmap, data_count);
            (typed, nulls, zm)
        }
        ENC_V5_FSST => {
            // FSST 读臂（batch-2）：[sym_count u8][len+bytes]×n [ref_stream]
            // 一 ref = 一行值（符号 1..=sym_count）；0xFF=null；0x00=转义+1B
            if pos >= frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fsst sym_count missing",
                ));
            }
            let sym_count = data[pos] as usize;
            pos += 1;
            if sym_count > 254 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fsst sym_count >254",
                ));
            }
            // 扁平符号表（BATCH-15 五期）：定长 8B 槽 × sym_count 单分配——
            // 替代 Vec<Vec<u8>>（每符号一个堆分配 + 解引用间接跳转）。
            // sym_len 合法域 1..=8（上文已校验），8B 槽恰好容纳；len 表并行
            // 存放，ref 解引用 = 一次索引 + 定长拷贝，无边界检查间接层。
            let mut sym_slots: Vec<[u8; 8]> = vec![[0u8; 8]; sym_count];
            let mut sym_lens: Vec<u8> = vec![0u8; sym_count];
            for si in 0..sym_count {
                if pos >= frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 fsst sym_len missing",
                    ));
                }
                let len = data[pos] as usize;
                pos += 1;
                if len == 0 || len > 8 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 fsst sym_len invalid",
                    ));
                }
                if pos + len > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 fsst sym bytes truncated",
                    ));
                }
                sym_slots[si][..len].copy_from_slice(&data[pos..pos + len]);
                sym_lens[si] = len as u8;
                pos += len;
            }
            // 二十九期：估容式预分配——均值 = Σsym_lens/sym_count（O(sym_count)
            // 一次算好），capacity = data_count × 均值。二十八期两遍法不赚
            //（第二遍扫描成本抵消——FSST 帧小）；估容式零额外扫描，纯消
            // Vec 倍增重分配。
            let avg_sym: usize = if sym_count > 0 {
                sym_lens.iter().map(|&l| l as usize).sum::<usize>() / sym_count
            } else {
                0
            };
            let mut bytes: Vec<u8> = Vec::with_capacity(data_count * avg_sym);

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
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "v5 fsst escape truncated",
                        ));
                    }
                    bytes.push(data[pos]);
                    pos += 1;
                    offsets.push(bytes.len() as u32);
                } else {
                    let idx = (b - 1) as usize;
                    if idx >= sym_count {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "v5 fsst ref out of range",
                        ));
                    }
                    let len = sym_lens[idx] as usize;
                    bytes.extend_from_slice(&sym_slots[idx][..len]);
                    offsets.push(bytes.len() as u32);
                }
                decoded += 1;
            }
            if decoded < data_count {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fsst ref_stream short",
                ));
            }
            let vlb = VarLenBuffer::from_raw(bytes, offsets).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 fsst offsets invariant failed",
                )
            })?;
            let typed = TypedColumn::Str(std::sync::Arc::new(vlb));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            (typed, null_bitmap_out, zm)
        }
        ENC_V5_VECTOR => {
            // VECTOR 读臂（batch-3，§4.3.3）：[dim u16][scalar_type u8][validity?]
            // [payload f32 平铺][ivf?（首版不写——遇 bit1=1 跳过到 zone_map）][zone_map]
            if pos + 3 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 vector dim/scalar truncated",
                ));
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
                    pks_common::i18n::msg(
                    "v5 vector f16/f8 decode not implemented (batch-3 first release: f32 only)",
                    &[],
                ),
                ));
            }
            pos += 3;
            let vbitmap = take_validity(data, &mut pos, vlen, has_validity, "v5 vector validity")?;

            // payload：每行定长 dim×4B（null 行占位零填充——参考读侧同口径）
            let nulls_v = bitmap_to_nulls(&vbitmap, data_count);
            let payload_len = data_count * dim * 4;
            if pos + payload_len > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 vector payload truncated",
                ));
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
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 vector ivf k truncated",
                    ));
                }
                let k = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
                pos += 2;
                let centroids = k * dim * 4;
                let assignments = data_count * 2;
                if pos + centroids + assignments > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 vector ivf body truncated",
                    ));
                }
                pos += centroids + assignments;
            }

            let typed = TypedColumn::Vector(std::sync::Arc::new(rows));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            (typed, nulls_v, zm)
        }
        ENC_V5_LIST => {
            // LIST 读臂（batch-4，§4.3.4）：[offsets base+varint×n][validity?]
            // [子列帧×1][zone_map 恒 0]。null 行 offset 对跳过不解释；
            // 深度由递归调用链计数——本函数无显式 depth 参数，深度防护在
            // 帧解析入口（Rust 栈天然兜底 + spec 写侧拒绝 >32）
            if pos + 4 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 list offsets base truncated",
                ));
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
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            (typed, nulls_l, zm)
        }
        ENC_V5_STRUCT => {
            // STRUCT 读臂（batch-4，§4.3.5）：[field_count u16][字段名节]
            // [validity?][子列帧×field_count][zone_map 恒 0]。
            // 所有子帧 data_count 必须相等 = 本帧 data_count（不等响亮报错）
            if pos + 2 > frame_end {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 struct field_count truncated",
                ));
            }
            let fc = u16::from_le_bytes(data[pos..pos + 2].try_into().unwrap()) as usize;
            pos += 2;
            if fc == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "v5 struct field_count=0 rejected",
                ));
            }
            let mut names: Vec<String> = Vec::with_capacity(fc);
            for _ in 0..fc {
                if pos + 4 > frame_end {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 struct name len truncated",
                    ));
                }
                let nlen = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + nlen > frame_end || nlen > 256 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 struct name truncated",
                    ));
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
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 struct duplicate field name",
                    ));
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
                        .map(|(f, name)| {
                            (
                                name.clone(),
                                children[f].get(i).unwrap_or(ColumnValue::Null),
                            )
                        })
                        .collect();
                    rows.push(fields);
                }
            }
            let typed = TypedColumn::Struct(std::sync::Arc::new(rows));
            let zm = parse_zone_map_v5(data, &mut pos, phys, frame_end, None)?;
            (typed, nulls_s, zm)
        }
        t => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("v5 enc_tag {t} unknown (6-14 frozen per plan46 appendix B)"),
            ));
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
            gin: None,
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
        0 | 1 | 3 | 6 | 7 => 8,   // I64/F64/U64/TIME/TIMESTAMP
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
            ));
        }
    })
}

/// forbp 位解包 → Vec<T>（S1b 二期直产车道）：逐值取 bit_width 位（LSB-first）
/// 加 base 后由 `cast` 收窄成目标整型。bit_width ≤ 56 走 u64 快路径（bit_off
/// 恒 ≤7 → bit_off+bit_width ≤63 ≤64），>56（DEC128 宽位，不走本车道）逐位累积。
fn forbp_unpack_into<T>(
    n: usize,
    bit_width: u8,
    packed: &[u8],
    base: u128,
    cast: impl Fn(u128) -> T,
) -> io::Result<Vec<T>> {
    let mut out: Vec<T> = Vec::with_capacity(n);
    if bit_width == 0 {
        for _ in 0..n {
            out.push(cast(base));
        }
        return Ok(out);
    }
    let mut bits_pos = 0usize;
    for _ in 0..n {
        let d: u128 = if bit_width <= 56 {
            let byte_idx = bits_pos >> 3;
            let bit_off = (bits_pos & 7) as u32;
            bits_pos += bit_width as usize;
            let mask: u64 = (1u64 << bit_width) - 1;
            let chunk = if byte_idx + 8 <= packed.len() {
                u64::from_le_bytes(packed[byte_idx..byte_idx + 8].try_into().unwrap())
            } else {
                if byte_idx >= packed.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 forbp packed truncated",
                    ));
                }
                let mut buf = [0u8; 8];
                buf[..packed.len() - byte_idx].copy_from_slice(&packed[byte_idx..]);
                u64::from_le_bytes(buf)
            };
            ((chunk >> bit_off) & mask) as u128
        } else {
            let mut d: u128 = 0;
            let mut got = 0usize;
            while got < bit_width as usize {
                let byte_idx = bits_pos / 8;
                let bit_off = bits_pos % 8;
                if byte_idx >= packed.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 forbp packed truncated",
                    ));
                }
                let take = (8 - bit_off).min(bit_width as usize - got);
                let mask = ((1u16 << take) - 1) as u8;
                d |= ((packed[byte_idx] >> bit_off) & mask) as u128;
                got += take;
                bits_pos += take;
            }
            d
        };
        out.push(cast(base.wrapping_add(d)));
    }
    Ok(out)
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
    dec_scale: Option<u8>,
) -> io::Result<TypedColumn> {
    // 逐值取 bit_width 位（LSB-first），加 base 后按 phys 收回原宽位模式。
    //
    // S1b 向量化（BATCH-15-5）：逐车道解码计时实测 FORBP 占解码 CPU 90.3%
    // （27.9us/帧 ~ 27ns/值），原实现每值内层 while 按 1-8 位碎取（除法/取模/
    // 边界检查）是主因。快路径条件 bit_width <= 56：位偏移 bit_off = bit_pos % 8
    // 恒 <= 7，故 bit_off + bit_width <= 63 <= 64——单次 u64 小端读 + 右移 +
    // 掩码即得完整 delta，与逐位累积严格等价（同一 LSB-first 位流）。
    // bit_width > 56（DEC128 宽位）走通用路径，保正确性优先。
    // S1b 二期（BATCH-15）：整型/时间型直产 TypedColumn——省 raw 字节 Vec +
    // fixed_raw_to_typed 二次解析双中转（每值 3 遍内存流量 → 1 遍）。
    // FORBP 仍占解码 61.5%（4.8us/帧），双中转约占其 1/3。
    // DEC128（u128 值 + scale 前置）/ 其余 phys 走下方 raw 字节通用路径。
    if bit_width != 0 {
        match (phys, width) {
            (PHYS_I64, 8) => {
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as i64)
                    .map(|v| TypedColumn::I64(std::sync::Arc::new(v)));
            }
            (PHYS_I32, 4) => {
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as i32)
                    .map(|v| TypedColumn::I32(std::sync::Arc::new(v)));
            }
            (PHYS_U64, 8) => {
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as u64)
                    .map(|v| TypedColumn::U64(std::sync::Arc::new(v)));
            }
            (PHYS_U32, 4) => {
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as u32)
                    .map(TypedColumn::U32);
            }
            (PHYS_DATE, 4) => {
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as i32)
                    .map(|v| TypedColumn::Date(std::sync::Arc::new(v)));
            }
            // DEC128 直产（BATCH-15 四期）：钱列全族走此——原路径每值
            // u128→16B 字节拷贝进 raw Vec 再 from_le_bytes 解回 i128（双程搬运），
            // 实测 DEC128-FORBP ~5.4us/帧 vs I64 2.4us/帧（车道快照）。
            // scale 由调用方消歧解出（dec_scale），legacy 帧 None → 0
            //（P2x 链路从 schema 回填，与既有 (t, _) 透传语义一致）。
            (9, 16) => {
                let s = dec_scale.unwrap_or(0);
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as i128)
                    .map(|v| TypedColumn::Decimal128(std::sync::Arc::new(v), s));
            }
            (PHYS_TIME, 8) | (PHYS_TIMESTAMP, 8) => {
                let ctor = if phys == PHYS_TIME {
                    (|v: Vec<i64>| TypedColumn::Time(std::sync::Arc::new(v)))
                        as fn(Vec<i64>) -> TypedColumn
                } else {
                    (|v: Vec<i64>| TypedColumn::Timestamp(std::sync::Arc::new(v)))
                        as fn(Vec<i64>) -> TypedColumn
                };
                return forbp_unpack_into(n, bit_width, packed, base, |d| d as i64).map(ctor);
            }
            _ => {}
        }
    }

    let mut raw = Vec::with_capacity(n * width);
    let base_le = base.to_le_bytes();

    if bit_width == 0 {
        // 全同值列（零位宽）：base 重复 n 次
        for _ in 0..n {
            raw.extend_from_slice(&base_le[..width]);
        }
    } else if bit_width <= 56 {
        let mask: u64 = (1u64 << bit_width) - 1; // bit_width <= 56 < 64，移位不溢出
        let mut bit_pos = 0usize;
        for _ in 0..n {
            let byte_idx = bit_pos >> 3;
            let bit_off = (bit_pos & 7) as u32;
            bit_pos += bit_width as usize;
            // 尾部不足 8B 时补零读（值仍完整：缺的位在 delta 掩码外）
            let d: u64 = if byte_idx + 8 <= packed.len() {
                let chunk = u64::from_le_bytes(packed[byte_idx..byte_idx + 8].try_into().unwrap());
                (chunk >> bit_off) & mask
            } else {
                if byte_idx >= packed.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 forbp packed truncated",
                    ));
                }
                let mut buf = [0u8; 8];
                buf[..packed.len() - byte_idx].copy_from_slice(&packed[byte_idx..]);
                let chunk = u64::from_le_bytes(buf);
                (chunk >> bit_off) & mask
            };
            let v = base.wrapping_add(d as u128);
            raw.extend_from_slice(&v.to_le_bytes()[..width]);
        }
    } else {
        // 通用路径：逐位累积（bit_width > 56，DEC128 宽位）
        let mut bits_pos = 0usize;
        for _ in 0..n {
            let mut d: u128 = 0;
            let mut got = 0usize;
            while got < bit_width as usize {
                let byte_idx = bits_pos / 8;
                let bit_off = bits_pos % 8;
                if byte_idx >= packed.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "v5 forbp packed truncated",
                    ));
                }
                let take = (8 - bit_off).min(bit_width as usize - got);
                let mask = ((1u16 << take) - 1) as u8;
                let bits = (packed[byte_idx] >> bit_off) & mask;
                d |= (bits as u128) << got;
                got += take;
            }
            bits_pos += bit_width as usize;
            let v = base.wrapping_add(d);
            raw.extend_from_slice(&v.to_le_bytes()[..width]);
        }
    }
    // 按 phys 收回 TypedColumn（与 fixed_raw_to_typed 同款变体面；forbp 车道
    // 仅整型/时间/BOOL 系——附录 E 矩阵）
    super::super::pax_io_column::fixed_raw_to_typed(phys, width as u8, &raw, n)
}

// PHYS 局部别名（与 pax_io.rs 共享常量同值）
use super::super::pax_io::{
    PHYS_BYTES as PHYS_BYTES_LOCAL, PHYS_JSON as PHYS_JSON_LOCAL, PHYS_STR as PHYS_STR_LOCAL,
};
use super::{
    ENC_V5_DICT, ENC_V5_FIXED, ENC_V5_FLOAT_XOR, ENC_V5_FORBP, ENC_V5_FSST, ENC_V5_LIST,
    ENC_V5_STRUCT, ENC_V5_VAR, ENC_V5_VECTOR, FLAG_HAS_IVF, FLAG_HAS_VALIDITY, FLAG_VAR_ZSTD,
};
use pks_common::columnar_types::TypedColumn;
