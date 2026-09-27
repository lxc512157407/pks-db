//! 编码辅助（自 encode.rs 1:1 下沉）：dict 重建/varint/zonemap 序列化/16b 转换。

//! v5 列帧编码组（自 pax_io_v5.rs 1:1 下沉）：build_v5_frame + dict/zonemap/16b 辅助。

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
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::io::Write;

use super::super::pax_io::PHYS_STR as PHYS_STR_LOCAL;
use super::codec::{nested_depth, try_fsst_raw, try_list_raw, try_struct_raw, try_vector_raw};
use super::lanes::{try_zstd_var, v5_lane_record, VAR_ZSTD_ENABLED, VAR_ZSTD_LOCK};
use super::xor::try_float_xor_raw;
use super::super::pax_io::{
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw, PAX_MAGIC, PHYS_DATE, PHYS_I32,
    PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
};
use super::super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::super::pax_io_read::read_keys_from_slice;
use super::{ENC_V5_DICT, ENC_V5_FIXED, ENC_V5_FLOAT_XOR, ENC_V5_FORBP, ENC_V5_FSST, ENC_V5_LIST, ENC_V5_STRUCT, ENC_V5_VAR, ENC_V5_VECTOR, FLAG_HAS_VALIDITY, FLAG_VAR_ZSTD, NESTED_MAX_DEPTH, PHYS_NESTED};
use super::xor::float_bits;

/// 返回 (码本 enc 特有区, v5 码流数据区)；None = 不适用（回落 var）
pub(crate) fn rebuild_dict_v5(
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
pub(crate) fn varint_offsets(offsets_raw: &[u8], n: usize) -> Vec<u8> {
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
pub(crate) fn write_zone_map_v5(buf: &mut Vec<u8>, zm: &Option<ZoneMap>) -> io::Result<()> {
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
pub(crate) fn parse_zone_map_v5(
    data: &[u8],
    pos: &mut usize,
    phys: u8,
    frame_end: usize,
    dec_scale: Option<u8>,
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
    let mut min = z16_to_cv(data[*pos..*pos + 16].try_into().unwrap(), phys)?;
    *pos += 16;
    let mut max = z16_to_cv(data[*pos..*pos + 16].try_into().unwrap(), phys)?;
    *pos += 16;
    // BATCH-15 九期（Q6 全表误剪根因）：16B zone 序列化只装 i128 裸值装不下
    // scale（cv_to_16b 丢弃 / z16_to_cv 硬 0）——读侧 zone 语义变成 scale=0，
    // 与数据区真 scale=2 的 hint 比较时 rescale 出 100 倍错位 → 全表交空误剪
    // （SUM 值静默错误：bench 只验行数不验值）。scale 在帧内自描述（fixed/
    // forbp 数据区前置），此处回填——存量文件旧读臂也丢 scale 但剪枝从未消费
    // 过 DEC zone（hint Date/DEC 臂上轮才通），无兼容窗口问题。
    if let (9, Some(s)) = (phys, dec_scale) {
        for cv in [&mut min, &mut max] {
            if let ColumnValue::Decimal128(v, zscale) = cv {
                if *zscale == 0 && s != 0 {
                    *zscale = s;
                }
            }
        }
    }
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
