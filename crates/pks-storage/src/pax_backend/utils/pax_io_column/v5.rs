//! v5 forbp 读取（自 pax_io_column.rs 1:1 下沉）：forbp_vals + zone_map + cv。

//! PAX 持久化：列级读取与反序列化

use super::super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I32, PHYS_I64, PHYS_IPV4,
    PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP,
    PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use super::super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use super::cv::read_cv_from_slice;
use super::helpers::{
    eof, read_u32_from, read_u64_from, require_len, take_byte, take_slice, with_zstd_decompressor,
};
use super::read_block::{bitmap_to_nulls, fixed_raw_to_typed, read_region};
use super::v4::{read_v4_dict_column, read_v4_fixed_column, read_v4_var_column};
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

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
pub(crate) fn read_v5_forbp_column(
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
            (PHYS_TIMESTAMP, 8) => Ok(TypedColumn::Timestamp(std::sync::Arc::new(fused!(
                u64,
                base as u64,
                |b: u64, d: u64| b.wrapping_add(d) as i64
            )))),
            (PHYS_DEC128, 16) => {
                // fused! 的 u64 车道版：差值升 u128 回绕加 base（bit_width ≤ 56
                // 帧头校验，u64 车道完整覆盖）
                Ok(TypedColumn::Decimal128(
                    std::sync::Arc::new(fused!(u128, base, |b: u128, d: u64| b
                        .wrapping_add(u128::from(d))
                        as i128)),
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
        gin: None,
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

// BATCH1-🔴-6（续）：parse_uncompressed_column / parse_uncompressed_column_from_pos
// （enc 0-3 老 cv 流解析）随退役格式删除。read_cv_from_slice 保留——v4 帧
// zone_map 的 min/max 值级解码仍是现役依赖。

/// 从字节切片解析 zone_map
pub(crate) fn parse_zone_map_from_slice(
    data: &[u8],
    pos: &mut usize,
) -> io::Result<Option<ZoneMap>> {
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
