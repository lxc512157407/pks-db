/// PAX 瀛樺偍寮曟搸宸ュ叿鍑芥暟妯″潡

use crate::entity::EntityDef;
use crate::storage::columnar_store::{ColumnBlock, ColumnValue, ZoneMap, BLOCK_SIZE};
use crate::storage::gpu::{FilterOp, FilterValue};
use crate::storage::pax_backend::pax_blocks::PaxBlock;
use crate::storage::pks_backend::{CompactValue, Row, SmallStr};
use memmap2::Mmap;
use serde_json::Value;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufWriter, Read as IoRead, Write as IoWrite};
use std::mem;
use std::path::Path;
use std::sync::Arc;

// ========================================================================
// 杈呭姪鍑芥暟
// ========================================================================

/// CompactValue 鈫?ColumnValue (zero JSON, binary path)
pub fn compact_to_column_value(cv: &CompactValue) -> ColumnValue {
    match cv {
        CompactValue::Null => ColumnValue::Null,
        CompactValue::Bool(b) => ColumnValue::Bool(*b),
        CompactValue::I64(i) => ColumnValue::Int64(*i),
        CompactValue::U64(u) => ColumnValue::Int64(*u as i64),
        CompactValue::F64(f) => ColumnValue::Float64(*f),
        CompactValue::SmallStr(s) => ColumnValue::String(s.as_str().to_string()),
        CompactValue::String(s) => ColumnValue::String(s.clone()),
        CompactValue::Json(v) => json_to_column_value(v),
    }
}

/// serde_json::Value 鈫?ColumnValue (interface layer only)
pub fn json_to_column_value(v: &Value) -> ColumnValue {
    match v {
        Value::Null => ColumnValue::Null,
        Value::Bool(b) => ColumnValue::Bool(*b),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                ColumnValue::Int64(i)
            } else if let Some(f) = n.as_f64() {
                ColumnValue::Float64(f)
            } else {
                ColumnValue::Null
            }
        }
        Value::String(s) => ColumnValue::String(s.clone()),
        _ => ColumnValue::String(serde_json::to_string(v).unwrap_or_default()),
    }
}

/// ColumnValue 鈫?CompactValue
pub fn column_value_to_compact(cv: &ColumnValue) -> CompactValue {
    match cv {
        ColumnValue::Null => CompactValue::Null,
        ColumnValue::Bool(b) => CompactValue::Bool(*b),
        ColumnValue::Int64(i) => CompactValue::I64(*i),
        ColumnValue::Float64(f) => CompactValue::F64(*f),
        ColumnValue::String(s) => {
            if let Some(ss) = SmallStr::new(s) {
                CompactValue::SmallStr(ss)
            } else {
                CompactValue::String(s.clone())
            }
        }
    }
}

/// ColumnValue 鈫?serde_json::Value
#[allow(dead_code)]
pub fn column_value_to_json(cv: &ColumnValue) -> Value {
    match cv {
        ColumnValue::Null => Value::Null,
        ColumnValue::Bool(b) => Value::Bool(*b),
        ColumnValue::Int64(i) => serde_json::json!(i),
        ColumnValue::Float64(f) => serde_json::json!(f),
        ColumnValue::String(s) => Value::String(s.clone()),
    }
}

/// HashMap<String, Value> 鈫?Row
pub fn values_to_row(key: i64, values: &HashMap<String, Value>, field_names: &[String]) -> Row {
    let mut row_values = smallvec::smallvec![];
    for fname in field_names {
        let cv = match values.get(fname) {
            Some(v) => CompactValue::from_json_value(v.clone()),
            None => CompactValue::Null,
        };
        row_values.push(cv);
    }
    Row {
        key,
        field_names: Arc::new(field_names.to_vec()),
        values: row_values,
    }
}

/// 璁＄畻鍒楃殑 zone_map
pub fn compute_zone_map(data: &[ColumnValue]) -> ZoneMap {
    let mut min: Option<ColumnValue> = None;
    let mut max: Option<ColumnValue> = None;
    let mut null_count = 0;
    let mut seen = std::collections::HashSet::new();

    for v in data {
        if v.is_null() {
            null_count += 1;
            continue;
        }

        seen.insert(format!("{:?}", v));

        let cur_min = min.take();
        let cur_max = max.take();

        match (cur_min, cur_max, v) {
            (None, None, _) => {
                min = Some(v.clone());
                max = Some(v.clone());
            }
            (Some(ColumnValue::Int64(m)), Some(ColumnValue::Int64(mx)), ColumnValue::Int64(val)) => {
                min = Some(ColumnValue::Int64(m.min(*val)));
                max = Some(ColumnValue::Int64(mx.max(*val)));
            }
            (Some(ColumnValue::Float64(m)), Some(ColumnValue::Float64(mx)), ColumnValue::Float64(val)) => {
                min = Some(ColumnValue::Float64(m.min(*val)));
                max = Some(ColumnValue::Float64(mx.max(*val)));
            }
            (Some(ColumnValue::String(m)), Some(ColumnValue::String(mx)), ColumnValue::String(val)) => {
                min = Some(if val.as_str() < m.as_str() { v.clone() } else { ColumnValue::String(m) });
                max = Some(if val.as_str() > mx.as_str() { v.clone() } else { ColumnValue::String(mx) });
            }
            (prev_min, prev_max, _) => {
                min = prev_min;
                max = prev_max;
            }
        }
    }

    ZoneMap {
        min: min.unwrap_or(ColumnValue::Null),
        max: max.unwrap_or(ColumnValue::Null),
        null_count,
        distinct_count: seen.len(),
    }
}

/// 鍧楃骇 zone_map 瑁佸壀
pub fn block_may_match(
    block: &PaxBlock,
    filters: &HashMap<String, Value>,
    field_index: &HashMap<String, usize>,
) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(&col_idx) = field_index.get(field_name) {
            if col_idx < block.columns.len() {
                if let Some(ref zm) = block.columns[col_idx].zone_map {
                    let cv = json_to_column_value(filter_value);
                    if !zm.may_contain(&cv) {
                        return false;
                    }
                }
            }
        }
    }
    true
}

// 鈹€鈹€ SIMD 鍚戦噺鍖栬繃婊?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// SIMD 鍚戦噺鍖?Int64 绛夊€艰繃婊?鈥?涓€娆℃瘮杈?2 涓?i64锛岃繑鍥炲尮閰?offset
#[cfg(target_arch = "x86_64")]
pub fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    #[cfg(target_arch = "x86_64")]
    use std::arch::x86_64::*;

    let mut matches = Vec::new();
    let len = column.len();
    let target_vec = unsafe { _mm_set1_epi64x(target) };
    let mut i = 0;

    unsafe {
        while i + 2 <= len {
            let mut buf = [0i64; 2];
            for j in 0..2 {
                buf[j] = match column[i + j] {
                    ColumnValue::Int64(v) => v,
                    _ => i64::MIN,
                };
            }
            let vals = _mm_loadu_si128(buf.as_ptr() as *const _);
            let cmp = _mm_cmpeq_epi64(vals, target_vec);
            let mask = _mm_movemask_epi8(cmp) as u32;
            if mask & 0xFF != 0 {
                matches.push(i);
            }
            if mask & 0xFF00 != 0 {
                matches.push(i + 1);
            }
            i += 2;
        }
    }

    while i < len {
        if let ColumnValue::Int64(v) = column[i] {
            if v == target {
                matches.push(i);
            }
        }
        i += 1;
    }
    matches
}

/// 鏍囬噺鍥為€€锛堥潪 x86_64 骞冲彴锛?#[cfg(not(target_arch = "x86_64"))]
pub fn simd_filter_i64_eq(column: &[ColumnValue], target: i64) -> Vec<usize> {
    column
        .iter()
        .enumerate()
        .filter_map(|(i, v)| {
            if *v == ColumnValue::Int64(target) {
                Some(i)
            } else {
                None
            }
        })
        .collect()
}

/// 浠?filters 涓彁鍙?key 鑼冨洿鏉′欢 ($gt, $gte, $lt, $lte)
pub fn extract_key_range(filters: &HashMap<String, Value>) -> (Option<i64>, Option<i64>) {
    let mut low: Option<i64> = None;
    let mut high: Option<i64> = None;

    for (name, val) in filters {
        if name == "_id" || name == "id" || name == "key" {
            match val {
                Value::Number(n) => {
                    if let Some(v) = n.as_i64() {
                        low = Some(v);
                        high = Some(v);
                    }
                }
                Value::Object(obj) => {
                    for (op, v) in obj {
                        if let Some(n) = v.as_i64() {
                            match op.as_str() {
                                "$gt" => low = Some(low.map_or(n + 1, |l| l.max(n + 1))),
                                "$gte" => low = Some(low.map_or(n, |l| l.max(n))),
                                "$lt" => high = Some(high.map_or(n - 1, |h| h.min(n - 1))),
                                "$lte" => high = Some(high.map_or(n, |h| h.min(n))),
                                _ => {}
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    (low, high)
}

/// ColumnValue 鈫?f64锛堢敤浜?GPU 鎵弿杩囨护锛?pub fn column_value_to_f64(cv: &ColumnValue) -> f64 {
    match cv {
        ColumnValue::Null => 0.0,
        ColumnValue::Bool(b) => if *b { 1.0 } else { 0.0 },
        ColumnValue::Int64(i) => *i as f64,
        ColumnValue::Float64(f) => *f,
        ColumnValue::String(s) => {
            let mut hash: u64 = 0;
            for byte in s.bytes() {
                hash = hash.wrapping_mul(31).wrapping_add(byte as u64);
            }
            hash as f64
        }
    }
}

/// 瑙ｆ瀽 JSON 杩囨护鏉′欢涓?FilterOp
pub fn parse_filter_op(val: &Value) -> Option<FilterOp> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterOp::Eq(FilterValue::Int(i)))
            } else if let Some(f) = n.as_f64() {
                Some(FilterOp::Eq(FilterValue::Float(f)))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterOp::Eq(FilterValue::Str(s.clone()))),
        Value::Object(obj) => {
            if let Some(v) = obj.get("$gt") {
                number_to_filter_value(v).map(FilterOp::Gt)
            } else if let Some(v) = obj.get("$gte") {
                number_to_filter_value(v).map(FilterOp::Ge)
            } else if let Some(v) = obj.get("$lt") {
                number_to_filter_value(v).map(FilterOp::Lt)
            } else if let Some(v) = obj.get("$lte") {
                number_to_filter_value(v).map(FilterOp::Le)
            } else if let Some(v) = obj.get("$ne") {
                number_to_filter_value(v).map(FilterOp::Ne)
            } else if let Some(Value::Array(arr)) = obj.get("$in") {
                let values: Vec<FilterValue> = arr.iter().filter_map(number_to_filter_value).collect();
                if values.is_empty() {
                    None
                } else {
                    Some(FilterOp::In(values))
                }
            } else {
                None
            }
        }
        _ => None,
    }
}

fn number_to_filter_value(v: &Value) -> Option<FilterValue> {
    match v {
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(FilterValue::Int(i))
            } else if let Some(f) = n.as_f64() {
                Some(FilterValue::Float(f))
            } else {
                None
            }
        }
        Value::String(s) => Some(FilterValue::Str(s.clone())),
        _ => None,
    }
}

/// 琛岀骇杩囨护
pub fn row_matches_filters(row: &Row, filters: &HashMap<String, Value>) -> bool {
    for (field_name, filter_value) in filters {
        if let Some(cv) = row.get(field_name) {
            if !cv.eq_json(filter_value) {
                return false;
            }
        }
    }
    true
}

/// 鍘熷瓙鎿嶄綔锛堝 increment锛?pub fn apply_atomic_op(current: &ColumnValue, op: &Value) -> ColumnValue {
    match (current, op) {
        (ColumnValue::Int64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_i64() {
                ColumnValue::Int64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        (ColumnValue::Float64(cur), Value::Number(n)) => {
            if let Some(delta) = n.as_f64() {
                ColumnValue::Float64(cur + delta)
            } else {
                json_to_column_value(op)
            }
        }
        _ => json_to_column_value(op),
    }
}

// ========================================================================
// PAX 鎸佷箙鍖?// ========================================================================

const PAX_MAGIC: &[u8; 4] = b"PAX1";
const PAX_VERSION: u32 = 1;

/// PAX 鏂囦欢澶?(32 bytes)
#[derive(Copy, Clone)]
#[repr(C, packed)]
struct PaxFileHeader {
    magic: [u8; 4],
    version: u32,
    num_blocks: u32,
    num_columns: u32,
    block_size: u32,
    reserved: [u8; 12],
}

/// ColumnValue 鏍囩
const CV_NULL: u8 = 0;
const CV_INT64: u8 = 1;
const CV_FLOAT64: u8 = 2;
const CV_STRING: u8 = 3;
const CV_BOOL: u8 = 4;

/// 灏嗘暣涓〃 flush 鍒?.pax 鏂囦欢
pub fn flush_table_to_file(
    table: &mut super::pax_table::PaxTable,
    path: &Path,
    field_names: &[String],
) -> io::Result<()> {
    if !table.buffer.is_empty() {
        table.flush_buffer();
    }
    if !table.buffer_compact.is_empty() {
        table.flush_buffer_compact();
    }

    // 纭繚鎵€鏈?evicted 鍧楅兘鎭㈠
    for block_idx in 0..table.blocks.len() {
        if table.blocks.get(block_idx).map_or(false, |b| b.evicted) {
            table.ensure_block_hot(block_idx);
        }
    }

    let file = File::create(path)?;
    let mut w = BufWriter::new(file);

    let header = PaxFileHeader {
        magic: *PAX_MAGIC,
        version: PAX_VERSION,
        num_blocks: table.blocks.len() as u32,
        num_columns: field_names.len() as u32,
        block_size: BLOCK_SIZE as u32,
        reserved: [0u8; 12],
    };
    let header_bytes = unsafe {
        std::slice::from_raw_parts(
            &header as *const _ as *const u8,
            mem::size_of::<PaxFileHeader>(),
        )
    };
    w.write_all(header_bytes)?;

    for name in field_names {
        let nb = name.as_bytes();
        w.write_all(&(nb.len() as u32).to_le_bytes())?;
        w.write_all(nb)?;
    }

    for block in &table.blocks {
        write_pax_block(&mut w, block)?;
    }

    w.flush()?;
    Ok(())
}

/// 鍐欎竴涓?PaxBlock 鍒版枃浠?pub(crate) fn write_pax_block(w: &mut BufWriter<File>, block: &PaxBlock) -> io::Result<()> {
    w.write_all(&(block.row_count as u32).to_le_bytes())?;
    for &key in &block.keys {
        w.write_all(&key.to_le_bytes())?;
    }
    for &d in &block.deleted {
        w.write_all(&[d as u8])?;
    }
    for col in &block.columns {
        write_column_block(w, col)?;
    }
    Ok(())
}

/// LZ4 鍒楀帇缂╅槇鍊?const LZ4_COMPRESS_THRESHOLD: usize = 512;
/// 鍘嬬缉鏈€灏忔敹鐩婃瘮
const LZ4_MIN_RATIO: f64 = 0.85;

fn write_column_block(w: &mut BufWriter<File>, col: &ColumnBlock) -> io::Result<()> {
    let mut raw_col = Vec::new();
    raw_col.extend_from_slice(&(col.data.len() as u32).to_le_bytes());

    let enc_tag: u32 = match &col.encoding {
        crate::storage::columnar_store::Encoding::Plain => 0,
        crate::storage::columnar_store::Encoding::BitPacked { .. } => 1,
        crate::storage::columnar_store::Encoding::RLE { .. } => 2,
        crate::storage::columnar_store::Encoding::Dictionary { .. } => 3,
    };
    raw_col.extend_from_slice(&enc_tag.to_le_bytes());

    let mut cv_buf: Vec<u8> = Vec::with_capacity(col.data.len() * 12);
    for cv in &col.data {
        write_cv_to_vec(&mut cv_buf, cv);
    }
    raw_col.extend_from_slice(&cv_buf);

    for &b in &col.null_bitmap {
        raw_col.push(b as u8);
    }

    match &col.zone_map {
        Some(zm) => {
            raw_col.push(1u8);
            write_cv_to_vec(&mut raw_col, &zm.min);
            write_cv_to_vec(&mut raw_col, &zm.max);
            raw_col.extend_from_slice(&(zm.null_count as u64).to_le_bytes());
            raw_col.extend_from_slice(&(zm.distinct_count as u64).to_le_bytes());
        }
        None => {
            raw_col.push(0u8);
        }
    }

    // 灏濊瘯 LZ4 鍘嬬缉
    if raw_col.len() >= LZ4_COMPRESS_THRESHOLD {
        let compressed = lz4_flex::compress(&raw_col);
        let ratio = compressed.len() as f64 / raw_col.len() as f64;
        if ratio < LZ4_MIN_RATIO {
            w.write_all(&4u32.to_le_bytes())?;
            w.write_all(&(raw_col.len() as u32).to_le_bytes())?;
            w.write_all(&(compressed.len() as u32).to_le_bytes())?;
            w.write_all(&compressed)?;
            return Ok(());
        }
    }

    w.write_all(&raw_col)?;
    Ok(())
}

/// 鍐?ColumnValue 鍒?Vec<u8>
fn write_cv_to_vec(buf: &mut Vec<u8>, cv: &ColumnValue) {
    match cv {
        ColumnValue::Null => buf.push(CV_NULL),
        ColumnValue::Int64(v) => {
            buf.push(CV_INT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::Float64(v) => {
            buf.push(CV_FLOAT64);
            buf.extend_from_slice(&v.to_le_bytes());
        }
        ColumnValue::String(s) => {
            buf.push(CV_STRING);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(CV_BOOL);
            buf.push(*b as u8);
        }
    }
}

fn write_cv(w: &mut BufWriter<File>, cv: &ColumnValue) -> io::Result<()> {
    match cv {
        ColumnValue::Null => w.write_all(&[CV_NULL]),
        ColumnValue::Int64(v) => {
            w.write_all(&[CV_INT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::Float64(v) => {
            w.write_all(&[CV_FLOAT64])?;
            w.write_all(&v.to_le_bytes())
        }
        ColumnValue::String(s) => {
            w.write_all(&[CV_STRING])?;
            let sb = s.as_bytes();
            w.write_all(&(sb.len() as u32).to_le_bytes())?;
            w.write_all(sb)
        }
        ColumnValue::Bool(b) => {
            w.write_all(&[CV_BOOL])?;
            w.write_all(&[*b as u8])
        }
    }
}

/// 浠庢枃浠惰涓€涓?PaxBlock
#[allow(dead_code)]
pub fn read_pax_block(r: &mut File, num_columns: usize) -> io::Result<PaxBlock> {
    let mut buf4 = [0u8; 4];
    r.read_exact(&mut buf4)?;
    let row_count = u32::from_le_bytes(buf4) as usize;

    let mut keys = Vec::with_capacity(row_count);
    let mut buf8 = [0u8; 8];
    for _ in 0..row_count {
        r.read_exact(&mut buf8)?;
        keys.push(i64::from_le_bytes(buf8));
    }

    let mut deleted = vec![false; row_count];
    let mut buf1 = [0u8; 1];
    for i in 0..row_count {
        r.read_exact(&mut buf1)?;
        deleted[i] = buf1[0] != 0;
    }

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        columns.push(read_column_block(r)?);
    }

    Ok(PaxBlock {
        keys,
        columns,
        deleted,
        row_count,
        bloom: None,
        evicted: false,
    })
}

#[allow(dead_code)]
pub fn read_column_block(r: &mut File) -> io::Result<ColumnBlock> {
    let mut buf4 = [0u8; 4];
    let mut buf1 = [0u8; 1];
    let mut buf8 = [0u8; 8];

    r.read_exact(&mut buf4)?;
    let data_count = u32::from_le_bytes(buf4) as usize;

    r.read_exact(&mut buf4)?;
    let _encoding = u32::from_le_bytes(buf4);

    let mut data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        data.push(read_cv(r)?);
    }

    let mut null_bitmap = vec![false; data_count];
    for i in 0..data_count {
        r.read_exact(&mut buf1)?;
        null_bitmap[i] = buf1[0] != 0;
    }

    r.read_exact(&mut buf1)?;
    let zone_map = if buf1[0] == 1 {
        let min = read_cv(r)?;
        let max = read_cv(r)?;
        r.read_exact(&mut buf8)?;
        let null_count = u64::from_le_bytes(buf8) as usize;
        r.read_exact(&mut buf8)?;
        let distinct_count = u64::from_le_bytes(buf8) as usize;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

#[allow(dead_code)]
pub fn read_cv(r: &mut File) -> io::Result<ColumnValue> {
    let mut buf1 = [0u8; 1];
    let mut buf4 = [0u8; 4];
    let mut buf8 = [0u8; 8];
    r.read_exact(&mut buf1)?;
    match buf1[0] {
        CV_NULL => Ok(ColumnValue::Null),
        CV_INT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Int64(i64::from_le_bytes(buf8)))
        }
        CV_FLOAT64 => {
            r.read_exact(&mut buf8)?;
            Ok(ColumnValue::Float64(f64::from_le_bytes(buf8)))
        }
        CV_STRING => {
            r.read_exact(&mut buf4)?;
            let slen = u32::from_le_bytes(buf4) as usize;
            let mut sbytes = vec![0u8; slen];
            r.read_exact(&mut sbytes)?;
            Ok(ColumnValue::String(
                String::from_utf8(sbytes).map_err(io::Error::other)?,
            ))
        }
        CV_BOOL => {
            r.read_exact(&mut buf1)?;
            Ok(ColumnValue::Bool(buf1[0] != 0))
        }
        _ => Ok(ColumnValue::Null),
    }
}

/// 浠庡瓧鑺傚垏鐗囪В鏋?PaxBlock
#[allow(dead_code)]
pub fn read_pax_block_from_slice(data: &[u8], num_columns: usize) -> io::Result<(PaxBlock, usize)> {
    let mut pos = 0;

    if data.len() < 4 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "block too small"));
    }
    let row_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    let keys_size = row_count * 8;
    if data.len() < pos + keys_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "keys truncated"));
    }
    let mut keys = Vec::with_capacity(row_count);
    for i in 0..row_count {
        let off = pos + i * 8;
        keys.push(i64::from_le_bytes([
            data[off], data[off + 1], data[off + 2], data[off + 3],
            data[off + 4], data[off + 5], data[off + 6], data[off + 7],
        ]));
    }
    pos += keys_size;

    if data.len() < pos + row_count {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "deleted truncated"));
    }
    let deleted: Vec<bool> = (0..row_count).map(|i| data[pos + i] != 0).collect();
    pos += row_count;

    let mut columns = Vec::with_capacity(num_columns);
    for _ in 0..num_columns {
        let (col, consumed) = read_column_block_from_slice(&data[pos..])?;
        pos += consumed;
        columns.push(col);
    }

    Ok((PaxBlock {
        keys,
        columns,
        deleted,
        row_count,
        bloom: None,
        evicted: false,
    }, pos))
}

/// 浠庡瓧鑺傚垏鐗囪В鏋?ColumnBlock
#[allow(dead_code)]
pub fn read_column_block_from_slice(data: &[u8]) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    let data_count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
    pos += 4;

    let enc_tag = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
    pos += 4;

    // LZ4 鍘嬬缉鍒?    if enc_tag == 4 {
        let raw_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        let compressed_size = u32::from_le_bytes([data[pos], data[pos+1], data[pos+2], data[pos+3]]) as usize;
        pos += 4;
        let compressed = &data[pos..pos + compressed_size];
        pos += compressed_size;

        let raw = lz4_flex::decompress(compressed, raw_size)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        return parse_uncompressed_column(&raw, data_count).map(|(col, _)| (col, pos));
    }

    parse_uncompressed_column_from_pos(data, data_count, &mut pos).map(|col| (col, pos))
}

/// 浠庡凡瑙ｅ帇鐨勫瓧鑺傚垏鐗囪В鏋愬垪
fn parse_uncompressed_column(raw: &[u8], data_count: usize) -> io::Result<(ColumnBlock, usize)> {
    let mut pos = 0;

    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&raw[pos..])?;
        pos += consumed;
        col_data.push(cv);
    }

    let null_bitmap: Vec<bool> = (0..data_count).map(|i| raw[pos + i] != 0).collect();
    pos += data_count;

    let has_zm = raw[pos] != 0;
    pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&raw[pos..])?;
        pos += c1;
        let (max, c2) = read_cv_from_slice(&raw[pos..])?;
        pos += c2;
        let null_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        let distinct_count = u64::from_le_bytes(raw[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok((ColumnBlock {
        data: col_data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    }, pos))
}

/// 浠庡師濮嬩綅缃В鏋愭湭鍘嬬缉鍒?fn parse_uncompressed_column_from_pos(data: &[u8], data_count: usize, pos: &mut usize) -> io::Result<ColumnBlock> {
    let mut col_data = Vec::with_capacity(data_count);
    for _ in 0..data_count {
        let (cv, consumed) = read_cv_from_slice(&data[*pos..])?;
        *pos += consumed;
        col_data.push(cv);
    }

    let null_bitmap: Vec<bool> = (0..data_count).map(|i| data[*pos + i] != 0).collect();
    *pos += data_count;

    let has_zm = data[*pos] != 0;
    *pos += 1;
    let zone_map = if has_zm {
        let (min, c1) = read_cv_from_slice(&data[*pos..])?;
        *pos += c1;
        let (max, c2) = read_cv_from_slice(&data[*pos..])?;
        *pos += c2;
        let null_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        let distinct_count = u64::from_le_bytes(data[*pos..*pos + 8].try_into().unwrap()) as usize;
        *pos += 8;
        Some(ZoneMap {
            min,
            max,
            null_count,
            distinct_count,
        })
    } else {
        None
    };

    Ok(ColumnBlock {
        data: col_data,
        null_bitmap,
        zone_map,
        encoding: crate::storage::columnar_store::Encoding::Plain,
        row_count: data_count,
    })
}

/// 浠庡瓧鑺傚垏鐗囪В鏋?ColumnValue
#[allow(dead_code)]
pub fn read_cv_from_slice(data: &[u8]) -> io::Result<(ColumnValue, usize)> {
    match data[0] {
        CV_NULL => Ok((ColumnValue::Null, 1)),
        CV_INT64 => {
            let v = i64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Int64(v), 9))
        }
        CV_FLOAT64 => {
            let v = f64::from_le_bytes(data[1..9].try_into().unwrap());
            Ok((ColumnValue::Float64(v), 9))
        }
        CV_STRING => {
            let slen = u32::from_le_bytes(data[1..5].try_into().unwrap()) as usize;
            let s = String::from_utf8(data[5..5 + slen].to_vec()).map_err(io::Error::other)?;
            Ok((ColumnValue::String(s), 5 + slen))
        }
        CV_BOOL => Ok((ColumnValue::Bool(data[1] != 0), 2)),
        _ => Ok((ColumnValue::Null, 1)),
    }
}

/// 浠?.pax 鏂囦欢鍔犺浇琛?#[allow(dead_code)]
pub fn load_table_from_file(path: &Path, entity: &EntityDef) -> io::Result<super::pax_table::PaxTable> {
    let file = File::open(path)?;
    let mmap = unsafe { Mmap::map(&file)? };
    let data = &mmap[..];
    let mut pos = 0;

    let hdr_size = mem::size_of::<PaxFileHeader>();
    if data.len() < hdr_size {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "PAX file too small"));
    }
    let header = unsafe { *(data.as_ptr() as *const PaxFileHeader) };
    pos += hdr_size;

    if &header.magic != PAX_MAGIC {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid PAX magic"));
    }
    if header.version != PAX_VERSION {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsupported PAX version"));
    }

    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let _field_index: HashMap<String, usize> = field_names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.clone(), i))
        .collect();

    let mut table = super::pax_table::PaxTable::new(entity);

    for _ in 0..header.num_blocks {
        let (block, new_pos) = read_pax_block_from_slice(&data[pos..], header.num_columns as usize)?;
        pos += new_pos;
        let block_idx = table.blocks.len();

        for (offset, &key) in block.keys.iter().enumerate() {
            table.key_index.insert(key, (block_idx, offset));
        }

        if let (Some(&min_key), Some(&max_key)) = (block.keys.first(), block.keys.last()) {
            table.aeris.add_block(min_key.min(max_key), min_key.max(max_key));
        }

        table.total_rows += block.row_count;
        table.blocks.push(block);
    }

    Ok(table)
}
