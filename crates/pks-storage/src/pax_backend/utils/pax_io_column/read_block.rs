//! 块/列帧读取入口（自 pax_io_column.rs 1:1 下沉）：parallel/from_slice/skip/bitmap/fixed_raw。

//! PAX 持久化：列级读取与反序列化

use super::super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I32, PHYS_I64, PHYS_IPV4,
    PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME, PHYS_TIMESTAMP,
    PHYS_U8, PHYS_U16, PHYS_U32, PHYS_U64, PHYS_UUID,
};
use super::super::pax_io_read::{read_deleted_from_slice, read_keys_from_slice};
use super::helpers::{
    eof, read_u32_from, read_u64_from, require_len, take_byte, take_slice, with_zstd_decompressor,
};
use super::skip::skip_column_block_from_slice;
use super::v4::{read_v4_dict_column, read_v4_fixed_column, read_v4_var_column};
use super::v5::read_v5_forbp_column;
use crate::column_chunk_secure::open_column_chunk_if_secure;
use crate::columnar_store::types::TypedColumn;
use crate::columnar_store::{ColumnBlock, ColumnValue, Encoding};
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use std::io::{self};

/// 读块（块内串行，逐列整帧解析）。
/// `projected: Some(&[col_idx])` 只解投影列，非投影列 `skip_column_block_from_slice`
/// 跳过（空占位列保持列序）；None = 全列。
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
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "row_count 0 is not a valid block",
        ));
    }

    let keys = read_keys_from_slice(data, &mut pos, row_count)?;
    let deleted = read_deleted_from_slice(data, &mut pos, row_count)?;

    let mut columns: Vec<ColumnBlock> = Vec::with_capacity(num_columns);
    for col_idx in 0..num_columns {
        if projected.is_some_and(|p| !p.contains(&col_idx)) {
            // 非投影列：跳帧不解压（列序用空占位保持，投影消费方按索引取列）
            let remaining = data.get(pos..).ok_or_else(|| eof("PAX column truncated"))?;
            let skipped = skip_column_block_from_slice(remaining)?;
            pos += skipped;
            columns.push(ColumnBlock::empty());
            continue;
        }
        let remaining = data.get(pos..).ok_or_else(|| eof("PAX column truncated"))?;
        let (col, consumed) = read_column_block_from_slice(remaining)?;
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
    // 解码 = 移位展开 + 加 base，无熵编码）
    if enc_tag == ENC_TAG_V5_FORBP {
        let col = read_v5_forbp_column(data, &mut pos, data_count)?;
        return Ok((col, pos));
    }

    // BATCH1-🔴-6 修复:原问题——enc_tag 4/5（LZ4/ZSTD 压缩列）与 enc_tag 0-3
    // （老 cv 流）两段解析臂随 Phase A 全量迁移（120/120 文件 v4 化）失去
    // 全部生产数据；保留会让新格式 bug 伪装成"旧格式数据"被静默解析。
    // 现统一响亮报错——v2/v3 备份恢复走 git revert 旧代码（plan46 §8.4：
    // 磁盘格式与代码版本一起回退），当前代码不背旧格式读能力。
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "PAX column enc_tag {enc_tag} is a retired format (v1-v3 legacy cv/COMP frames)——\
             disk must be all-v4; restore v2/v3 backups via git revert, not this reader"
        ),
    ))
}

/// validity 位图（bit=1 null）→ Vec<bool>（与老格式 null_bitmap true=null 同义）
pub(crate) fn bitmap_to_nulls(bitmap: &[u8], n: usize) -> Vec<bool> {
    // 全零快路径（BATCH-15）：有 validity 位图但该块无 null 的列跳过逐行 div/mod
    let need = n.div_ceil(8);
    if bitmap.len() >= need && bitmap[..need].iter().all(|&b| b == 0) {
        return vec![false; n];
    }
    // 慢路径改字节驱动（BATCH-15 八期）：外层按字节推进，内层 8 位展开——
    // 消除原 (0..n).map(|i| bitmap.get(i/8)...) 的逐位 div/mod/get 三重开销，
    // 换成单次字节索引 + 小循环。尾字节不足 8 位时按剩余位数截断。
    let mut out = Vec::with_capacity(n);
    for (bi, &b) in bitmap.iter().enumerate() {
        let lo = bi * 8;
        if lo >= n {
            break;
        }
        let hi = (lo + 8).min(n);
        let bits = b & if hi - lo == 8 {
            0xFF
        } else {
            (1u16 << (hi - lo)) as u8 - 1
        };
        for k in 0..(hi - lo) {
            out.push((bits >> k) & 1 == 1);
        }
    }
    // 位图短于 need（防御：上游保证 vlen 与 row_count 一致，理论不达）——余位补 false
    out.resize(n, false);
    out
}

/// 裸 LE 字节 → 定宽 TypedColumn（按 phys 变体号构造，schema scale 由上层
/// FieldType 穿透——与老路径 Decimal128 读回占位 scale=0 同语义）。
/// 复杂度来自 10+ 种物理变体的逐宽度构造分支。
#[allow(clippy::cognitive_complexity)]
pub(crate) fn fixed_raw_to_typed(
    phys: u8,
    width: u8,
    raw: &[u8],
    n: usize,
) -> io::Result<TypedColumn> {
    let expect = n
        .checked_mul(width as usize)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "v4 width overflow"))?;
    if raw.len() != expect {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "v4 data size mismatch: expected {expect}, got {}",
                raw.len()
            ),
        ));
    }
    let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
    match phys {
        // ── 基础定宽族（PHYS 0-9：I64/F64/I32/U64/U32/Date/Time/Timestamp/
        //    Bool/Dec128；Time|Timestamp 共臂分派，10 臂覆盖 10 物理类型）──
        PHYS_I64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(i64::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 I64 chunk"))?,
                ));
            }
            Ok(TypedColumn::I64(std::sync::Arc::new(v)))
        }
        PHYS_F64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(f64::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 F64 chunk"))?,
                ));
            }
            Ok(TypedColumn::F64(std::sync::Arc::new(v)))
        }
        PHYS_I32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(i32::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 I32 chunk"))?,
                ));
            }
            Ok(TypedColumn::I32(std::sync::Arc::new(v)))
        }
        PHYS_U64 if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(u64::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 U64 chunk"))?,
                ));
            }
            Ok(TypedColumn::U64(std::sync::Arc::new(v)))
        }
        PHYS_U32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(u32::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 U32 chunk"))?,
                ));
            }
            Ok(TypedColumn::U32(v))
        }
        PHYS_DATE if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(i32::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 Date chunk"))?,
                ));
            }
            Ok(TypedColumn::Date(std::sync::Arc::new(v)))
        }
        PHYS_TIME | PHYS_TIMESTAMP if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(i64::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 Time chunk"))?,
                ));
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
        // ── Phase A-2 扩容：12 定宽回退变体入帧（PHYS 12-23；JSON=24 走变长帧）──
        // I4：盘上 1B 值流 → 重建 I4Buffer（nibble 打包）
        PHYS_I4 if width == 1 => {
            let mut buf = Vec::with_capacity(n / 2 + 1);
            let mut pending: Option<i8> = None;
            for (i, c) in raw.iter().enumerate() {
                let v = *c as i8;
                pack_i4(&mut buf, &mut pending, v);
            }
            if let Some(odd) = pending {
                buf.push((odd << 4) as u8 & 0xF0);
            }
            Ok(TypedColumn::I4(
                pks_common::columnar_types::I4Buffer::from_packed(buf, n),
            ))
        }
        PHYS_I8 if width == 1 => {
            let mut v = Vec::with_capacity(n);
            for &c in raw {
                v.push(c as i8);
            }
            Ok(TypedColumn::I8(v))
        }
        PHYS_I16 if width == 2 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(2) {
                v.push(i16::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 I16 chunk"))?,
                ));
            }
            Ok(TypedColumn::I16(v))
        }
        PHYS_U8 if width == 1 => Ok(TypedColumn::U8(raw.to_vec())),
        PHYS_U16 if width == 2 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(2) {
                v.push(u16::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 U16 chunk"))?,
                ));
            }
            Ok(TypedColumn::U16(v))
        }
        PHYS_F32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(f32::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 F32 chunk"))?,
                ));
            }
            Ok(TypedColumn::F32(v))
        }
        PHYS_UUID if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                v.push(u128::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 UUID chunk"))?,
                ));
            }
            Ok(TypedColumn::Uuid(v))
        }
        PHYS_IPV4 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(u32::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 IPv4 chunk"))?,
                ));
            }
            Ok(TypedColumn::IPv4(v))
        }
        PHYS_IPV6 if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                v.push(u128::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 IPv6 chunk"))?,
                ));
            }
            Ok(TypedColumn::IPv6(v))
        }
        PHYS_MAC if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(u64::from_le_bytes(
                    c.try_into().map_err(|_| bad("v4 MacAddr chunk"))?,
                ));
            }
            Ok(TypedColumn::MacAddr(v))
        }
        // Point：[f64;2] 平铺 → 重建 [[f64;2]]
        PHYS_POINT if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                let lng = f64::from_le_bytes(c[0..8].try_into().map_err(|_| bad("v4 Point lng"))?);
                let lat = f64::from_le_bytes(c[8..16].try_into().map_err(|_| bad("v4 Point lat"))?);
                v.push([lng, lat]);
            }
            Ok(TypedColumn::Point(v))
        }
        // Rect：[f64;4] 平铺 → 重建 [[f64;4]]
        PHYS_RECT if width == 32 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(32) {
                let xmin = f64::from_le_bytes(c[0..8].try_into().map_err(|_| bad("v4 Rect xmin"))?);
                let ymin =
                    f64::from_le_bytes(c[8..16].try_into().map_err(|_| bad("v4 Rect ymin"))?);
                let xmax =
                    f64::from_le_bytes(c[16..24].try_into().map_err(|_| bad("v4 Rect xmax"))?);
                let ymax =
                    f64::from_le_bytes(c[24..32].try_into().map_err(|_| bad("v4 Rect ymax"))?);
                v.push([xmin, ymin, xmax, ymax]);
            }
            Ok(TypedColumn::Rect(v))
        }
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("v4 unknown phys {phys} width {width}"),
        )),
    }
}

/// 辅助：半字节打包（与 pks-common typed_column::pack_i4 同语义：
/// 偶位值占高 nibble，奇位值占低 nibble）
fn pack_i4(buf: &mut Vec<u8>, pending: &mut Option<i8>, v: i8) {
    let nibble = (v & 0x0F) as u8;
    match pending.take() {
        None => *pending = Some(v),
        Some(prev) => {
            let prev_nibble = (prev & 0x0F) as u8;
            buf.push((prev_nibble << 4) | nibble);
        }
    }
}

pub(crate) fn read_region(data: &[u8], pos: &mut usize, what: &str) -> io::Result<Vec<u8>> {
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
