use crate::storage::pks_backend::{CompactValue, SmallStr};
use serde_json::Value;
use std::cmp::Ordering;

pub const FORMAT_V2: u8 = 0x02;

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_batch_i64_simd(bytes: &[u8], results: &mut Vec<i64>) {
    use std::arch::x86_64::*;
    
    let n = bytes.len() / 8;
    let mut i = 0;
    
    while i + 8 <= n {
        let chunk = _mm256_loadu_si256(bytes.as_ptr().add(i * 8) as *const __m256i);
        let mask = _mm256_set1_epi64x(0x8000000000000000u64 as i64);
        let decoded = _mm256_xor_si256(chunk, mask);
        
        let mut buf: [i64; 4] = [0; 4];
        _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, decoded);
        results.extend_from_slice(&buf);
        
        i += 4;
    }
    
    while i < n {
        let encoded = u64::from_le_bytes(bytes[i * 8..(i + 1) * 8].try_into().unwrap());
        results.push((encoded ^ 0x8000000000000000) as i64);
        i += 1;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn decode_batch_f64_simd(bytes: &[u8], results: &mut Vec<f64>) {
    use std::arch::x86_64::*;
    
    let n = bytes.len() / 8;
    let mut i = 0;
    
    while i + 4 <= n {
        let chunk = _mm256_loadu_si256(bytes.as_ptr().add(i * 8) as *const __m256i);
        let sign_mask = _mm256_set1_epi64x(0x8000000000000000u64 as i64);
        
        let xored = _mm256_xor_si256(chunk, sign_mask);
        let bits = _mm256_castsi256_pd(xored);
        
        let low = _mm256_extractf128_pd(bits, 0);
        let high = _mm256_extractf128_pd(bits, 1);
        
        let mut buf_low: [f64; 2] = [0.0; 2];
        let mut buf_high: [f64; 2] = [0.0; 2];
        
        _mm_storeu_pd(buf_low.as_mut_ptr(), low);
        _mm_storeu_pd(buf_high.as_mut_ptr(), high);
        
        results.push(buf_low[0]);
        results.push(buf_low[1]);
        results.push(buf_high[0]);
        results.push(buf_high[1]);
        
        i += 4;
    }
    
    while i < n {
        let signed_bits = u64::from_le_bytes(bytes[i * 8..(i + 1) * 8].try_into().unwrap());
        let bits = signed_bits ^ ((signed_bits >> 63) * 0xFFFFFFFFFFFFFFFF);
        results.push(f64::from_bits(bits));
        i += 1;
    }
}

pub fn decode_batch_i64(bytes: &[u8], results: &mut Vec<i64>) {
    results.clear();
    results.reserve(bytes.len() / 8);
    
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe {
                decode_batch_i64_simd(bytes, results);
                return;
            }
        }
    }
    
    for chunk in bytes.chunks_exact(8) {
        let encoded = u64::from_le_bytes(chunk.try_into().unwrap());
        results.push((encoded ^ 0x8000000000000000) as i64);
    }
}

pub fn decode_batch_f64(bytes: &[u8], results: &mut Vec<f64>) {
    results.clear();
    results.reserve(bytes.len() / 8);
    
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") {
            unsafe {
                decode_batch_f64_simd(bytes, results);
                return;
            }
        }
    }
    
    for chunk in bytes.chunks_exact(8) {
        let signed_bits = u64::from_le_bytes(chunk.try_into().unwrap());
        let bits = signed_bits ^ ((signed_bits >> 63) * 0xFFFFFFFFFFFFFFFF);
        results.push(f64::from_bits(bits));
    }
}

#[derive(Debug, Clone)]
pub struct BlockIndex {
    pub min_key: i64,
    pub max_key: i64,
    pub min_values: Vec<Vec<u8>>,
    pub max_values: Vec<Vec<u8>>,
    pub offset: u64,
    pub length: u32,
    pub row_count: u32,
}

impl BlockIndex {
    pub fn is_empty(&self) -> bool {
        self.row_count == 0
    }

    pub fn get_blocks_to_scan(&self, filter_bytes: &[u8], op: u8) -> Vec<usize> {
        let min_key_bytes = encode_i64_ordered(self.min_key).to_le_bytes();
        let max_key_bytes = encode_i64_ordered(self.max_key).to_le_bytes();

        let min_cmp = compare_encoded(filter_bytes, &min_key_bytes);
        let max_cmp = compare_encoded(filter_bytes, &max_key_bytes);

        match op {
            2 => {
                if let Some(Ordering::Less) = max_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            3 => {
                if let Some(Ordering::Less) = min_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            4 => {
                if let Some(Ordering::Greater) = min_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            5 => {
                if let Some(Ordering::Greater) = max_cmp {
                    Vec::new()
                } else {
                    vec![0]
                }
            }
            _ => vec![0],
        }
    }
}

#[derive(Debug, Clone)]
pub struct ZoneMap {
    blocks: Vec<BlockIndex>,
    level_1_min: Vec<u8>,
    level_1_max: Vec<u8>,
    level_2_blocks: Vec<(u64, u64, Vec<u8>, Vec<u8>)>,
}

impl ZoneMap {
    pub fn new() -> Self {
        ZoneMap {
            blocks: Vec::new(),
            level_1_min: Vec::new(),
            level_1_max: Vec::new(),
            level_2_blocks: Vec::new(),
        }
    }

    pub fn add_block(&mut self, block: BlockIndex) {
        if self.blocks.is_empty() {
            self.level_1_min = encode_i64_ordered(block.min_key).to_le_bytes().to_vec();
            self.level_1_max = encode_i64_ordered(block.max_key).to_le_bytes().to_vec();
        } else {
            let new_min = encode_i64_ordered(block.min_key).to_le_bytes();
            let new_max = encode_i64_ordered(block.max_key).to_le_bytes();
            if compare_encoded(&new_min, &self.level_1_min) == Some(Ordering::Less) {
                self.level_1_min = new_min.to_vec();
            }
            if compare_encoded(&new_max, &self.level_1_max) == Some(Ordering::Greater) {
                self.level_1_max = new_max.to_vec();
            }
        }
        self.blocks.push(block);

        if self.blocks.len() % 16 == 0 {
            let start = (self.blocks.len() - 16) as u64;
            let end = self.blocks.len() as u64;
            let mut min_val = self.blocks[start as usize].min_key;
            let mut max_val = self.blocks[start as usize].max_key;
            for i in start..end {
                min_val = min_val.min(self.blocks[i as usize].min_key);
                max_val = max_val.max(self.blocks[i as usize].max_key);
            }
            self.level_2_blocks.push((
                start,
                end,
                encode_i64_ordered(min_val).to_le_bytes().to_vec(),
                encode_i64_ordered(max_val).to_le_bytes().to_vec(),
            ));
        }
    }

    pub fn get_candidate_blocks(&self, filter_bytes: &[u8], op: u8) -> Vec<usize> {
        if self.blocks.is_empty() {
            return Vec::new();
        }

        match op {
            2 => {
                if compare_encoded(filter_bytes, &self.level_1_max) == Some(Ordering::Greater) {
                    return Vec::new();
                }
            }
            3 => {
                if compare_encoded(filter_bytes, &self.level_1_max) == Some(Ordering::Greater) {
                    return Vec::new();
                }
            }
            4 => {
                if compare_encoded(filter_bytes, &self.level_1_min) == Some(Ordering::Less) {
                    return Vec::new();
                }
            }
            5 => {
                if compare_encoded(filter_bytes, &self.level_1_min) == Some(Ordering::Less) {
                    return Vec::new();
                }
            }
            _ => {}
        }

        let mut candidates = Vec::new();

        if !self.level_2_blocks.is_empty() {
            for (start, end, min_val, max_val) in &self.level_2_blocks {
                let include = match op {
                    2 => compare_encoded(filter_bytes, max_val) != Some(Ordering::Greater),
                    3 => compare_encoded(filter_bytes, max_val) != Some(Ordering::Greater),
                    4 => compare_encoded(filter_bytes, min_val) != Some(Ordering::Less),
                    5 => compare_encoded(filter_bytes, min_val) != Some(Ordering::Less),
                    _ => true,
                };
                if include {
                    for i in *start..*end {
                        candidates.push(i as usize);
                    }
                }
            }
        } else {
            for (i, block) in self.blocks.iter().enumerate() {
                let min_key_bytes = encode_i64_ordered(block.min_key).to_le_bytes();
                let max_key_bytes = encode_i64_ordered(block.max_key).to_le_bytes();
                let include = match op {
                    2 => compare_encoded(filter_bytes, &max_key_bytes) != Some(Ordering::Greater),
                    3 => compare_encoded(filter_bytes, &min_key_bytes) != Some(Ordering::Less),
                    4 => compare_encoded(filter_bytes, &min_key_bytes) != Some(Ordering::Less),
                    5 => compare_encoded(filter_bytes, &max_key_bytes) != Some(Ordering::Greater),
                    _ => true,
                };
                if include {
                    candidates.push(i);
                }
            }
        }

        candidates
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

pub fn encode_i64_ordered(v: i64) -> u64 {
    (v as u64) ^ 0x8000000000000000
}

pub fn compare_encoded(a: &[u8], b: &[u8]) -> Option<Ordering> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let tag_a = a[0];
    let tag_b = b[0];

    if tag_a != tag_b {
        return Some(tag_a.cmp(&tag_b));
    }

    match tag_a {
        0x00 => Some(Ordering::Equal),
        0x01 => a[1].cmp(&b[1]).into(),
        0x02 | 0x03 | 0x04 => {
            if a.len() < 9 || b.len() < 9 {
                None
            } else {
                Some(a[1..9].cmp(&b[1..9]))
            }
        }
        0x05 => {
            let len_a = u32::from_le_bytes(a[1..5].try_into().ok()?) as usize;
            let len_b = u32::from_le_bytes(b[1..5].try_into().ok()?) as usize;
            let data_a = &a[5..5 + len_a];
            let data_b = &b[5..5 + len_b];
            Some(data_a.cmp(data_b))
        }
        _ => None,
    }
}

pub fn eval_filter_binary(field_bytes: &[u8], filter_bytes: &[u8], op: u8) -> bool {
    let cmp = compare_encoded(field_bytes, filter_bytes);
    match cmp {
        Some(ord) => match op {
            0 => ord == Ordering::Equal,
            1 => ord != Ordering::Equal,
            2 => ord == Ordering::Greater,
            3 => ord != Ordering::Less,
            4 => ord == Ordering::Less,
            5 => ord != Ordering::Greater,
            _ => false,
        },
        None => false,
    }
}

pub fn encode_value_to_bytes(value: &CompactValue, buf: &mut Vec<u8>) {
    match value {
        CompactValue::Null => buf.push(0x00),
        CompactValue::Bool(b) => {
            buf.push(0x01);
            buf.push(if *b { 1 } else { 0 });
        }
        CompactValue::I64(i) => {
            buf.push(0x02);
            let encoded = encode_i64_ordered(*i);
            buf.extend_from_slice(&encoded.to_le_bytes());
        }
        CompactValue::U64(u) => {
            buf.push(0x03);
            buf.extend_from_slice(&u.to_le_bytes());
        }
        CompactValue::F64(f) => {
            buf.push(0x04);
            let bits = f.to_bits();
            let signed_bits = bits ^ ((bits >> 63) * 0xFFFFFFFFFFFFFFFF);
            buf.extend_from_slice(&signed_bits.to_le_bytes());
        }
        CompactValue::SmallStr(s) => {
            buf.push(0x05);
            let bytes = s.as_str().as_bytes();
            buf.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
            buf.extend_from_slice(bytes);
        }
        CompactValue::String(s) => {
            buf.push(0x05);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        CompactValue::Json(j) => encode_json_value(j, buf),
    }
}

fn encode_json_value(value: &Value, buf: &mut Vec<u8>) {
    match value {
        Value::Null => buf.push(0x00),
        Value::Bool(b) => {
            buf.push(0x01);
            buf.push(if *b { 1 } else { 0 });
        }
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                buf.push(0x02);
                let encoded = encode_i64_ordered(i);
                buf.extend_from_slice(&encoded.to_le_bytes());
            } else if let Some(u) = n.as_u64() {
                buf.push(0x03);
                buf.extend_from_slice(&u.to_le_bytes());
            } else if let Some(f) = n.as_f64() {
                buf.push(0x04);
                let bits = f.to_bits();
                let signed_bits = bits ^ ((bits >> 63) * 0xFFFFFFFFFFFFFFFF);
                buf.extend_from_slice(&signed_bits.to_le_bytes());
            }
        }
        Value::String(s) => {
            buf.push(0x05);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        Value::Array(arr) => {
            buf.push(0x06);
            buf.extend_from_slice(&(arr.len() as u32).to_le_bytes());
            for item in arr {
                encode_json_value(item, buf);
            }
        }
        Value::Object(obj) => {
            buf.push(0x07);
            buf.extend_from_slice(&(obj.len() as u32).to_le_bytes());
            for (k, v) in obj {
                buf.push(0x05);
                buf.extend_from_slice(&(k.len() as u32).to_le_bytes());
                buf.extend_from_slice(k.as_bytes());
                encode_json_value(v, buf);
            }
        }
    }
}

pub fn decode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    if bytes.is_empty() {
        return None;
    }

    let tag = bytes[0];
    match tag {
        0x00 => Some((CompactValue::Null, 1)),
        0x01 => {
            if bytes.len() < 2 {
                None
            } else {
                Some((CompactValue::Bool(bytes[1] != 0), 2))
            }
        }
        0x02 => {
            if bytes.len() < 9 {
                None
            } else {
                let encoded = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
                let value = (encoded ^ 0x8000000000000000) as i64;
                Some((CompactValue::I64(value), 9))
            }
        }
        0x03 => {
            if bytes.len() < 9 {
                None
            } else {
                let value = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
                Some((CompactValue::U64(value), 9))
            }
        }
        0x04 => {
            if bytes.len() < 9 {
                None
            } else {
                let signed_bits = u64::from_le_bytes(bytes[1..9].try_into().ok()?);
                let bits = signed_bits ^ ((signed_bits >> 63) * 0xFFFFFFFFFFFFFFFF);
                Some((CompactValue::F64(f64::from_bits(bits)), 9))
            }
        }
        0x05 => {
            if bytes.len() < 5 {
                None
            } else {
                let len = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                if bytes.len() < 5 + len {
                    None
                } else {
                    let s = String::from_utf8_lossy(&bytes[5..5 + len]).to_string();
                    let cv = SmallStr::new(&s)
                        .map(CompactValue::SmallStr)
                        .unwrap_or(CompactValue::String(s));
                    Some((cv, 5 + len))
                }
            }
        }
        0x06 => {
            if bytes.len() < 5 {
                None
            } else {
                let count = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                let mut pos = 5;
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    let (val, sz) = decode_value_from_bytes(&bytes[pos..])?;
                    values.push(val.to_json_value());
                    pos += sz;
                }
                Some((CompactValue::Json(Value::Array(values)), pos))
            }
        }
        0x07 => {
            if bytes.len() < 5 {
                None
            } else {
                let count = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                let mut pos = 5;
                let mut map = serde_json::Map::new();
                for _ in 0..count {
                    if pos + 5 > bytes.len() {
                        return None;
                    }
                    let key_len = u32::from_le_bytes(bytes[pos..pos + 5].try_into().ok()?) as usize;
                    pos += 5;
                    if pos + key_len > bytes.len() {
                        return None;
                    }
                    let key = String::from_utf8_lossy(&bytes[pos..pos + key_len]).to_string();
                    pos += key_len;
                    let (val, sz) = decode_value_from_bytes(&bytes[pos..])?;
                    map.insert(key, val.to_json_value());
                    pos += sz;
                }
                Some((CompactValue::Json(Value::Object(map)), pos))
            }
        }
        _ => None,
    }
}

pub fn skip_value(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }

    let tag = bytes[0];
    match tag {
        0x00 => Some(1),
        0x01 => Some(2),
        0x02 | 0x03 | 0x04 => Some(9),
        0x05 => {
            if bytes.len() < 5 {
                None
            } else {
                let len = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                Some(5 + len)
            }
        }
        0x06 => {
            if bytes.len() < 5 {
                None
            } else {
                let count = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                let mut pos = 5;
                for _ in 0..count {
                    let sz = skip_value(&bytes[pos..])?;
                    pos += sz;
                }
                Some(pos)
            }
        }
        0x07 => {
            if bytes.len() < 5 {
                None
            } else {
                let count = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
                let mut pos = 5;
                for _ in 0..count {
                    if pos + 5 > bytes.len() {
                        return None;
                    }
                    let key_len = u32::from_le_bytes(bytes[pos..pos + 5].try_into().ok()?) as usize;
                    pos += 5 + key_len;
                    let sz = skip_value(&bytes[pos..])?;
                    pos += sz;
                }
                Some(pos)
            }
        }
        _ => None,
    }
}

pub fn decode_value_from_bytes_bincode(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    use serde::Deserialize;

    #[derive(serde::Deserialize)]
    enum BincodeValue<'a> {
        Null,
        Bool(bool),
        I64(i64),
        U64(u64),
        F64(f64),
        String(&'a str),
        Array(Vec<BincodeValue<'a>>),
        Object(Vec<(&'a str, BincodeValue<'a>)>),
    }

    let value: BincodeValue = match bincode::deserialize(bytes) {
        Ok(v) => v,
        Err(_) => return None,
    };

    match value {
        BincodeValue::Null => Some((CompactValue::Null, 4)),
        BincodeValue::Bool(b) => Some((CompactValue::Bool(b), 5)),
        BincodeValue::I64(i) => Some((CompactValue::I64(i), 12)),
        BincodeValue::U64(u) => Some((CompactValue::U64(u), 12)),
        BincodeValue::F64(f) => Some((CompactValue::F64(f), 12)),
        BincodeValue::String(s) => {
            let cv = SmallStr::new(s)
                .map(CompactValue::SmallStr)
                .unwrap_or(CompactValue::String(s.to_string()));
            Some((cv, 4 + 8 + s.len()))
        }
        BincodeValue::Array(arr) => {
            let values: Vec<Value> = arr
                .into_iter()
                .map(|v| match v {
                    BincodeValue::Null => Value::Null,
                    BincodeValue::Bool(b) => Value::Bool(b),
                    BincodeValue::I64(i) => Value::Number(i.into()),
                    BincodeValue::U64(u) => Value::Number(u.into()),
                    BincodeValue::F64(f) => serde_json::Number::from_f64(f)
                        .map(Value::Number)
                        .unwrap_or(Value::Null),
                    BincodeValue::String(s) => Value::String(s.to_string()),
                    _ => Value::Null,
                })
                .collect();
            Some((CompactValue::Json(Value::Array(values)), bytes.len()))
        }
        BincodeValue::Object(vec) => {
            let mut map = serde_json::Map::new();
            for (k, v) in vec {
                match v {
                    BincodeValue::Null => map.insert(k.to_string(), Value::Null),
                    BincodeValue::Bool(b) => map.insert(k.to_string(), Value::Bool(b)),
                    BincodeValue::I64(i) => map.insert(k.to_string(), Value::Number(i.into())),
                    BincodeValue::U64(u) => map.insert(k.to_string(), Value::Number(u.into())),
                    BincodeValue::F64(f) => {
                        let val = serde_json::Number::from_f64(f)
                            .map(Value::Number)
                            .unwrap_or(Value::Null);
                        map.insert(k.to_string(), val)
                    }
                    BincodeValue::String(s) => {
                        map.insert(k.to_string(), Value::String(s.to_string()))
                    }
                    _ => map.insert(k.to_string(), Value::Null),
                };
            }
            Some((CompactValue::Json(Value::Object(map)), bytes.len()))
        }
    }
}
