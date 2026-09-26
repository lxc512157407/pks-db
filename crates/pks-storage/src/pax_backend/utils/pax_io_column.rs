//! PAX 持久化：列级读取与反序列化

use super::pax_io::{
    CV_BOOL, CV_DECIMAL128, CV_FLOAT64, CV_INT64, CV_NULL, CV_STRING, ENC_TAG_V4_DICT,
    ENC_TAG_V4_FIXED, ENC_TAG_V4_VAR, ENC_TAG_V5_FORBP, PHYS_BOOL, PHYS_BYTES, PHYS_DATE,
    PHYS_DEC128, PHYS_F32, PHYS_F64, PHYS_I32, PHYS_I4, PHYS_I8, PHYS_I16, PHYS_I64,
    PHYS_IPV4, PHYS_IPV6, PHYS_JSON, PHYS_MAC, PHYS_POINT, PHYS_RECT, PHYS_STR, PHYS_TIME,
    PHYS_TIMESTAMP, PHYS_U32, PHYS_U64, PHYS_U8, PHYS_U16, PHYS_UUID,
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
// plan37 P0：列级并行解压（两阶段机制已随 enc 4/5 删除——BATCH1-🔴-6）
// ========================================================================
//
// 原两阶段法（阶段一列帧头解析 → 阶段二 rayon 并行 decompress enc 4/5 压缩列）
// 的服务对象只有 legacy COMP 帧。v4 帧的列内 region 自带 zstd 且 plan37.2 实测
// （Q1 投影分相）否决了"v4 帧入队 rayon 列级任务"：单帧 region 仅数十 KB，
// 每块一次 join 的调度开销超过并行收益（5653ms 劣于串行 3985ms）。并行在
// 调用方批级做（LazyChunkStream 批内多块 rayon），块内恒串行——两阶段机制
// 删除后本函数退化为逐列整帧解析的串行循环。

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
        return Err(io::Error::new(io::ErrorKind::InvalidData, "row_count 0 is not a valid block"));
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

/// 跳过一列帧（不解压不解析）——投影懒解压的跳列路径。
///
/// v4/v5 帧自带 frame_len O(1) 跳过（不解 region、不读 zone_map）；
/// 安全列按外层加密帧长跳（与 `read_column_block_from_slice` 同款先 decrypt
/// 检测）。enc 4/5 与老 cv 流臂已随 BATCH1-🔴-6 删除——统一响亮报错。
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
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "PAX column enc_tag {enc_tag} is a retired format (v1-v3 legacy cv/COMP frames)——\
                     disk must be all-v4; restore v2/v3 backups via git revert, not this reader"
                ),
            ))
        }
    }
    Ok(pos)
}

// BATCH1-🔴-6（续）：read_lz4_column / read_zstd_column（enc 4/5 直读臂）随
// 退役格式删除——全 v4 盘上无数据可读，保留即"死代码冒充兼容"。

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
        let bits = b & if hi - lo == 8 { 0xFF } else { (1u16 << (hi - lo)) as u8 - 1 };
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
pub(crate) fn fixed_raw_to_typed(phys: u8, width: u8, raw: &[u8], n: usize) -> io::Result<TypedColumn> {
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
        // ── 原有 12 变体（PHYS 0-11）───────────────────────────────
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
        // ── Phase A-2 扩容：13 回退变体入帧（PHYS 12-24）───────────────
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
            Ok(TypedColumn::I4(pks_common::columnar_types::I4Buffer::from_packed(
                buf, n,
            )))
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
                v.push(i16::from_le_bytes(c.try_into().map_err(|_| bad("v4 I16 chunk"))?));
            }
            Ok(TypedColumn::I16(v))
        }
        PHYS_U8 if width == 1 => Ok(TypedColumn::U8(raw.to_vec())),
        PHYS_U16 if width == 2 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(2) {
                v.push(u16::from_le_bytes(c.try_into().map_err(|_| bad("v4 U16 chunk"))?));
            }
            Ok(TypedColumn::U16(v))
        }
        PHYS_F32 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(f32::from_le_bytes(c.try_into().map_err(|_| bad("v4 F32 chunk"))?));
            }
            Ok(TypedColumn::F32(v))
        }
        PHYS_UUID if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                v.push(u128::from_le_bytes(c.try_into().map_err(|_| bad("v4 UUID chunk"))?));
            }
            Ok(TypedColumn::Uuid(v))
        }
        PHYS_IPV4 if width == 4 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(4) {
                v.push(u32::from_le_bytes(c.try_into().map_err(|_| bad("v4 IPv4 chunk"))?));
            }
            Ok(TypedColumn::IPv4(v))
        }
        PHYS_IPV6 if width == 16 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(16) {
                v.push(u128::from_le_bytes(c.try_into().map_err(|_| bad("v4 IPv6 chunk"))?));
            }
            Ok(TypedColumn::IPv6(v))
        }
        PHYS_MAC if width == 8 => {
            let mut v = Vec::with_capacity(n);
            for c in raw.chunks_exact(8) {
                v.push(u64::from_le_bytes(c.try_into().map_err(|_| bad("v4 MacAddr chunk"))?));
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
                let ymin = f64::from_le_bytes(c[8..16].try_into().map_err(|_| bad("v4 Rect ymin"))?);
                let xmax = f64::from_le_bytes(c[16..24].try_into().map_err(|_| bad("v4 Rect xmax"))?);
                let ymax = f64::from_le_bytes(c[24..32].try_into().map_err(|_| bad("v4 Rect ymax"))?);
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
        // Phase A-2：Json 入变长车道
        PHYS_JSON => TypedColumn::Json(vlb),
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
    // distinct=0 合法（全 null 串列：try_dict_raw 可产出空码本——写读闭环
    // 修复：原校验拒绝 v4 写侧可达的合法态，nation.pax 迁移对拍实证）。
    // 非 null 行码 ∈ 0..distinct-1 仍由下方码值界校验兜底。
    if distinct > 256 {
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

// BATCH1-🔴-6（续）：parse_uncompressed_column / parse_uncompressed_column_from_pos
// （enc 0-3 老 cv 流解析）随退役格式删除。read_cv_from_slice 保留——v4 帧
// zone_map 的 min/max 值级解码仍是现役依赖。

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
        crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut data, &block)
            .expect("块编码");
        // v3 帧 [crc32:u32][payload]——并行读器吃裸 payload，跳过 4B CRC 头
        let (back, consumed) = crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&data, 1, None).expect("并行读");
        assert_eq!(back.row_count, 3);
        assert_eq!(back.keys, vec![1, 2, 3]);
        assert_eq!(consumed, data.len(), "消费全部字节（v5 全帧口径）");
        // 投影空集：0 列但行数保持
        let (proj, _) = crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&data, 1, Some(&[])).expect("投影读");
        assert_eq!(proj.row_count, 3);
    }

    #[test]
    fn read_block_corrupt_row_count_rejected() {
        // v5 块帧：[crc][block_len][row_count]——row_count 守卫在 CRC 校验之后，
        // 构造"合法 CRC + 坏 row_count"帧来精确命中 row_count 守卫
        // row_count 超 MAX_ROWS（1<<20）
        let mut body: Vec<u8> = Vec::new();
        body.extend_from_slice(&8u32.to_le_bytes()); // block_len 占位
        body.extend_from_slice(&((1u32 << 20) + 1).to_le_bytes()); // 坏 row_count
        let crc = crc32fast::hash(&body);
        let mut bad = crc.to_le_bytes().to_vec();
        bad.extend_from_slice(&body);
        assert!(crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&bad, 1, None).is_err());
        // row_count 0 → InvalidData（空块禁令 §4.1.1）
        let mut body0: Vec<u8> = Vec::new();
        body0.extend_from_slice(&8u32.to_le_bytes());
        body0.extend_from_slice(&0u32.to_le_bytes());
        let crc0 = crc32fast::hash(&body0);
        let mut zero = crc0.to_le_bytes().to_vec();
        zero.extend_from_slice(&body0);
        assert!(crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&zero, 1, None).is_err());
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
    use crate::pax_backend::utils::pax_io_v5::{read_pax_block_v5_from_slice, write_pax_block_v5};
    use crate::pax_backend::utils::CompressionAlgo;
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
        write_pax_block_v5(&mut buf, &block).expect("write block");
        buf
    }

    /// v3 块 = [crc:4][row_count:4][keys:8n][deleted:n][col_frame]
    fn col_frame(buf: &[u8], n: usize) -> &[u8] {
        // v5 块帧列帧区起点：crc(4)+block_len(4)+row_count(4)+keys(8n)+deleted(⌈n/8⌉)
        &buf[12 + 8 * n + n.div_ceil(8)..]
    }

    fn enc_tag_of(buf: &[u8], n: usize) -> u32 {
        // v5 列帧公共头 enc_tag u8 在第 0 字节
        let frame = col_frame(buf, n);
        frame[0] as u32
    }

    fn roundtrip_fixed(data: TypedColumn, n: usize) -> ColumnBlock {
        let buf = block_with(fixed_col(data, n), n);
        let (col, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, n)).expect("read back");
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
        let (rb, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, 4)).expect("read str");
        for (i, want) in strs.iter().enumerate() {
            assert_eq!(rb.get(i), Some(ColumnValue::Str(want.clone())), "row {i}");
        }

        let vals: Vec<Vec<u8>> = vec![vec![1], vec![2, 2, 2], vec![], vec![4; 40]];
        let col = ColumnBlock::from_values(
            vals.iter().cloned().map(ColumnValue::Bytes).collect(),
        );
        let buf = block_with(col, 4);
        let (rb, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, 4)).expect("read bytes");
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
        let (rb, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, 128)).expect("read dict");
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
            crate::pax_backend::utils::pax_io_v5::skip_column_block_v5(frame).expect("dec fixed skip"),
            frame.len()
        );

        let i64s: Vec<i64> = (0..40).map(|i| i as i64 * 3).collect();
        let buf = block_with(fixed_col(TypedColumn::I64(Arc::new(i64s)), 40), 40);
        let frame = col_frame(&buf, 40);
        assert_eq!(enc_tag_of(&buf, 40), ENC_TAG_V5_FORBP, "窄域 I64 应落 forbp");
        assert_eq!(
            crate::pax_backend::utils::pax_io_v5::skip_column_block_v5(frame).expect("forbp skip"),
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
        let (col, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, 256)).expect("read zstd");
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
        let (rb, _) = crate::pax_backend::utils::pax_io_v5::read_column_block_v5_from_slice(col_frame(&buf, n)).expect("read nulls");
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

// ========================================================================
// 第十四批 Wave-B 三波：v4-var / v4-dict 帧守卫矩阵 + 差分 offsets 往返。
// ========================================================================
#[cfg(test)]
mod r28_v4_var_dict_guards_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::{ColumnBlock, ColumnValue};
    use std::sync::Arc;

    fn region_bytes(payload: &[u8]) -> Vec<u8> {
        let mut r = Vec::with_capacity(payload.len() + 9);
        r.push(0u8);
        r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        r.extend_from_slice(payload);
        r
    }

    /// v4-var 帧：body = [phys][width=0][validity][offsets 差分][bytes][zm]。
    fn v4_var_frame(n: u32, phys: u8, validity: &[u8], offsets_diff: &[u8], bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(phys);
        body.push(0u8); // 变长 width 占位
        body.extend_from_slice(&region_bytes(validity));
        body.extend_from_slice(&region_bytes(offsets_diff));
        body.extend_from_slice(&region_bytes(bytes));
        body.push(0u8);
        let mut f = Vec::new();
        f.extend_from_slice(&n.to_le_bytes());
        f.extend_from_slice(&ENC_TAG_V4_VAR.to_le_bytes());
        f.extend_from_slice(&(body.len() as u32).to_le_bytes());
        f.extend_from_slice(&body);
        f
    }

    /// v4-dict 帧：body = [phys][width=0][validity][码本][码流][zm]。
    fn v4_dict_frame(n: u32, phys: u8, validity: &[u8], codebook: &[u8], codes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(phys);
        body.push(0u8);
        body.extend_from_slice(&region_bytes(validity));
        body.extend_from_slice(&region_bytes(codebook));
        body.extend_from_slice(&region_bytes(codes));
        body.push(0u8);
        let mut f = Vec::new();
        f.extend_from_slice(&n.to_le_bytes());
        f.extend_from_slice(&ENC_TAG_V4_DICT.to_le_bytes());
        f.extend_from_slice(&(body.len() as u32).to_le_bytes());
        f.extend_from_slice(&body);
        f
    }

    fn read_err(f: &[u8], what: &str) -> io::Error {
        match read_column_block_from_slice(f) {
            Err(e) => e,
            Ok(_) => panic!("{what} 应 Err"),
        }
    }

    /// v4-var 往返（差分 offsets 还原）+ skip O(1)。
    #[test]
    fn r28_var_roundtrip_and_skip() {
        // ["a","bb",""] 绝对 offsets [0,1,3,3] → 差分 u32 [0,1,2,0]
        let validity = [0u8; 1];
        let mut offsets_diff = Vec::new();
        for d in [0u32, 1, 2, 0] {
            offsets_diff.extend_from_slice(&d.to_le_bytes());
        }
        let bytes = b"abb";
        let f = v4_var_frame(3, PHYS_STR, &validity, &offsets_diff, bytes);
        let (blk, _) = read_column_block_from_slice(&f).expect("var 读回");
        match &blk.data {
            TypedColumn::Str(v) => {
                assert_eq!(v.get_str(0), Some("a"));
                assert_eq!(v.get_str(1), Some("bb"));
                assert_eq!(v.get_str(2), Some(""));
            }
            other => panic!("var Str 读回变体错: {other:?}"),
        }
        assert_eq!(
            skip_column_block_from_slice(&f).expect("var skip"),
            f.len(),
            "O(1) 跳帧消费整帧"
        );
    }

    /// v4-var 守卫：frame_len=0 / offsets 尺寸失配 / from_raw 不变量 / 未知 phys。
    #[test]
    fn r28_var_guards() {
        let validity = [0u8; 1];
        // frame_len 非法（0）
        let mut f = v4_var_frame(2, PHYS_STR, &validity, &[0, 0, 0], b"");
        f[8..12].copy_from_slice(&0u32.to_le_bytes());
        assert!(read_err(&f, "frame_len=0").to_string().contains("frame_len invalid"));
        // offsets 尺寸失配：n=3 需 16B 只给 8B
        let f = v4_var_frame(3, PHYS_STR, &validity, &[0; 8], b"abc");
        assert!(read_err(&f, "offsets 失配").to_string().contains("offsets size mismatch"));
        // from_raw 不变量：cumsum 后尾偏移 6 ≠ bytes.len 1（消息在 from_raw 内部）
        let mut off = Vec::new();
        for d in [0u32, 5, 1] {
            off.extend_from_slice(&d.to_le_bytes());
        }
        let f = v4_var_frame(2, PHYS_STR, &validity, &off, b"x");
        assert!(
            read_err(&f, "不变量").to_string().contains("不变量校验失败"),
            "实际消息见上"
        );
        // 未知 phys（变长只认 STR/BYTES）——内容合法，只错 phys 位
        let mut off1 = Vec::new();
        for d in [0u32, 1] {
            off1.extend_from_slice(&d.to_le_bytes());
        }
        let f = v4_var_frame(1, PHYS_I64, &validity, &off1, b"q");
        assert!(read_err(&f, "未知 phys").to_string().contains("v4 var unknown phys"));
    }

    /// v4-dict 往返（null 行码位占位）+ skip。
    #[test]
    fn r28_dict_roundtrip_and_skip() {
        // distinct=2 ["aa","b"]，codes [0,1,0]，row0 null
        let validity = [0b001u8]; // row0 null（bit=1 null）
        let mut codebook = 2u32.to_le_bytes().to_vec();
        codebook.extend_from_slice(&2u32.to_le_bytes());
        codebook.extend_from_slice(b"aa");
        codebook.extend_from_slice(&1u32.to_le_bytes());
        codebook.extend_from_slice(b"b");
        let f = v4_dict_frame(3, PHYS_STR, &validity, &codebook, &[0, 1, 0]);
        let (blk, _) = read_column_block_from_slice(&f).expect("dict 读回");
        assert!(blk.null_bitmap[0], "row0 应 null");
        match &blk.data {
            TypedColumn::Str(v) => {
                assert_eq!(v.get_str(1), Some("b"));
                assert_eq!(v.get_str(2), Some("aa"));
            }
            other => panic!("dict Str 读回变体错: {other:?}"),
        }
        assert_eq!(
            skip_column_block_from_slice(&f).expect("dict skip"),
            f.len()
        );
    }

    /// v4-dict 守卫：码本过短 / distinct 越界 / 条目头截断 / 条目过长 /
    /// 条目截断 / 码流尺寸失配 / 码越界 / 未知 phys。
    #[test]
    fn r28_dict_guards() {
        let validity = [0u8; 1];
        // 码本 <4B
        let f = v4_dict_frame(1, PHYS_STR, &validity, &[1, 2, 3], &[0]);
        assert!(read_err(&f, "码本过短").to_string().contains("codebook too short"));
        // distinct=0：v1.13 合法化（全 null 串列 try_dict_raw 可产出——nation.pax
        // 迁移对拍实证写读不一致后放宽）。全 null 列 validity 应全 1
        //（原构造 validity 全 0 = 非 null 行却无码本 = 非法组合）
        let mut cb = 0u32.to_le_bytes().to_vec();
        let all_null_validity = [0b1u8; 1];
        let f = v4_dict_frame(1, PHYS_STR, &all_null_validity, &cb, &[0]);
        assert!(crate::pax_backend::utils::pax_io_column::read_column_block_from_slice(&f).is_ok(),
            "distinct=0（全 null 列）应合法");
        // distinct=257
        cb.clear();
        cb.extend_from_slice(&257u32.to_le_bytes());
        let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
        assert!(read_err(&f, "distinct=257").to_string().contains("distinct out of range"));
        // 条目头截断（distinct=1 但 len 字段缺失）
        cb.clear();
        cb.extend_from_slice(&1u32.to_le_bytes());
        let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
        assert!(read_err(&f, "条目头截断").to_string().contains("entry header truncated"));
        // 条目过长（len > 1<<24）
        cb.extend_from_slice(&(0x200_0000u32).to_le_bytes());
        let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
        assert!(read_err(&f, "条目过长").to_string().contains("entry too long"));
        // 条目截断（len=5 只给 2B）
        cb.truncate(4);
        cb.extend_from_slice(&5u32.to_le_bytes());
        cb.extend_from_slice(b"ab");
        let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[0]);
        assert!(read_err(&f, "条目截断").to_string().contains("entry truncated"));
        // 合法码本 + 码流尺寸失配
        cb.truncate(4);
        cb.extend_from_slice(&1u32.to_le_bytes());
        cb.extend_from_slice(b"z");
        let f = v4_dict_frame(2, PHYS_STR, &validity, &cb, &[0]); // n=2 codes 只有 1
        assert!(read_err(&f, "码流失配").to_string().contains("codes size mismatch"));
        // 码越界（code=9，distinct=1）
        let f = v4_dict_frame(1, PHYS_STR, &validity, &cb, &[9]);
        assert!(read_err(&f, "码越界").to_string().contains("code out of range"));
        // 未知 phys（dict 只认 STR）
        let f = v4_dict_frame(1, PHYS_BYTES, &validity, &cb, &[0]);
        assert!(read_err(&f, "未知 phys").to_string().contains("v4 dict unknown phys"));
    }

    /// region is_comp 非法值 → read_region Err（508-526 对位臂）。
    #[test]
    fn r28_region_is_comp_guard() {
        let mut body = Vec::new();
        body.push(PHYS_STR);
        body.push(0u8);
        body.push(2u8); // is_comp=2 非法
        body.extend_from_slice(&1u32.to_le_bytes());
        body.extend_from_slice(&1u32.to_le_bytes());
        body.push(0u8);
        body.push(0u8); // zm flag
        let mut f = Vec::new();
        f.extend_from_slice(&1u32.to_le_bytes());
        f.extend_from_slice(&ENC_TAG_V4_VAR.to_le_bytes());
        f.extend_from_slice(&(body.len() as u32).to_le_bytes());
        f.extend_from_slice(&body);
        assert!(read_column_block_from_slice(&f).is_err(), "is_comp=2 应拒");
    }
}

// ========================================================================
// 第十四批 Wave-B 四波：v4-fixed 冷 PHYS 直读 + execute_column_task 压缩臂
// + skip enc 4|5 守卫（此前被 r22 roundtrip 的 v5 自动选道绕过的分支）。
// ========================================================================
#[cfg(test)]
mod r29_cold_phys_and_task_arms_tests {
    use super::*;
    use crate::columnar_store::types::TypedColumn;
    use crate::columnar_store::ColumnBlock;
    use std::sync::Arc;

    fn region_bytes(payload: &[u8]) -> Vec<u8> {
        let mut r = Vec::with_capacity(payload.len() + 9);
        r.push(0u8);
        r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        r.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        r.extend_from_slice(payload);
        r
    }

    /// v4-fixed 帧（width 显式给定——绕开写侧自动选道，直打冷 PHYS 解码臂）。
    fn v4_fixed(phys: u8, width: u8, validity: &[u8], raw: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.push(phys);
        body.push(width);
        body.extend_from_slice(&region_bytes(validity));
        body.extend_from_slice(&region_bytes(raw));
        body.push(0u8); // zm 无
        let mut f = Vec::new();
        f.extend_from_slice(&1u32.to_le_bytes()); // data_count 由外层定
        f.extend_from_slice(&ENC_TAG_V4_FIXED.to_le_bytes());
        f.extend_from_slice(&(body.len() as u32).to_le_bytes());
        f.extend_from_slice(&body);
        f
    }

    /// DATE(5,w4) / TIME(6,w8) / BOOL(8,w1) / DEC128(9,w16) 四冷臂直读。
    #[test]
    fn r29_v4_fixed_cold_phys_decode() {
        // DATE：i32 LE ×2 行
        let mut raw = Vec::new();
        for d in [19000i32, 19007] {
            raw.extend_from_slice(&d.to_le_bytes());
        }
        let f = {
            let mut f = v4_fixed(PHYS_DATE, 4, &[0u8], &raw);
            f[0..4].copy_from_slice(&2u32.to_le_bytes());
            f
        };
        let (blk, _) = read_column_block_from_slice(&f).expect("DATE 读回");
        match blk.data {
            TypedColumn::Date(v) => assert_eq!(v.as_ref(), &[19000, 19007]),
            other => panic!("DATE 变体错: {other:?}"),
        }
        // TIME：i64 LE ×2
        let mut raw = Vec::new();
        for t in [86_399_000_000i64, 86_399_000_001] {
            raw.extend_from_slice(&t.to_le_bytes());
        }
        let mut f = v4_fixed(PHYS_TIME, 8, &[0u8], &raw);
        f[0..4].copy_from_slice(&2u32.to_le_bytes());
        let (blk, _) = read_column_block_from_slice(&f).expect("TIME 读回");
        match blk.data {
            TypedColumn::Time(v) => assert_eq!(v.as_ref(), &[86_399_000_000, 86_399_000_001]),
            other => panic!("TIME 变体错: {other:?}"),
        }
        // BOOL：u8 → bool
        let mut f = v4_fixed(PHYS_BOOL, 1, &[0u8], &[1, 0]);
        f[0..4].copy_from_slice(&2u32.to_le_bytes());
        let (blk, _) = read_column_block_from_slice(&f).expect("BOOL 读回");
        match blk.data {
            TypedColumn::Bool(v) => assert_eq!(v.as_ref(), &[true, false]),
            other => panic!("BOOL 变体错: {other:?}"),
        }
        // DEC128：i128 LE ×1（scale 占位 0——schema 是权威）
        let mut raw = Vec::new();
        raw.extend_from_slice(&250i128.to_le_bytes());
        let mut f = v4_fixed(PHYS_DEC128, 16, &[0u8], &raw);
        f[0..4].copy_from_slice(&1u32.to_le_bytes());
        let (blk, _) = read_column_block_from_slice(&f).expect("DEC128 读回");
        match blk.data {
            TypedColumn::Decimal128(v, s) => {
                assert_eq!(v.as_ref(), &[250]);
                assert_eq!(s, 0, "scale 占位 0");
            }
            other => panic!("DEC128 变体错: {other:?}"),
        }
        // 冷 PHYS 宽度失配（DATE w8）→ unknown phys/width
        let f = v4_fixed(PHYS_DATE, 8, &[0u8], &[0u8; 16]);
        assert!(read_column_block_from_slice(&f).is_err(), "宽度失配应拒");
    }

    /// BATCH1-🔴-6（测试面）：原 r29_execute_task_zstd_lz4_arms /
    /// r29_skip_enc45_guards 两测随 ColumnParseTask 机制与 enc 4/5 跳帧臂
    /// 删除——被测对象已不存在（全 v4 盘上无该格式数据）。

    /// read_cv_from_slice 直调：类型往返 + 消费字节数对齐（原 r30 模块保活
    /// 迁入——read_cv_from_slice 是 v4 帧 zone_map 解析的现役依赖）。
    #[test]
    fn r29_read_cv_roundtrip_direct() {
        use crate::columnar_store::ColumnValue;
        for cv in [
            ColumnValue::I64(-7),
            ColumnValue::F64(2.5),
            ColumnValue::Str("sv".into()),
            ColumnValue::Bool(false),
            ColumnValue::Null,
        ] {
            let mut buf = Vec::new();
            crate::pax_backend::utils::pax_io::write_cv_to_vec(&mut buf, &cv);
            let (back, consumed) = read_cv_from_slice(&buf).expect("cv 读回");
            assert_eq!(back, cv, "cv 往返失真");
            assert_eq!(consumed, buf.len(), "消费字节数应等于编码长");
        }
        // 空输入 → Err
        assert!(read_cv_from_slice(&[]).is_err());
    }

    /// 退役格式响亮报错钉死（BATCH1-🔴-6 交付断言）：enc_tag 0/4/5 与未知值
    /// 在 read 与 skip 两条入口都必须 Err，禁止静默解析。
    #[test]
    fn r29_retired_enc_tags_rejected() {
        for bad_tag in [0u32, 1, 2, 3, 4, 5, 13, 99] {
            let mut f = Vec::new();
            f.extend_from_slice(&1u32.to_le_bytes()); // data_count
            f.extend_from_slice(&bad_tag.to_le_bytes()); // enc_tag
            f.extend_from_slice(&[0u8; 32]); // 占位
            let err = match read_column_block_from_slice(&f) {
                Err(e) => e,
                Ok(_) => panic!("enc {bad_tag} 读侧应报退役错误"),
            };
            assert!(
                err.to_string().contains("retired format"),
                "enc {bad_tag} 读侧应报退役错误，实际: {err}"
            );
            let err = match skip_column_block_from_slice(&f) {
                Err(e) => e,
                Ok(_) => panic!("enc {bad_tag} 跳帧侧应报退役错误"),
            };
            assert!(
                err.to_string().contains("retired format"),
                "enc {bad_tag} 跳帧侧应报退役错误，实际: {err}"
            );
        }
    }

    /// 空 ColumnBlock roundtrip 不变量（Row 接口冒烟）。
    #[test]
    fn r29_column_block_default_smoke() {
        let c = ColumnBlock::new();
        assert_eq!(c.row_count, 0);
        assert!(c.zone_map.is_none());
        let _ = Arc::new(0i64); // 占位防 unused import
    }
}

// ========================================================================
// 第十四批 Wave-B 五波：legacy enc 0-3 老帧读侧兼容——BATCH1-🔴-6 已删
// （原模块头宣称"v1-v3 文件仍在读侧支持域内，非死代码"，随 Phase A 全量
// 迁移 + 用户拍板"该删的删"作废：盘上 120/120 全 v4，enc 0-5 臂删除，
// 退役格式统一响亮报错。r30_legacy_uncompressed_roundtrip /
// r30_legacy_mixed_types_documented_semantics / r30_legacy_uncompressed_guards
// 三测随被测对象删除；r30_read_cv_roundtrip_direct 的被测对象
// read_cv_from_slice 是 v4 帧 zone_map 现役依赖，测试保活迁入 r29 模块）。
// ========================================================================

// ========================================================================
// 第十四批 Wave-B 六波（事实一审计）：v4 覆盖集钉死矩阵——31 变体逐一
// 过 write_column_block_with，断言产出帧 enc_tag。目的：覆盖集变化（新变体
// 入 v4 族 / v4 族收窄）必须改这里的断言，不许悄悄漂移。口径见
// pax_io.rs try_build_v4_frame 四臂（FORBP/FIXED/DICT/VAR）。
// ========================================================================
#[cfg(test)]
mod r31_v4_coverage_set_pin_tests {
    use super::*;
    use crate::columnar_store::ColumnBlock;
    use crate::columnar_store::types::TypedColumn;
    use std::sync::Arc;

    /// 单列块写盘 → 读回列帧头 enc_tag。
    /// v5 块帧：[crc][block_len][row_count][keys n×8][deleted ⌈n/8⌉][列帧...]；
    /// 列帧公共头 enc_tag u8 在列帧起始（= 12 + n×8 + ⌈n/8⌉ 处）。
    fn enc_tag_of_block(col: &ColumnBlock) -> u32 {
        let mut buf: Vec<u8> = Vec::new();
        crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut buf, &block_of(col.clone()))
            .expect("写块");
        let n = col.row_count;
        let p = 12 + n * 8 + n.div_ceil(8);
        buf[p] as u32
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

    /// v4 族 12 变体 + FORBP 车道补钉：定宽 10（含 FORBP 可达的 8 车道）+ 变长 2。
    ///
    /// r31-🔴-1 修复:原矩阵 I64/U64/Time/Timestamp 四项误配窄域数据却断言 FIXED——
    /// 窄域列 FORBP 优先胜出是 plan38 S1 的设计行为（span 位宽 < 原宽×0.75 即 FORBP），
    /// 非覆盖集漂移。现改为宽域数据钉 FIXED 车道 + 窄域数据钉 FORBP 车道，
    /// 8 个 FORBP 候选类型（I64/I32/U64/U32/Date/Time/Timestamp/Dec128）双车道全钉。
    #[test]
    fn r31_v4_family_pins() {
        let n = 24usize;
        // 宽域步长：span 位宽 ≥ 原宽×8×0.75，逼 FORBP 退场落 FIXED 车道
        let wide_i64 = i64::MAX / n as i64;
        let wide_u64 = u64::MAX / n as u64;
        let wide_t = (1i64 << 48) / n as i64; // 8B 宽阈值 = 48bit
        let cases: Vec<(&str, ColumnBlock, u32)> = vec![
            ("I64", cb(TypedColumn::I64(Arc::new((0..n as i64).map(|i| i * wide_i64).collect()))), ENC_TAG_V4_FIXED),
            // F64 步进数列高位稳定 → FLOAT_XOR 胜出（batch-2 车道；宽域随机 F64 仍 FIXED）
            ("F64", cb(TypedColumn::F64(Arc::new((0..n as i64).map(|i| i as f64 * 0.5).collect()))), 10),
            ("I32", cb(TypedColumn::I32(Arc::new((0..n as i32).collect()))), ENC_TAG_V5_FORBP),
            ("U64", cb(TypedColumn::U64(Arc::new((0..n as u64).map(|i| i * wide_u64).collect()))), ENC_TAG_V4_FIXED),
            ("U32", cb(TypedColumn::U32((0..n as u32).map(|i| i * 7).collect())), ENC_TAG_V5_FORBP),
            ("Date", cb(TypedColumn::Date(Arc::new((19000..19000 + n as i32).collect()))), ENC_TAG_V5_FORBP),
            ("Time", cb(TypedColumn::Time(Arc::new((0..n as i64).map(|i| 86_399_000_000i64 + i * wide_t).collect()))), ENC_TAG_V4_FIXED),
            ("Timestamp", cb(TypedColumn::Timestamp(Arc::new((0..n as i64).map(|i| 1_700_000_000_000i64 + i * wide_t).collect()))), ENC_TAG_V4_FIXED),
            ("Bool", cb(TypedColumn::Bool(Arc::new((0..n).map(|i| i % 2 == 0).collect()))), ENC_TAG_V4_FIXED),
            ("Dec128", cb(TypedColumn::Decimal128(Arc::new((0..n as i128).map(|i| i * 1000).collect()), 0)), ENC_TAG_V5_FORBP),
            // Str 短重复串(≤8B) → FSST 胜出（batch-2 车道顺序：FSST 先于 dict）
            ("Str", cb_str(vec!["aa"; n]), 11),
            ("Bytes", cb_bytes(n), ENC_TAG_V4_VAR),
            // 窄域补钉：同为 I64/U64/Time/Timestamp，span 位宽 < 阈值时 FORBP 必须胜出
            ("I64·窄域", cb(TypedColumn::I64(Arc::new((0..n as i64).collect()))), ENC_TAG_V5_FORBP),
            ("U64·窄域", cb(TypedColumn::U64(Arc::new((0..n as u64).map(|i| i * 100).collect()))), ENC_TAG_V5_FORBP),
            ("Time·窄域", cb(TypedColumn::Time(Arc::new((86_399_000_000i64..86_399_000_000 + n as i64).collect()))), ENC_TAG_V5_FORBP),
            ("Timestamp·窄域", cb(TypedColumn::Timestamp(Arc::new((1_700_000_000_000i64..1_700_000_000_000 + n as i64).collect()))), ENC_TAG_V5_FORBP),
        ];
        for (name, col, expect) in cases {
            let tag = enc_tag_of_block(&col);
            assert_eq!(tag, expect, "{name} 覆盖集漂移：期望 enc {expect} 实得 {tag}");
        }
    }

    /// Phase A-2 后钉死：原 13 回退变体全部入帧（plan46 §8.2 扩容批，
    /// PHYS 12-24 与附录 C 对齐）——12 定宽落 V4_FIXED，Json 落 V4_VAR。
    /// r31-🔴-2 修复:原断言"全部落老 cv 流（tag 0）"随覆盖集扩容作废；
    /// 窄整数族暂不参与 FORBP（try_forbp_raw 覆盖集未含），若未来扩入
    /// 需改此断言。
    #[test]
    fn r31_fallback_family_pins() {
        let n = 24usize;
        let cases: Vec<(&str, ColumnBlock, u32)> = vec![
            ("I4", cb_vals((0..n).map(|i| crate::columnar_store::ColumnValue::I4((i % 12) as i8 - 6)).collect()), ENC_TAG_V4_FIXED),
            ("I8", cb(TypedColumn::I8((0..n as i8).collect())), ENC_TAG_V4_FIXED),
            ("I16", cb(TypedColumn::I16((0..n as i16).collect())), ENC_TAG_V4_FIXED),
            ("U8", cb(TypedColumn::U8((0..n as u8).collect())), ENC_TAG_V4_FIXED),
            ("U16", cb(TypedColumn::U16((0..n as u16).collect())), ENC_TAG_V4_FIXED),
            // F32 步进数列 → FLOAT_XOR（batch-2 车道演化）
            ("F32", cb(TypedColumn::F32((0..n).map(|i| i as f32 * 0.25).collect())), 10),
            ("Uuid", cb(TypedColumn::Uuid((0..n as u128).collect())), ENC_TAG_V4_FIXED),
            ("IPv4", cb(TypedColumn::IPv4((0..n as u32).collect())), ENC_TAG_V4_FIXED),
            ("IPv6", cb(TypedColumn::IPv6((0..n as u128).map(|i| i << 96).collect())), ENC_TAG_V4_FIXED),
            ("MacAddr", cb(TypedColumn::MacAddr((0..n as u64).collect())), ENC_TAG_V4_FIXED),
            ("Point", cb(TypedColumn::Point((0..n).map(|i| [i as f64, i as f64 * 2.0]).collect())), ENC_TAG_V4_FIXED),
            ("Rect", cb(TypedColumn::Rect((0..n).map(|i| [i as f64, 0.0, i as f64 + 1.0, 1.0]).collect())), ENC_TAG_V4_FIXED),
            ("Json", cb_vals((0..n).map(|i| crate::columnar_store::ColumnValue::Json(format!("{{\"k\":{i}}}").into_bytes())).collect()), ENC_TAG_V4_VAR),
        ];
        for (name, col, expect) in cases {
            let tag = enc_tag_of_block(&col);
            assert_eq!(tag, expect, "{name} 覆盖集漂移：期望 enc {expect} 实得 {tag}");
        }
    }

    /// 通用值构造（I4/Json 等需经 from_values 归一化的变体用）。
    fn cb_vals(cvs: Vec<crate::columnar_store::ColumnValue>) -> ColumnBlock {
        let n = cvs.len();
        let (data, null_bitmap) = TypedColumn::from_values(&cvs);
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap,
            zone_map: None,
            encoding: crate::columnar_store::Encoding::Plain,
            row_count: n,
        }
    }

    fn cb(t: TypedColumn) -> ColumnBlock {
        let n = t.len();
        ColumnBlock {
            data: t,
            pending: Vec::new(),
            null_bitmap: vec![false; n],
            zone_map: None,
            encoding: crate::columnar_store::Encoding::Plain,
            row_count: n,
        }
    }

    fn cb_str(vals: Vec<&str>) -> ColumnBlock {
        let cvs: Vec<_> = vals
            .into_iter()
            .map(|s| crate::columnar_store::ColumnValue::Str(s.to_string()))
            .collect();
        let n = cvs.len();
        let (data, null_bitmap) = TypedColumn::from_values(&cvs);
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap,
            zone_map: None,
            encoding: crate::columnar_store::Encoding::Plain,
            row_count: n,
        }
    }

    fn cb_bytes(n: usize) -> ColumnBlock {
        // n 条定长 3B 二进制：offsets 0,3,6,...（from_raw 自校验单调性）
        let bytes: Vec<u8> = (0..n * 3).map(|i| (i % 251) as u8).collect();
        let offsets: Vec<u32> = (0..=n).map(|i| (i * 3) as u32).collect();
        let vlb = pks_common::storage_backend::VarLenBuffer::from_raw(bytes, offsets)
            .expect("合法 vlb");
        cb(TypedColumn::Bytes(vlb))
    }

    /// Phase A-2 交付测试：13 新变体写读 roundtrip（plan46 §7.3——每个帧
    /// 布局一个 roundtrip 锚定）。I4 含奇数行（尾部 nibble padding 路径）。
    #[test]
    fn r31_new_variants_roundtrip() {
        let n = 25usize; // 奇数：I4 尾部 padding 路径必踩
        let roundtrip = |col: ColumnBlock| -> ColumnBlock {
            let mut buf: Vec<u8> = Vec::new();
            crate::pax_backend::utils::pax_io_v5::write_pax_block_v5(&mut buf, &block_of(col))
            .expect("写块");
            let (back, _) = crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_from_slice(&buf, 1, None).expect("读回");
            back.columns.into_iter().next().unwrap()
        };

        // I4：奇数行 nibble 打包/解包 roundtrip（-8..7 值域含负数）
        let i4_col = cb_vals(
            (0..n)
                .map(|i| crate::columnar_store::ColumnValue::I4((i % 12) as i8 - 6))
                .collect(),
        );
        match roundtrip(i4_col).data {
            TypedColumn::I4(back) => {
                assert_eq!(back.len(), n, "I4 行数");
                let tc = TypedColumn::I4(back);
                for i in 0..n {
                    let expect = (i % 12) as i8 - 6;
                    assert_eq!(
                        tc.get(i),
                        Some(crate::columnar_store::ColumnValue::I4(expect)),
                        "I4 row {i}"
                    );
                }
            }
            other => panic!("I4 读回变体错: {other:?}"),
        }

        // I8/I16/U8/U16/F32：标量族 roundtrip
        match roundtrip(cb(TypedColumn::I8((0..n as i8).collect()))).data {
            TypedColumn::I8(v) => assert_eq!(v.len(), n),
            other => panic!("I8 读回变体错: {other:?}"),
        }
        match roundtrip(cb(TypedColumn::I16((-100..-100 + n as i16).collect()))).data {
            TypedColumn::I16(v) => {
                assert_eq!(v[0], -100);
                assert_eq!(v[n - 1], -100 + n as i16 - 1);
            }
            other => panic!("I16 读回变体错: {other:?}"),
        }
        match roundtrip(cb(TypedColumn::U8((0..n as u8).map(|i| i + 200).collect()))).data {
            TypedColumn::U8(v) => {
                assert_eq!(v[0], 200);
                assert_eq!(v[n - 1], 200 + n as u8 - 1);
            }
            other => panic!("U8 读回变体错: {other:?}"),
        }
        match roundtrip(cb(TypedColumn::U16((0..n as u16).map(|i| i + 60_000).collect()))).data {
            TypedColumn::U16(v) => {
                assert_eq!(v[0], 60_000);
                assert_eq!(v[n - 1], 60_000 + n as u16 - 1);
            }
            other => panic!("U16 读回变体错: {other:?}"),
        }
        match roundtrip(cb(TypedColumn::F32((0..n).map(|i| i as f32 * 0.25 - 3.0).collect()))).data {
            TypedColumn::F32(v) => {
                assert_eq!(v[0], -3.0);
                assert_eq!(v[n - 1], (n - 1) as f32 * 0.25 - 3.0);
            }
            other => panic!("F32 读回变体错: {other:?}"),
        }

        // Uuid/IPv6（u128）、IPv4（u32）、MacAddr（u64）
        let uuids: Vec<u128> = (0..n as u128).map(|i| i * 0x0101_0101_0101_0101_0101_0101_0101_0101).collect();
        match roundtrip(cb(TypedColumn::Uuid(uuids.clone()))).data {
            TypedColumn::Uuid(v) => assert_eq!(v, uuids),
            other => panic!("Uuid 读回变体错: {other:?}"),
        }
        let ipv4s: Vec<u32> = (0..n as u32).map(|i| 0xC000_0000 + i).collect();
        match roundtrip(cb(TypedColumn::IPv4(ipv4s.clone()))).data {
            TypedColumn::IPv4(v) => assert_eq!(v, ipv4s),
            other => panic!("IPv4 读回变体错: {other:?}"),
        }
        let ipv6s: Vec<u128> = (0..n as u128).map(|i| 0x2001_0DB8 << 96 | i).collect();
        match roundtrip(cb(TypedColumn::IPv6(ipv6s.clone()))).data {
            TypedColumn::IPv6(v) => assert_eq!(v, ipv6s),
            other => panic!("IPv6 读回变体错: {other:?}"),
        }
        let macs: Vec<u64> = (0..n as u64).map(|i| 0xAABB_CCDD_EE00 + i).collect();
        match roundtrip(cb(TypedColumn::MacAddr(macs.clone()))).data {
            TypedColumn::MacAddr(v) => assert_eq!(v, macs),
            other => panic!("MacAddr 读回变体错: {other:?}"),
        }

        // Point/Rect：f64 平铺 roundtrip
        let pts: Vec<[f64; 2]> = (0..n).map(|i| [i as f64 * 1.5, -(i as f64) * 0.5]).collect();
        match roundtrip(cb(TypedColumn::Point(pts.clone()))).data {
            TypedColumn::Point(v) => assert_eq!(v, pts),
            other => panic!("Point 读回变体错: {other:?}"),
        }
        let rects: Vec<[f64; 4]> = (0..n)
            .map(|i| [i as f64, i as f64 * 2.0, i as f64 + 10.0, -(i as f64)])
            .collect();
        match roundtrip(cb(TypedColumn::Rect(rects.clone()))).data {
            TypedColumn::Rect(v) => assert_eq!(v, rects),
            other => panic!("Rect 读回变体错: {other:?}"),
        }

        // Json：变长车道 roundtrip
        let jsons: Vec<Vec<u8>> = (0..n).map(|i| format!("{{\"k\":{i}}}").into_bytes()).collect();
        let json_col = cb_vals(
            jsons
                .iter()
                .map(|b| crate::columnar_store::ColumnValue::Json(b.clone()))
                .collect(),
        );
        match roundtrip(json_col).data {
            TypedColumn::Json(vlb) => {
                for (i, want) in jsons.iter().enumerate() {
                    assert_eq!(vlb.get(i), Some(want.as_slice()), "Json row {i}");
                }
            }
            other => panic!("Json 读回变体错: {other:?}"),
        }
    }
}
