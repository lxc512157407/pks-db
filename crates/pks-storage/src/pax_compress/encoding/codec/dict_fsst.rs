use super::*;
pub(crate) fn encode_dictionary(values: &[ColumnValue], buf: &mut Vec<u8>) {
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

pub(crate) fn decode_dictionary(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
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

pub(crate) fn encode_fsst_payload(values: &[ColumnValue]) -> Vec<u8> {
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

pub(crate) fn decode_fsst(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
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
                pks_common::i18n::msg("FSST blob length out of bounds", &[]),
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
                    pks_common::i18n::msg("FSST string sequence truncated", &[]),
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
                pks_common::i18n::msg("FSST string count insufficient (bitmask mismatches sequence)", &[]),
            ));
        }
    }
    Ok(values)
}
