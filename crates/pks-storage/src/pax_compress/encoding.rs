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

use crate::columnar_store::ColumnValue;
use std::io;

/// 单列解码值数上限（与 pax_io_read 的 MAX_ROWS 同口径：单块 ≤ 1M 行）。
/// 2026-08-28 fuzz 实证（pax_compress_fuzz）：解码器对头部声明的 count
/// 直接 `Vec::with_capacity(count)`（bitpack/dictionary/fsst/rle 五处），
/// u32 头部最大 43 亿 × 24B/值 → OOM。结构性守卫：声明超上限即判损坏。
const MAX_COLUMN_VALUES: usize = 1 << 20;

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
    /// FSST（Fast Static Symbol Table，高频子串符号表编码——高基数长字符串）。
    ///
    /// plan36 S1b 口径；crate 用 omnizip-fsst（纯 Rust 移植，自包含
    /// "序列化符号表 + 转义文本"载荷）而非 fsst v10——后者依赖 arrow-array
    /// 的 OffsetSizeTrait，违反 plan32 "存储层 Arrow-free" 原则。
    Fsst = 0x05,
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
            0x05 => Some(Self::Fsst),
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

    // 检查 Str 列（低基数 → Dictionary；高基数长串 → Fsst 候选）
    if values
        .iter()
        .all(|v| matches!(v, ColumnValue::Str(_) | ColumnValue::Null))
    {
        let unique_count = count_unique_strs(values);
        if unique_count < values.len() / 2 {
            return ColumnEncoding::Dictionary;
        }
        // FSST：高基数字符串，字节量与平均串长达标才值得符号表
        // （omnizip-fsst 的载荷 = 序列化符号表 + 转义文本，小数据会亏表开销）
        if is_fsst_candidate(values) {
            return ColumnEncoding::Fsst;
        }
    }

    ColumnEncoding::Raw
}

/// FSST 候选判定：总字节数 ≥ 4KB 且平均串长 ≥ 8（短串无子串可压，
/// 符号表开销倒挂——参考实现 FSST_LEAST_INPUT_MAX_LENGTH=5，这里取
/// 更保守的 8，宁可少选不可错选）。
fn is_fsst_candidate(values: &[ColumnValue]) -> bool {
    let mut total = 0usize;
    let mut count = 0usize;
    for v in values {
        if let ColumnValue::Str(s) = v {
            total += s.len();
            count += 1;
        }
    }
    if count == 0 || total < 4096 {
        return false;
    }
    (total / count) >= 8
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
    // 2026-08-28 fuzz 实证（pax_compress_fuzz）：与 Delta 同形 Null 交错地雷——
    // encode_bitpack 的 `_ => 0` 把 Null 映射为 0，解码后 Null 静默变 I64(0)。
    // 有 Null 的列不用 BitPack（落到 RLE/Raw，二者保留 null 标记）。
    let has_null = non_null.len() < values.len();
    if !has_null && let Some(ColumnEncoding::BitPack) = bitpack_encoding(&non_null) {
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
                buf[0] = ColumnEncoding::Raw as u8;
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
        let count = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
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
    if dict_size > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Dictionary dict_size {dict_size} exceeds MAX_COLUMN_VALUES (possible corruption)"),
        ));
    }

    let mut dict: Vec<String> = Vec::with_capacity(dict_size.min(1024));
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
    if mask_len > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Dictionary mask_len {mask_len} exceeds MAX_COLUMN_VALUES (possible corruption)"),
        ));
    }
    let mut null_words: Vec<u64> = Vec::with_capacity(mask_len.min(1024));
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
    if index_count > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Dictionary index_count {index_count} exceeds MAX_COLUMN_VALUES (possible corruption)"),
        ));
    }

    let mut values = Vec::with_capacity(index_count.min(1024));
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

// ─── FSST 编码（plan36 S1b 口径；omnizip-fsst 纯 Rust 移植） ─────
//
// 载荷格式：[null_bitmask_len:u32][bitmask words:u64...][blob_len:u32][blob]
// blob = omnizip_fsst::compress(concat)，concat = 逐非空串 [len:u32][bytes]。
// 符号表随 blob 序列化（omnizip 的 compress 输出自包含），解码零外部状态。
// 与 Dictionary 的取舍：Dictionary 对低基数（重复整串）最优；FSST 对
// 高基数长串里的高频子串（8 字节内）有效——两者由 choose_encoding 分诊。

fn encode_fsst_payload(values: &[ColumnValue]) -> Vec<u8> {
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

fn decode_fsst(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    if data.len() < 4 {
        return Ok(Vec::new());
    }
    let mut pos = 0;
    let mask_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    if mask_len > MAX_COLUMN_VALUES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Dictionary mask_len {mask_len} exceeds MAX_COLUMN_VALUES (possible corruption)"),
        ));
    }
    let mut null_words: Vec<u64> = Vec::with_capacity(mask_len.min(1024));
    for _ in 0..mask_len {
        if pos + 8 > data.len() {
            return Ok(Vec::new());
        }
        null_words.push(u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()));
        pos += 8;
    }
    if pos + 4 > data.len() {
        return Ok(Vec::new());
    }
    let blob_len = u32::from_le_bytes(data[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    if pos + blob_len > data.len() {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "FSST blob 长度越界",
        ));
    }
    let concat = omnizip_fsst::decompress(&data[pos..pos + blob_len]).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("FSST decode failed: {e}"),
        )
    })?;

    // 重建字符串序列（逐 [len:u32][bytes] 走）
    let mut strings: Vec<String> = Vec::new();
    let mut p = 0;
    while p + 4 <= concat.len() {
        let len = u32::from_le_bytes(concat[p..p + 4].try_into().unwrap()) as usize;
        p += 4;
        if p + len > concat.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "FSST 字符串序列截断",
            ));
        }
        strings.push(String::from_utf8_lossy(&concat[p..p + len]).into_owned());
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
    use crate::columnar_store::ColumnValue;

    /// 表驱动往返矩阵（校验体系补课 ③）：全编码 × 边界档案。
    ///
    /// 覆盖档案：空 / 单值 / 全 Null / 常量 / 顺序 / 小值域 / Null 交错 /
    /// 空串 / Unicode / 超长串。各编码只测其类型前提内的组合——
    /// Delta/BitPack 的 Null 守卫在 choose_encoding（有 Null 不选它们），
    /// 这里不测越界组合（那是选择器的契约）。
    macro_rules! rt {
        ($enc:expr, $encode:expr, $decode:expr, $values:expr) => {{
            let mut buf = Vec::new();
            $encode(&$values, &mut buf);
            let decoded = $decode(&buf).expect("decode 失败");
            assert_eq!(&decoded, $values, "{} roundtrip 不逐值一致", $enc);
        }};
    }

    #[test]
    fn roundtrip_matrix_all_encodings() {
        // ── I64 系档案 × {Rle, Delta, BitPack} ──
        let i64_profiles: Vec<(&str, Vec<ColumnValue>)> = vec![
            ("empty", vec![]),
            ("single", vec![ColumnValue::I64(7)]),
            ("all-null", vec![ColumnValue::Null; 64]),
            ("const", vec![ColumnValue::I64(42); 512]),
            ("seq", (0..1000i64).map(ColumnValue::I64).collect()),
            (
                "small-range",
                (0..300i64).map(|i| ColumnValue::I64(i % 100)).collect(),
            ),
        ];
        for (name, values) in &i64_profiles {
            // RLE：Null 安全（encode_single_value 走 Null 标签）
            rt!(format!("RLE/{}", name), encode_rle, decode_rle, values);
            if !values.iter().any(|v| v.is_null()) {
                // Delta/BitPack：Null 由 choose_encoding 挡，前提内才测
                rt!(format!("Delta/{}", name), encode_delta, decode_delta, values);
                rt!(format!("BitPack/{}", name), encode_bitpack, decode_bitpack, values);
            }
        }

        // ── Str 系档案 × {Dictionary, Fsst, Raw} ──
        let str_profiles: Vec<(&str, Vec<ColumnValue>)> = vec![
            ("empty", vec![]),
            ("single", vec![ColumnValue::Str("hello".into())]),
            ("all-null", vec![ColumnValue::Null; 64]),
            ("empty-strings", vec![ColumnValue::Str(String::new()); 256]),
            (
                "low-cardinality",
                (0..512i64).map(|i| ColumnValue::Str(format!("k{}", i % 8))).collect(),
            ),
            (
                "high-cardinality-long",
                tpc_h_like_comments(2048),
            ),
            (
                "unicode-mix",
                (0..256i64)
                    .map(|i| ColumnValue::Str(format!("备注-{}-日本語-٧عربية-🎉", i % 13)))
                    .collect(),
            ),
            (
                "very-long",
                (0..64i64)
                    .map(|i| ColumnValue::Str("x".repeat(1024) + &i.to_string()))
                    .collect(),
            ),
            (
                "null-interleaved",
                (0..512i64)
                    .map(|i| {
                        if i % 7 == 0 {
                            ColumnValue::Null
                        } else {
                            ColumnValue::Str(format!("row-{}", i % 40))
                        }
                    })
                    .collect(),
            ),
        ];
        for (name, values) in &str_profiles {
            rt!(format!("Dictionary/{}", name), encode_dictionary, decode_dictionary, values);
            rt!(
                format!("Fsst/{}", name),
                |v: &[ColumnValue], b: &mut Vec<u8>| b.extend_from_slice(&encode_fsst_payload(v)),
                decode_fsst,
                values
            );
            // Raw：serialize/deserialize 全档案
            let raw = crate::pax_compress::serialize_column_values(values);
            let back = crate::pax_compress::deserialize_column(&raw).expect("raw decode");
            assert_eq!(back, *values, "Raw/{} roundtrip", name);
        }

        // ── 端到端：encode_column（自动选码）全档案往返 ──
        for (name, values) in i64_profiles.iter().chain(str_profiles.iter()) {
            let enc = encode_column(values);
            let dec = decode_column(&enc).expect("decode_column 失败");
            assert_eq!(dec, *values, "auto/{} roundtrip", name);
        }
    }

    // ── FSST（plan36 S1b 口径） ──────────────────────────────────

    /// TPC-H 风格的评论文本：高基数 + 高频子串（"regular accounts"、
    /// "special requests"、"carefully " 等），FSST 的目标剖面。
    fn tpc_h_like_comments(n: usize) -> Vec<ColumnValue> {
        let words = [
            "regular", "accounts", "special", "requests", "carefully", "final", "quickly",
            "silently", "alongside", "the", "furiously", "express", "packages",
        ];
        (0..n)
            .map(|i| {
                let mut s = String::new();
                for j in 0..6 {
                    s.push_str(words[(i * 3 + j * 7 + i / 5) % words.len()]);
                    s.push(' ');
                }
                s.push_str(&format!(" id-{:06} entry-{:03}", i % 1000, i % 137));
                ColumnValue::Str(s)
            })
            .collect()
    }

    #[test]
    fn fsst_chosen_for_high_cardinality_long_strings() {
        let values = tpc_h_like_comments(2048);
        let unique: std::collections::HashSet<_> = values
            .iter()
            .filter_map(|v| match v {
                ColumnValue::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        assert!(unique.len() > values.len() / 2, "前置：高基数");
        assert_eq!(choose_encoding(&values), ColumnEncoding::Fsst);
    }

    #[test]
    fn fsst_roundtrip_with_nulls_and_unicode() {
        let mut values = tpc_h_like_comments(3000);
        // 混入 Null 与 Unicode
        for i in (0..values.len()).step_by(7) {
            values[i] = ColumnValue::Null;
        }
        for i in (0..values.len()).step_by(11) {
            values[i] = ColumnValue::Str(format!("备注 特別記事 {} ٧عربية", i));
        }
        let encoded = encode_column(&values);
        assert_eq!(encoded[0], ColumnEncoding::Fsst as u8, "应选 FSST");
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(decoded, values, "FSST roundtrip 逐值一致");
    }

    #[test]
    fn fsst_compresses_repetitive_text() {
        let values = tpc_h_like_comments(4096);
        let encoded = encode_column(&values);
        assert_eq!(encoded[0], ColumnEncoding::Fsst as u8);
        let raw_size = crate::pax_compress::serialize_column_values(&values).len();
        assert!(
            encoded.len() < raw_size,
            "FSST 应压缩重复子串文本：encoded {} vs raw {}",
            encoded.len(),
            raw_size
        );
    }

    #[test]
    fn fsst_falls_back_to_raw_when_no_gain() {
        // 高熵字符串（确定性 LCG）：无高频子串，FSST 表开销倒挂 → 回退 Raw
        let mut state = 0x2545F4914F6CDD1Du64;
        let values: Vec<ColumnValue> = (0..1024)
            .map(|_| {
                let mut s = String::with_capacity(48);
                for _ in 0..48 {
                    state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                    s.push((b'a' + ((state >> 33) % 26) as u8) as char);
                }
                ColumnValue::Str(s)
            })
            .collect();
        let encoded = encode_column(&values);
        // 选择器可能直接选 Raw（平均长 48 ≥ 8、字节量 48KB 达标 → 会进
        // Fsst 候选），encode 侧大小对账再回退——两种路径标签都应为 Raw
        assert_eq!(encoded[0], ColumnEncoding::Raw as u8);
        let decoded = decode_column(&encoded).unwrap();
        assert_eq!(decoded, values);
    }

    #[test]
    fn fsst_from_u8_roundtrip() {
        assert_eq!(ColumnEncoding::from_u8(0x05), Some(ColumnEncoding::Fsst));
        assert_eq!(ColumnEncoding::Fsst as u8, 0x05);
    }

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
