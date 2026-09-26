use super::*;
pub(crate) fn encode_rle(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

pub(crate) fn decode_rle(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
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

/// 审计 AUDIT-2026-08-10-BATCH5-2.2：Delta 编码 Null 值处理
/// 状态：✅ 已修复
/// 原因：encode_delta 将非 I64 值（含 Null）映射为 0，不保留 null 标记。
/// 修复：choose_encoding 第 127 行增加 has_null 守卫，有 Null 的列不使用 Delta。
///       non_null.len() < values.len() 时跳过 Delta，选 Raw/BitPack/RLE。
pub(crate) fn encode_delta(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

pub(crate) fn decode_delta(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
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

pub(crate) fn encode_bitpack(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

pub(crate) fn decode_bitpack(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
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
