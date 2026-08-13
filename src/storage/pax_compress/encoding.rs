//! Per-column 自适应编码（RLE / Delta / Bit-Packing / Dictionary）
//!
//! 2026 列存标准：不应对所有列统一用 zstd，而是根据列数据的特征
//! 自动选择最优编码。参考 BtrBlocks (SIGMOD 2022) 的自适应选择策略。
//!
//! ## 编码格式
//!
//! 每列编码后布局：`[encoding_type:u8][encoded_data...]`
//! 解码时先读 type，再按对应编码恢复。
//!
//! ## 选择策略（choose_encoding）
//!
//! 1. **RLE**（Run-Length Encoding）：连续重复值多 → 压缩比极高
//!    - 适用：低基数列（性别/状态/布尔）、大量 NULL
//!    - 效果：100 万行全是 "active" → 压成 1 个 run
//!
//! 2. **Delta**：相邻值差值小 → 差值用更少字节存
//!    - 适用：时序列（自增 ID、时间戳）、递增序列
//!    - 效果：1,2,3,...1000000 → 差值全是 1，存 100 万个 1
//!
//! 3. **Bit-Packing**：值范围小 → 用最少 bit 存
//!    - 适用：小整数（0-255 用 8bit，0-15 用 4bit）
//!    - 效果：年龄列 0-150 → 8bit/值 vs i64 的 64bit/值 = 8× 压缩
//!
//! 4. **Raw**（不编码）：数据太短或无规律 → 原样存（仍走 zstd）

use crate::storage::columnar_store::ColumnValue;
use std::io;

// ─── 编码类型标签 ──────────────────────────────────────────────

/// 列编码类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ColumnEncoding {
    /// 不编码（原样存，后续走 zstd）
    Raw = 0x00,
    /// Run-Length Encoding（连续重复值压缩）
    Rle = 0x01,
    /// Delta Encoding（差值编码）
    Delta = 0x02,
    /// Bit-Packing（紧凑位打包）
    BitPack = 0x03,
    /// Dictionary（字典编码，低基数字符串）
    Dictionary = 0x04,
}

impl ColumnEncoding {
    /// 从 u8 恢复
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x00 => Some(Self::Raw),
            0x01 => Some(Self::Rle),
            0x02 => Some(Self::Delta),
            0x03 => Some(Self::BitPack),
            0x04 => Some(Self::Dictionary),
            _ => None,
        }
    }
}

// ─── 自动选择逻辑 ──────────────────────────────────────────────

/// 自动选择最优列编码
///
/// 决策顺序（优先级从高到低）：
/// 1. 数据量太小（< 8 行）→ Raw（编码开销 > 收益）
/// 2. I64 列：
///    a. 连续重复率 > 50% → RLE
///    b. 相邻差值全在 i8 范围 → Delta
///    c. 值域 [0, 255] → BitPack(8)
///    d. 值域 [0, 65535] → BitPack(16)
/// 3. Str 列：
///    a. 去重后 < 行数 50%（低基数）→ Dictionary
/// 4. 其他 → Raw
pub fn choose_encoding(values: &[ColumnValue]) -> ColumnEncoding {
    if values.len() < 8 {
        return ColumnEncoding::Raw;
    }

    // 检查 I64 列
    if values
        .iter()
        .all(|v| matches!(v, ColumnValue::I64(_) | ColumnValue::Null))
    {
        let i64s: Vec<Option<i64>> = values
            .iter()
            .map(|v| match v {
                ColumnValue::I64(n) => Some(*n),
                _ => None,
            })
            .collect();
        return choose_i64_encoding(&i64s);
    }

    // 检查 Str 列（低基数 → Dictionary）
    if values
        .iter()
        .all(|v| matches!(v, ColumnValue::Str(_) | ColumnValue::Null))
    {
        let unique_count = count_unique_strs(values);
        if unique_count < values.len() / 2 {
            return ColumnEncoding::Dictionary;
        }
    }

    ColumnEncoding::Raw
}

/// I64 列编码选择
fn choose_i64_encoding(values: &[Option<i64>]) -> ColumnEncoding {
    let non_null: Vec<i64> = values.iter().filter_map(|&v| v).collect();
    if non_null.is_empty() {
        return ColumnEncoding::Raw;
    }

    // 1. RLE：连续重复率
    if is_rle_candidate(&non_null) {
        return ColumnEncoding::Rle;
    }

    // 2. Delta：相邻差值范围
    // 🔴 修复 Null 交错 bug：encode_delta 在全部值上算 delta（Null→0），
    // 如果列有 Null，non_null 上的 delta 范围检查不覆盖实际编码。
    // 正确做法：有 Null 的列不用 Delta（避免 Null↦0 导致的差值越界）。
    let has_null = non_null.len() < values.len();
    if !has_null && let Some(ColumnEncoding::Delta) = delta_encoding(&non_null) {
        return ColumnEncoding::Delta;
    }

    // 3. Bit-Packing：值域范围
    if let Some(ColumnEncoding::BitPack) = bitpack_encoding(&non_null) {
        return ColumnEncoding::BitPack;
    }

    ColumnEncoding::Raw
}

/// RLE 候选判定：连续重复率 > 0.5 时适合 RLE。
fn is_rle_candidate(non_null: &[i64]) -> bool {
    let mut run_count = 1;
    for i in 1..non_null.len() {
        if non_null[i] != non_null[i - 1] {
            run_count += 1;
        }
    }
    let repeat_ratio = 1.0 - (run_count as f64 / non_null.len() as f64);
    repeat_ratio > 0.5
}

/// Delta 候选判定：相邻差值全部落在 i8 范围内时适合 Delta。
fn delta_encoding(non_null: &[i64]) -> Option<ColumnEncoding> {
    let mut max_delta = 0i64;
    let mut min_delta = 0i64;
    for i in 1..non_null.len() {
        let delta = non_null[i] - non_null[i - 1];
        if delta > max_delta {
            max_delta = delta;
        }
        if delta < min_delta {
            min_delta = delta;
        }
    }
    if max_delta <= 127 && min_delta >= -128 {
        Some(ColumnEncoding::Delta)
    } else {
        None
    }
}

/// Bit-Packing 候选判定：min ≥ 0 且 max 落在 u8/u16 范围内时适合 BitPack。
fn bitpack_encoding(non_null: &[i64]) -> Option<ColumnEncoding> {
    let min_val = *non_null.iter().min().unwrap();
    if min_val < 0 {
        return None;
    }
    let max_val = *non_null.iter().max().unwrap();
    if max_val <= 255 {
        return Some(ColumnEncoding::BitPack);
    }
    if max_val <= 65535 {
        return Some(ColumnEncoding::BitPack);
    }
    None
}

/// 统计字符串列的唯一值数
fn count_unique_strs(values: &[ColumnValue]) -> usize {
    use std::collections::HashSet;
    let mut set = HashSet::new();
    for v in values {
        if let ColumnValue::Str(s) = v {
            set.insert(s.as_str());
        }
    }
    set.len()
}

// ─── 编码/解码实现 ─────────────────────────────────────────────

/// 编码一列：`[encoding_type:u8][encoded_data...]`
pub fn encode_column(values: &[ColumnValue]) -> Vec<u8> {
    let encoding = choose_encoding(values);
    let mut buf = Vec::with_capacity(values.len() * 8);
    buf.push(encoding as u8);

    match encoding {
        ColumnEncoding::Raw => {
            // 原样存：后续由 zstd 压缩
            let serialized = crate::storage::pax_compress::serialize_column_values(values);
            buf.extend_from_slice(&serialized);
        }
        ColumnEncoding::Rle => encode_rle(values, &mut buf),
        ColumnEncoding::Delta => encode_delta(values, &mut buf),
        ColumnEncoding::BitPack => encode_bitpack(values, &mut buf),
        ColumnEncoding::Dictionary => encode_dictionary(values, &mut buf),
    }

    buf
}

/// 解码一列
pub fn decode_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.is_empty() {
        return Ok(Vec::new());
    }
    let encoding = ColumnEncoding::from_u8(data[0]).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Unknown column encoding: 0x{:02X}", data[0]),
        )
    })?;
    let payload = &data[1..];

    match encoding {
        ColumnEncoding::Raw => crate::storage::pax_compress::deserialize_column(payload),
        ColumnEncoding::Rle => decode_rle(payload),
        ColumnEncoding::Delta => decode_delta(payload),
        ColumnEncoding::BitPack => decode_bitpack(payload),
        ColumnEncoding::Dictionary => decode_dictionary(payload),
    }
}

// ─── RLE 编码 ──────────────────────────────────────────────────
//
// 格式：[count:u32][tag:u8][value_bytes...][count:u32][tag:u8]...
// 连续相同的值合并为一个 run，只存一次值 + 重复次数。

fn encode_rle(values: &[ColumnValue], buf: &mut Vec<u8>) {
    let mut i = 0;
    while i < values.len() {
        let current = &values[i];
        let mut count = 1u32;
        while (i + count as usize) < values.len() && values[i + count as usize] == *current {
            count += 1;
        }
        buf.extend_from_slice(&count.to_le_bytes());
        // 值编码：用 ColumnValue 的 Display/serialize
        encode_single_value(current, buf);
        i += count as usize;
    }
}

fn decode_rle(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let mut values = Vec::new();
    let mut pos = 0;
    while pos < data.len() {
        if pos + 4 > data.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "RLE count"));
        }
        let count = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap());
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
fn encode_delta(values: &[ColumnValue], buf: &mut Vec<u8>) {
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
        let delta = (i64s[i] - i64s[i - 1]) as i8;
        buf.push(delta as u8);
    }
}

fn decode_delta(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 12 {
        return Ok(Vec::new());
    }
    let first = i64::from_le_bytes(data[0..8].try_into().unwrap());
    let delta_count = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let mut values = vec![ColumnValue::I64(first)];
    let mut current = first;
    for i in 0..delta_count {
        let offset = 12 + i;
        if offset >= data.len() {
            break;
        }
        let delta = data[offset] as i8 as i64;
        current += delta;
        values.push(ColumnValue::I64(current));
    }
    Ok(values)
}

// ─── Bit-Packing 编码 ──────────────────────────────────────────
//
// 格式：[count:u32][min_val:i64][packed_bytes...]
// 值减去 min 后用最少字节存（启发式：0-255→1字节，0-65535→2字节）

fn encode_bitpack(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

    let min_val = *i64s.iter().min().unwrap();
    let max_val = *i64s.iter().max().unwrap();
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

fn decode_bitpack(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 12 {
        return Ok(Vec::new());
    }
    let count = u32::from_le_bytes(data[0..4].try_into().unwrap()) as usize;
    let min_val = i64::from_le_bytes(data[4..12].try_into().unwrap());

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
                if i < payload.len() {
                    values.push(ColumnValue::I64(payload[i] as i64 + min_val));
                }
            }
        }
        2 => {
            for i in 0..count {
                let offset = i * 2;
                if offset + 2 <= payload.len() {
                    let v = u16::from_le_bytes(payload[offset..offset + 2].try_into().unwrap());
                    values.push(ColumnValue::I64(v as i64 + min_val));
                }
            }
        }
        _ => {
            for i in 0..count {
                let offset = i * 8;
                if offset + 8 <= payload.len() {
                    let v = i64::from_le_bytes(payload[offset..offset + 8].try_into().unwrap());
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

fn encode_dictionary(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

fn decode_dictionary(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 4 {
        return Ok(Vec::new());
    }
    let mut pos = 0;
    let dict_size = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;

    let mut dict: Vec<String> = Vec::with_capacity(dict_size);
    for _ in 0..dict_size {
        if pos + 4 > data.len() {
            break;
        }
        let len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        if pos + len > data.len() {
            break;
        }
        dict.push(String::from_utf8_lossy(&data[pos..pos + len]).into_owned());
        pos += len;
    }

    // null bitmask 长度 + 数据
    if pos + 4 > data.len() {
        return Ok(Vec::new());
    }
    let mask_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    let mut null_words: Vec<u64> = Vec::with_capacity(mask_len);
    for _ in 0..mask_len {
        if pos + 8 > data.len() {
            break;
        }
        null_words.push(u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()));
        pos += 8;
    }

    if pos + 4 > data.len() {
        return Ok(Vec::new());
    }
    let index_count = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;

    let mut values = Vec::with_capacity(index_count);
    for i in 0..index_count {
        if pos + 4 > data.len() {
            break;
        }
        let idx = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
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

// ─── 单值编解码辅助 ────────────────────────────────────────────

fn encode_single_value(v: &ColumnValue, buf: &mut Vec<u8>) {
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

fn decode_single_value(data: &[u8], pos: usize) -> io::Result<(ColumnValue, usize)> {
    if pos >= data.len() {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "value tag"));
    }
    let tag = data[pos];
    let mut consumed = 1;
    let value = match tag {
        0x00 => ColumnValue::Null,
        0x01 => {
            if pos + 9 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "I64"));
            }
            consumed += 8;
            ColumnValue::I64(i64::from_le_bytes(
                data[pos + 1..pos + 9].try_into().unwrap(),
            ))
        }
        0x02 => {
            if pos + 9 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "F64"));
            }
            consumed += 8;
            ColumnValue::F64(f64::from_le_bytes(
                data[pos + 1..pos + 9].try_into().unwrap(),
            ))
        }
        0x03 => {
            if pos + 5 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Str len"));
            }
            let len = u32::from_le_bytes(data[pos + 1..pos + 5].try_into().unwrap()) as usize;
            consumed += 4 + len;
            if pos + 5 + len > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Str data"));
            }
            let s = String::from_utf8_lossy(&data[pos + 5..pos + 5 + len]).into_owned();
            ColumnValue::Str(s)
        }
        0x04 => {
            if pos + 2 > data.len() {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
            }
            consumed += 1;
            ColumnValue::Bool(data[pos + 1] != 0)
        }
        _ => ColumnValue::Null,
    };
    Ok((value, consumed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::columnar_store::ColumnValue;

    #[test]
    fn choose_rle_for_repetitive_i64() {
        let values = vec![ColumnValue::I64(42); 100];
        assert_eq!(choose_encoding(&values), ColumnEncoding::Rle);
    }

    #[test]
    fn choose_delta_for_sequential_i64() {
        let values: Vec<ColumnValue> = (0..1000i64).map(ColumnValue::I64).collect();
        assert_eq!(choose_encoding(&values), ColumnEncoding::Delta);
    }

    #[test]
    fn choose_bitpack_for_small_range_i64() {
        // 非连续、小范围值 → 大 delta 不在 i8 范围 → BitPack
        // 值域 [0, 200] 但 delta 会超过 127（如 0→200 = 200 > 127）
        let values: Vec<ColumnValue> = vec![
            ColumnValue::I64(200),
            ColumnValue::I64(0),
            ColumnValue::I64(150),
            ColumnValue::I64(10),
            ColumnValue::I64(199),
            ColumnValue::I64(5),
            ColumnValue::I64(180),
            ColumnValue::I64(20),
            ColumnValue::I64(170),
            ColumnValue::I64(1),
        ];
        // max delta: 0-200=-200 < -128 → 不满足 Delta → 检查 BitPack
        // 值域 [0, 200] ≤ 255 → BitPack
        assert_eq!(choose_encoding(&values), ColumnEncoding::BitPack);
    }

    #[test]
    fn choose_dictionary_for_low_cardinality_str() {
        let values: Vec<ColumnValue> = (0..100)
            .map(|i| {
                ColumnValue::Str(
                    match i % 3 {
                        0 => "active",
                        1 => "inactive",
                        _ => "deleted",
                    }
                    .into(),
                )
            })
            .collect();
        assert_eq!(choose_encoding(&values), ColumnEncoding::Dictionary);
    }

    #[test]
    fn rle_roundtrip() {
        let values = vec![
            ColumnValue::I64(1),
            ColumnValue::I64(1),
            ColumnValue::I64(1),
            ColumnValue::I64(2),
            ColumnValue::I64(2),
            ColumnValue::I64(3),
        ];
        let encoded = encode_column(&values);
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(values, decoded);
    }

    #[test]
    fn delta_roundtrip() {
        let values: Vec<ColumnValue> = (0..100i64).map(ColumnValue::I64).collect();
        let encoded = encode_column(&values);
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(values, decoded);
    }

    #[test]
    fn bitpack_roundtrip() {
        let values = vec![
            ColumnValue::I64(5),
            ColumnValue::I64(3),
            ColumnValue::I64(7),
            ColumnValue::I64(1),
            ColumnValue::I64(9),
            ColumnValue::I64(2),
            ColumnValue::I64(8),
            ColumnValue::I64(4),
            ColumnValue::I64(6),
        ];
        let encoded = encode_column(&values);
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(values, decoded);
    }

    #[test]
    fn dictionary_roundtrip() {
        let values: Vec<ColumnValue> = (0..50)
            .map(|i| {
                ColumnValue::Str(
                    match i % 3 {
                        0 => "red",
                        1 => "green",
                        _ => "blue",
                    }
                    .into(),
                )
            })
            .collect();
        let encoded = encode_column(&values);
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(values, decoded);
    }

    #[test]
    fn raw_fallback_for_short_data() {
        let values = vec![ColumnValue::I64(1), ColumnValue::I64(2)];
        assert_eq!(choose_encoding(&values), ColumnEncoding::Raw);
    }

    #[test]
    fn rle_compression_ratio() {
        // 10000 个相同值 → RLE 应远小于原始大小
        let values = vec![ColumnValue::I64(42); 10000];
        let encoded = encode_column(&values);
        // RLE: 1 byte type + 4 byte count + 1 byte tag + 8 byte value = 14 bytes
        // vs Raw: 10000 * 9 bytes = 90000 bytes
        assert!(
            encoded.len() < 100,
            "RLE 编码后应远小于原始大小，实际 {} bytes",
            encoded.len()
        );
    }
}
