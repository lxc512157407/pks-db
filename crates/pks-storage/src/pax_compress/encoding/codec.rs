use super::{ColumnEncoding, MAX_COLUMN_VALUES, choose_encoding};
use crate::columnar_store::ColumnValue;
use std::io;

/// 从字节切片安全取 4 字节并转 u32（边界检查 + 类型转换合一）
fn get_u32(data: &[u8], pos: usize) -> io::Result<u32> {
    let slice = data.get(pos..pos + 4).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u32")
    })?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u32")
    })?;
    Ok(u32::from_le_bytes(arr))
}

/// 从字节切片安全取 8 字节并转 i64
fn get_i64(data: &[u8], pos: usize) -> io::Result<i64> {
    let slice = data.get(pos..pos + 8).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated i64")
    })?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated i64")
    })?;
    Ok(i64::from_le_bytes(arr))
}

/// 从字节切片安全取 4 字节并转 u16
fn get_u16(data: &[u8], pos: usize) -> io::Result<u16> {
    let slice = data.get(pos..pos + 2).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u16")
    })?;
    let arr: [u8; 2] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u16")
    })?;
    Ok(u16::from_le_bytes(arr))
}

/// 从字节切片安全取 8 字节并转 u64
fn get_u64(data: &[u8], pos: usize) -> io::Result<u64> {
    let slice = data.get(pos..pos + 8).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u64")
    })?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u64")
    })?;
    Ok(u64::from_le_bytes(arr))
}
pub fn encode_column(values: &[ColumnValue]) -> Vec<u8> {
    let encoding = choose_encoding(values);
    let mut buf = Vec::with_capacity(values.len() * 8);
    buf.push(encoding as u8);

    match encoding {
        ColumnEncoding::Raw => {
            // 原样存：后续由 zstd 压缩
            let serialized = crate::pax_compress::serialize_column_values(values);
            buf.extend_from_slice(&serialized);
        }
        ColumnEncoding::Rle => encode_rle(values, &mut buf),
        ColumnEncoding::Delta => encode_delta(values, &mut buf),
        ColumnEncoding::BitPack => encode_bitpack(values, &mut buf),
        ColumnEncoding::Dictionary => encode_dictionary(values, &mut buf),
        ColumnEncoding::Fsst => {
            // 大小对账：FSST 载荷含序列化符号表，数据无高频子串时会倒挂
            // 原样序列化——此时改写标签为 Raw（写前比较，防亏本）。
            let raw = crate::pax_compress::serialize_column_values(values);
            let payload = encode_fsst_payload(values);
            if payload.len() >= raw.len() {
                if let Some(first) = buf.first_mut() {
                    *first = ColumnEncoding::Raw as u8;
                }
                buf.extend_from_slice(&raw);
            } else {
                buf.extend_from_slice(&payload);
            }
        }
    }

    buf
}

/// 解码一列
pub fn decode_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let Some(&tag) = data.first() else {
        return Ok(Vec::new());
    };
    let encoding = ColumnEncoding::from_u8(tag).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Unknown column encoding: 0x{tag:02X}"),
        )
    })?;
    let payload = data.get(1..).unwrap_or_default();

    match encoding {
        ColumnEncoding::Raw => crate::pax_compress::deserialize_column(payload),
        ColumnEncoding::Rle => decode_rle(payload),
        ColumnEncoding::Delta => decode_delta(payload),
        ColumnEncoding::BitPack => decode_bitpack(payload),
        ColumnEncoding::Dictionary => decode_dictionary(payload),
        ColumnEncoding::Fsst => decode_fsst(payload),
    }
}

// ─── RLE 编码 ──────────────────────────────────────────────────
//
// 格式：[count:u32][tag:u8][value_bytes...][count:u32][tag:u8]...
// 连续相同的值合并为一个 run，只存一次值 + 重复次数。

pub(super) fn encode_rle(values: &[ColumnValue], buf: &mut Vec<u8>) {
    let mut i = 0;
    while let Some(current) = values.get(i) {
        let mut count = 1u32;
        while values.get(i + count as usize).is_some_and(|v| v == current) {
            count += 1;
        }
        buf.extend_from_slice(&count.to_le_bytes());
        // 值编码：用 ColumnValue 的 Display/serialize
        encode_single_value(current, buf);
        i += count as usize;
    }
}

pub(super) fn decode_rle(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        let count = get_u32(data, pos)? as usize;
        if count > MAX_COLUMN_VALUES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("RLE run count {count} exceeds MAX_COLUMN_VALUES (possible corruption)"),
            ));
        }
        pos += 4;
        let (value, consumed) = decode_single_value(data, pos)?;
        pos += consumed;
        for _ in 0..count {
            values.push(value.clone());
        }
    }
    Ok(values)
}

// ─── Delta 编码 ────────────────────────────────────────────────
//
// 格式：[first_value:i64][delta_count:u32][delta:i8][delta:i8]...
// 存第一个值 + 后续每个与前一个的差值（用 i8 存，节省 8× 空间）

/// 审计 AUDIT-2026-08-10-BATCH5-2.2：Delta 编码 Null 值处理
/// 状态：✅ 已修复
/// 原因：encode_delta 将非 I64 值（含 Null）映射为 0，不保留 null 标记。
/// 修复：choose_encoding 第 127 行增加 has_null 守卫，有 Null 的列不使用 Delta。
///       non_null.len() < values.len() 时跳过 Delta，选 Raw/BitPack/RLE。
pub(super) fn encode_delta(values: &[ColumnValue], buf: &mut Vec<u8>) {
    let i64s: Vec<i64> = values
        .iter()
        .map(|v| match v {
            ColumnValue::I64(n) => *n,
            _ => 0,
        })
        .collect();

    if i64s.is_empty() {
        buf.extend_from_slice(&0u32.to_le_bytes());
        return;
    }

    // 第一个值
    buf.extend_from_slice(&i64s[0].to_le_bytes());
    // delta 数量
    let delta_count = (i64s.len() - 1) as u32;
    buf.extend_from_slice(&delta_count.to_le_bytes());
    // 逐个 delta（i8）
    for i in 1..i64s.len() {
        // wrapping 与 chooser（delta_encoding）同款模语义：极端列不 panic，
        // 低 8 位 delta + 解码模加 = 模 2^64 无损（见 delta_encoding 注释）。
        let delta = i64s[i].wrapping_sub(i64s[i - 1]) as i8;
        buf.push(delta as u8);
    }
}

pub(super) fn decode_delta(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 12 {
        return Ok(Vec::new());
    }
    let first = get_i64(data, 0)?;
    let delta_count = get_u32(data, 8)? as usize;
    let mut values = vec![ColumnValue::I64(first)];
    let mut current = first;
    for i in 0..delta_count {
        let offset = 12 + i;
        let Some(&delta_byte) = data.get(offset) else { break };
        let delta = delta_byte as i8 as i64;
        current += delta;
        values.push(ColumnValue::I64(current));
    }
    Ok(values)
}

// ─── Bit-Packing 编码 ──────────────────────────────────────────
//
// 格式：[count:u32][min_val:i64][packed_bytes...]
// 值减去 min 后用最少字节存（启发式：0-255→1字节，0-65535→2字节）

pub(super) fn encode_bitpack(values: &[ColumnValue], buf: &mut Vec<u8>) {
    let i64s: Vec<i64> = values
        .iter()
        .map(|v| match v {
            ColumnValue::I64(n) => *n,
            _ => 0,
        })
        .collect();

    buf.extend_from_slice(&(i64s.len() as u32).to_le_bytes());

    if i64s.is_empty() {
        return;
    }

    // 空 slice 已在上方提前 return；min/max 必为 Some，防御分支直接返回
    let Some(&min_val) = i64s.iter().min() else { return };
    let Some(&max_val) = i64s.iter().max() else { return };
    let range = max_val - min_val;

    buf.extend_from_slice(&min_val.to_le_bytes());

    if range <= 255 {
        for v in &i64s {
            buf.push((*v - min_val) as u8);
        }
    } else if range <= 65535 {
        for v in &i64s {
            buf.extend_from_slice(&((*v - min_val) as u16).to_le_bytes());
        }
    } else {
        // 范围太大，回退到原始 i64
        for v in &i64s {
            buf.extend_from_slice(&v.to_le_bytes());
        }
    }
}

pub(super) fn decode_bitpack(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 12 {
        return Ok(Vec::new());
    }
    let count = get_u32(data, 0)? as usize;
    let min_val = get_i64(data, 4)?;
    if count > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("BitPack count {count} exceeds MAX_COLUMN_VALUES (possible corruption)"),
        ));
    }

    let mut values = Vec::with_capacity(count);
    let payload = &data[12..];

    // 启发式：根据剩余字节推断每值字节数
    if count == 0 {
        return Ok(values);
    }
    let bytes_per_value = payload.len() / count;

    match bytes_per_value {
        1 => {
            for i in 0..count {
                if let Some(&v) = payload.get(i) {
                    values.push(ColumnValue::I64(v as i64 + min_val));
                }
            }
        }
        2 => {
            for i in 0..count {
                if let Ok(v) = get_u16(payload, i * 2) {
                    values.push(ColumnValue::I64(v as i64 + min_val));
                }
            }
        }
        _ => {
            for i in 0..count {
                if let Ok(v) = get_i64(payload, i * 8) {
                    values.push(ColumnValue::I64(v));
                }
            }
        }
    }
    Ok(values)
}

// ─── Dictionary 编码 ───────────────────────────────────────────
//
// 格式：[dict_size:u32]([str_len:u32][str_bytes]...)[indices:u32...]

pub(super) fn encode_dictionary(values: &[ColumnValue], buf: &mut Vec<u8>) {
    use std::collections::HashMap;
    let mut dict: HashMap<String, u32> = HashMap::new();
    let mut dict_vec: Vec<String> = Vec::new();
    let mut indices: Vec<Option<u32>> = Vec::new();
    let mut null_bitmask: Vec<u64> = Vec::new();

    for (row, v) in values.iter().enumerate() {
        if v.is_null() {
            indices.push(None);
            let word = row / 64;
            if word >= null_bitmask.len() {
                null_bitmask.resize(word + 1, 0);
            }
            null_bitmask[word] |= 1u64 << (row % 64);
            continue;
        }
        let s = match v {
            ColumnValue::Str(s) => s.as_str(),
            _ => "",
        };
        let idx = if let Some(&idx) = dict.get(s) {
            idx
        } else {
            let idx = dict_vec.len() as u32;
            dict.insert(s.to_string(), idx);
            dict_vec.push(s.to_string());
            idx
        };
        indices.push(Some(idx));
        let word = row / 64;
        if word >= null_bitmask.len() {
            null_bitmask.resize(word + 1, 0);
        }
    }

    buf.extend_from_slice(&(dict_vec.len() as u32).to_le_bytes());
    for s in &dict_vec {
        let sb = s.as_bytes();
        buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
        buf.extend_from_slice(sb);
    }
    buf.extend_from_slice(&(null_bitmask.len() as u32).to_le_bytes());
    for word in &null_bitmask {
        buf.extend_from_slice(&word.to_le_bytes());
    }
    buf.extend_from_slice(&(indices.len() as u32).to_le_bytes());
    for idx in &indices {
        let raw = idx.unwrap_or(u32::MAX);
        buf.extend_from_slice(&raw.to_le_bytes());
    }
}

pub(super) fn decode_dictionary(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 4 {
        return Ok(Vec::new());
    }
    let mut pos = 0;
    let dict_size = get_u32(data, pos)? as usize;
    pos += 4;
    if dict_size > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Dictionary dict_size {dict_size} exceeds MAX_COLUMN_VALUES (possible corruption)"
            ),
        ));
    }

    let mut dict: Vec<String> = Vec::with_capacity(dict_size.min(1024));
    for _ in 0..dict_size {
        let len = match get_u32(data, pos) {
            Ok(l) => l as usize,
            Err(_) => break, // 提前终止，解码容错
        };
        pos += 4;
        let slice = match data.get(pos..pos + len) {
            Some(s) => s,
            None => break, // 提前终止
        };
        dict.push(String::from_utf8_lossy(slice).into_owned());
        pos += len;
    }

    // null bitmask 长度 + 数据
    let mask_len = match get_u32(data, pos) {
        Ok(l) => l as usize,
        Err(_) => return Ok(Vec::new()),
    };
    pos += 4;
    if mask_len > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Dictionary mask_len {mask_len} exceeds MAX_COLUMN_VALUES (possible corruption)"
            ),
        ));
    }
    let mut null_words: Vec<u64> = Vec::with_capacity(mask_len.min(1024));
    for _ in 0..mask_len {
        if let Ok(w) = get_u64(data, pos) {
            null_words.push(w);
            pos += 8;
        } else {
            break; // 提前终止
        }
    }

    let index_count = match get_u32(data, pos) {
        Ok(l) => l as usize,
        Err(_) => return Ok(Vec::new()),
    };
    pos += 4;
    if index_count > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Dictionary index_count {index_count} exceeds MAX_COLUMN_VALUES (possible corruption)"
            ),
        ));
    }

    let mut values = Vec::with_capacity(index_count.min(1024));
    for i in 0..index_count {
        let idx = match get_u32(data, pos) {
            Ok(l) => l as usize,
            Err(_) => break,
        };
        pos += 4;
        let word = i / 64;
        let bit = i % 64;
        let is_null = word < null_words.len() && (null_words[word] & (1u64 << bit)) != 0;
        if is_null {
            values.push(ColumnValue::Null);
        } else if idx < dict.len() {
            values.push(ColumnValue::Str(dict[idx].clone()));
        } else {
            values.push(ColumnValue::Null);
        }
    }
    Ok(values)
}

// ─── FSST 编码（plan36 S1b 口径；omnizip-fsst 纯 Rust 移植） ─────
//
// 载荷格式：[null_bitmask_len:u32][bitmask words:u64...][blob_len:u32][blob]
// blob = omnizip_fsst::compress(concat)，concat = 逐非空串 [len:u32][bytes]。
// 符号表随 blob 序列化（omnizip 的 compress 输出自包含），解码零外部状态。
// 与 Dictionary 的取舍：Dictionary 对低基数（重复整串）最优；FSST 对
// 高基数长串里的高频子串（8 字节内）有效——两者由 choose_encoding 分诊。

pub(super) fn encode_fsst_payload(values: &[ColumnValue]) -> Vec<u8> {
    let mut concat: Vec<u8> = Vec::new();
    let mut null_bitmask: Vec<u64> = Vec::new();
    for (row, v) in values.iter().enumerate() {
        if v.is_null() {
            let word = row / 64;
            if word >= null_bitmask.len() {
                null_bitmask.resize(word + 1, 0);
            }
            null_bitmask[word] |= 1u64 << (row % 64);
            continue;
        }
        let s = match v {
            ColumnValue::Str(s) => s.as_str(),
            _ => "",
        };
        concat.extend_from_slice(&(s.len() as u32).to_le_bytes());
        concat.extend_from_slice(s.as_bytes());
    }
    // omnizip 压缩失败（无内部失败路径外的情况）→ 原样 concat 兜底，
    // 大小对账在 encode_column 的 Fsst 分支做（倒挂即回退 Raw）。
    let blob = omnizip_fsst::compress(&concat).unwrap_or(concat);

    let mut out = Vec::with_capacity(8 + null_bitmask.len() * 8 + blob.len());
    out.extend_from_slice(&(null_bitmask.len() as u32).to_le_bytes());
    for w in &null_bitmask {
        out.extend_from_slice(&w.to_le_bytes());
    }
    out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
    out.extend_from_slice(&blob);
    out
}

pub(super) fn decode_fsst(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 4 {
        return Ok(Vec::new());
    }
    let mut pos = 0;
    let mask_len = match get_u32(data, pos) {
        Ok(l) => l as usize,
        Err(_) => return Ok(Vec::new()),
    };
    pos += 4;
    if mask_len > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Dictionary mask_len {mask_len} exceeds MAX_COLUMN_VALUES (possible corruption)"
            ),
        ));
    }
    let mut null_words: Vec<u64> = Vec::with_capacity(mask_len.min(1024));
    for _ in 0..mask_len {
        if let Ok(w) = get_u64(data, pos) {
            null_words.push(w);
            pos += 8;
        } else {
            return Ok(Vec::new());
        }
    }
    let blob_len = match get_u32(data, pos) {
        Ok(l) => l as usize,
        Err(_) => return Ok(Vec::new()),
    };
    pos += 4;
    let blob = match data.get(pos..pos + blob_len) {
        Some(b) => b,
        None => {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "FSST blob 长度越界",
            ))
        }
    };
    let concat = omnizip_fsst::decompress(blob).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("FSST decode failed: {e}"),
        )
    })?;

    // 重建字符串序列（逐 [len:u32][bytes] 走）
    let mut strings: Vec<String> = Vec::new();
    let mut p = 0;
    while p + 4 <= concat.len() {
        let len = match get_u32(&concat, p) {
            Ok(l) => l as usize,
            Err(_) => break,
        };
        p += 4;
        let slice = match concat.get(p..p + len) {
            Some(s) => s,
            None => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "FSST 字符串序列截断",
                ))
            }
        };
        strings.push(String::from_utf8_lossy(slice).into_owned());
        p += len;
    }
    let null_total: usize = null_words.iter().map(|w| w.count_ones() as usize).sum();
    let total = strings.len() + null_total;

    // 按位掩码交织 Null 与字符串
    let mut values = Vec::with_capacity(total);
    let mut si = 0usize;
    for row in 0..total {
        let word = row / 64;
        let is_null = word < null_words.len() && (null_words[word] & (1u64 << (row % 64))) != 0;
        if is_null {
            values.push(ColumnValue::Null);
        } else if si < strings.len() {
            values.push(ColumnValue::Str(strings[si].clone()));
            si += 1;
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "FSST 字符串数不足（位掩码与序列不匹配）",
            ));
        }
    }
    Ok(values)
}

// ─── 单值编解码辅助 ────────────────────────────────────────────

pub(super) fn encode_single_value(v: &ColumnValue, buf: &mut Vec<u8>) {
    match v {
        ColumnValue::Null => buf.push(0x00),
        ColumnValue::I64(n) => {
            buf.push(0x01);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        ColumnValue::F64(f) => {
            buf.push(0x02);
            buf.extend_from_slice(&f.to_le_bytes());
        }
        ColumnValue::Str(s) => {
            buf.push(0x03);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(0x04);
            buf.push(if *b { 1 } else { 0 });
        }
        _ => {
            buf.push(0x00); // 其他类型退化为 Null
        }
    }
}

pub(super) fn decode_single_value(data: &[u8], pos: usize) -> io::Result<(ColumnValue, usize)> {
    let Some(&tag) = data.get(pos) else {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "value tag"));
    };
    let mut consumed = 1;
    let value = match tag {
        0x00 => ColumnValue::Null,
        0x01 => {
            let v = get_i64(data, pos + 1).map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "I64")
            })?;
            consumed += 8;
            ColumnValue::I64(v)
        }
        0x02 => {
            let slice = data.get(pos + 1..pos + 9).ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "F64")
            })?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "F64")
            })?;
            consumed += 8;
            ColumnValue::F64(f64::from_le_bytes(arr))
        }
        0x03 => {
            let len = get_u32(data, pos + 1).map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Str len")
            })? as usize;
            consumed += 4 + len;
            let slice = data.get(pos + 5..pos + 5 + len).ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Str data")
            })?;
            let s = String::from_utf8_lossy(slice).into_owned();
            ColumnValue::Str(s)
        }
        0x04 => {
            let Some(&b) = data.get(pos + 1) else {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
            };
            consumed += 1;
            ColumnValue::Bool(b != 0)
        }
        _ => ColumnValue::Null,
    };
    Ok((value, consumed))
}

// ========================================================================
// 第十二批洼地清偿：codec 错误/降级矩阵直调面。
//
// 各编码器的损坏守卫（run/count/dict_size/mask_len/index_count 超界）、
// 截断 EOF 臂、非 I64/非 Str 的退化映射臂、BitPack 大跨度回退与
// FSST 截断重建——choose_encoding 正常分诊到不了的面，直调钉死。
// ========================================================================
#[cfg(test)]
mod r23_codec_error_matrix_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    #[test]
    fn r23_rle_roundtrip_and_guards() {
        // 纯 I64 双值列往返（RLE run 语义；混合类型分诊不定，不在断言面）
        let vals = vec![ColumnValue::I64(7), ColumnValue::I64(7)];
        let buf = encode_column(&vals);
        assert_eq!(decode_column(&buf).unwrap(), vals);

        // run count 超界
        let mut bad = 0xFFFFFFFFu32.to_le_bytes().to_vec();
        bad.push(0x01);
        bad.extend_from_slice(&1i64.to_le_bytes());
        assert!(decode_rle(&bad).is_err(), "run count 超界应拒");

        // 尾截断：count 后无 tag（decode_single_value EOF）
        assert!(decode_rle(&1u32.to_le_bytes().to_vec()).is_err());
        // I64 截断
        let mut b = 1u32.to_le_bytes().to_vec();
        b.push(0x01);
        b.extend_from_slice(&[1, 2]);
        assert!(decode_rle(&b).is_err());
        // F64 截断
        let mut b = 1u32.to_le_bytes().to_vec();
        b.push(0x02);
        b.extend_from_slice(&[1; 4]);
        assert!(decode_rle(&b).is_err());
        // Str 数据越界
        let mut b = 1u32.to_le_bytes().to_vec();
        b.push(0x03);
        b.extend_from_slice(&5u32.to_le_bytes());
        b.extend_from_slice(b"ab");
        assert!(decode_rle(&b).is_err());
        // Bool 缺值
        let mut b = 1u32.to_le_bytes().to_vec();
        b.push(0x04);
        assert!(decode_rle(&b).is_err());
        // 未知 tag → Null 退化
        let mut b = 1u32.to_le_bytes().to_vec();
        b.push(0x7F);
        assert_eq!(decode_rle(&b).unwrap(), vec![ColumnValue::Null]);
    }

    #[test]
    fn r23_delta_degrade_arms() {
        // 非 I64 → 0 映射臂
        let mut buf = Vec::new();
        encode_delta(
            &[ColumnValue::Bool(true), ColumnValue::Bool(false)],
            &mut buf,
        );
        assert_eq!(
            decode_delta(&buf).unwrap(),
            vec![ColumnValue::I64(0), ColumnValue::I64(0)]
        );
        // 空列只落 count 头
        let mut buf = Vec::new();
        encode_delta(&[], &mut buf);
        assert!(decode_delta(&buf).unwrap().is_empty());
    }

    #[test]
    fn r23_bitpack_degrade_and_guards() {
        // 非 I64 → 0 映射臂
        let mut buf = Vec::new();
        encode_bitpack(&[ColumnValue::Bool(true)], &mut buf);
        assert_eq!(decode_bitpack(&buf).unwrap(), vec![ColumnValue::I64(0)]);
        // 大跨度回退 raw i64 车道（编码 238-240 / 解码 _ 臂 282-285）
        let wide = vec![ColumnValue::I64(0), ColumnValue::I64(1 << 40)];
        let mut buf = Vec::new();
        encode_bitpack(&wide, &mut buf);
        assert_eq!(decode_bitpack(&buf).unwrap(), wide);
        // count 超界
        let mut bad = 0xFFFFFFFFu32.to_le_bytes().to_vec();
        bad.extend_from_slice(&0i64.to_le_bytes());
        assert!(decode_bitpack(&bad).is_err());
        // count=0 早退
        let mut z = 0u32.to_le_bytes().to_vec();
        z.extend_from_slice(&0i64.to_le_bytes());
        assert!(decode_bitpack(&z).unwrap().is_empty());
    }

    #[test]
    fn r23_dictionary_guards() {
        // 非 Str → "" 码本臂
        let mut buf = Vec::new();
        encode_dictionary(&[ColumnValue::I64(1), ColumnValue::I64(1)], &mut buf);
        assert_eq!(
            decode_dictionary(&buf).unwrap(),
            vec![
                ColumnValue::Str(String::new()),
                ColumnValue::Str(String::new())
            ]
        );
        // dict_size 超界
        assert!(decode_dictionary(&0xFFFFFFFFu32.to_le_bytes().to_vec()).is_err());
        // 码本条目截断 break → mask 读失败 → Ok(empty)
        let mut b = 1u32.to_le_bytes().to_vec();
        b.extend_from_slice(&[0xFF]);
        assert!(decode_dictionary(&b).unwrap().is_empty());
        // mask_len 超界
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        assert!(decode_dictionary(&b).is_err());
        // index_count 超界
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0xFFFFFFFFu32.to_le_bytes());
        assert!(decode_dictionary(&b).is_err());
        // 索引段截断提前终止
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(
            decode_dictionary(&b).unwrap().len(),
            1,
            "第二个索引截断应提前终止"
        );
        // idx 超出码本 → Null
        let mut b = 1u32.to_le_bytes().to_vec();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(b"a");
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&5u32.to_le_bytes());
        assert_eq!(decode_dictionary(&b).unwrap(), vec![ColumnValue::Null]);
    }

    #[test]
    fn r23_fsst_roundtrip_and_guards() {
        // 往返（含 null 交织）
        let vals = vec![
            ColumnValue::Str("http://a".into()),
            ColumnValue::Null,
            ColumnValue::Str("http://b".into()),
        ];
        let payload = encode_fsst_payload(&vals);
        assert_eq!(decode_fsst(&payload).unwrap(), vals);
        // 非 Str → "" 臂
        let payload = encode_fsst_payload(&[ColumnValue::I64(3)]);
        assert_eq!(
            decode_fsst(&payload).unwrap(),
            vec![ColumnValue::Str(String::new())]
        );
        // blob 长度越界
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&10u32.to_le_bytes());
        b.extend_from_slice(&[1, 2, 3]);
        assert!(decode_fsst(&b).is_err());
        // 字符串序列截断：compress 一个自带截断串的 concat
        let mut concat = 5u32.to_le_bytes().to_vec();
        concat.extend_from_slice(b"ab");
        let blob = omnizip_fsst::compress(&concat).unwrap_or(concat.clone());
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        b.extend_from_slice(&blob);
        assert!(decode_fsst(&b).is_err(), "截断串重建应报 UnexpectedEof");
    }

    #[test]
    fn r23_single_value_guards() {
        // encode_single_value 非 Null/I64/F64/Str/Bool 变体退化 Null tag
        // （Date/I8/Decimal 等走 `_` 臂；Bool 有专属 0x04 臂不在此列）
        let mut buf = Vec::new();
        encode_single_value(&ColumnValue::Date(100), &mut buf);
        assert_eq!(buf, vec![0x00], "Date 经 RLE 单值通道退化为 Null tag");
    }

    /// decode_fsst 早返/守卫族（482-509）：空输入 / mask_len 超界 /
    /// mask 字读取失败 / blob_len 读取失败 / 垃圾 blob 解压失败。
    #[test]
    fn r23_fsst_early_returns() {
        assert!(decode_fsst(&[]).unwrap().is_empty(), "空输入 Ok(empty)");
        // mask 字读取失败（只有 4/8 字节）→ Ok(empty)
        let mut b = 1u32.to_le_bytes().to_vec();
        b.extend_from_slice(&[0u8; 4]);
        assert!(decode_fsst(&b).unwrap().is_empty());
        // mask_len 超界
        assert!(decode_fsst(&0xFFFFFFFFu32.to_le_bytes().to_vec()).is_err());
        // mask_len=0 即结束 → blob_len 读取失败 → Ok(empty)
        assert!(decode_fsst(&0u32.to_le_bytes().to_vec()).unwrap().is_empty());
        // 垃圾 blob → decompress 失败或重建截断，二者必居其一 Err
        let mut b = 0u32.to_le_bytes().to_vec();
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(decode_fsst(&b).is_err(), "垃圾 blob 应报错");
    }
}
