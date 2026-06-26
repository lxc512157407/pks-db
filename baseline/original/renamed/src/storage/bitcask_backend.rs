/// 鑷爺 Bitcask 寮曟搸鍚庣 - 瀹炵幇 StorageBackend trait
///
/// 鏇夸唬 pks_backend.rs锛屼娇鐢ㄨ嚜鐮?PksEngine
use crate::entity::{self, EntityDef};
use crate::error::{PksError, PksResult};
use crate::protocol::{parse_filter, FilterOp};
use crate::storage::binary_codec::{
    decode_value_from_bytes, decode_value_from_bytes_bincode, encode_i64_ordered,
    encode_value_to_bytes, eval_filter_binary, skip_value, ZoneMap, FORMAT_V2,
};
use crate::storage::bitcask::engine::PksEngine;
use crate::storage::field_index::{Bitmap, FieldIndex};
use crate::storage::pks_backend::{
    CompactValue, Row, SmallStr, StorageBackend, Transaction, TransactionStatus,
};
use parking_lot::RwLock as PLRwLock;
use serde_json::Value;
use smallvec::SmallVec;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};

// 搴忓垪鍖栨牸寮忔爣璁帮紙浠?format 妯″潡澶嶇敤锛?use super::bitcask::format::FORMAT_BINCODE;

// record_cache_key 宸茬Щ闄わ細鏀圭敤 HashMap<String, HashMap<i64, Arc<Row>>> 鍙屽眰缁撴瀯锛屾秷闄?String 鍒嗛厤

// 鐩存帴浣跨敤 CompactValue 鍜?binary_codec锛屼笉鍐嶄娇鐢?BincodeValue 涓棿灞?// 缂栫爜/瑙ｇ爜鍑芥暟浠?binary_codec 妯″潡瀵煎叆

#[derive(serde::Serialize, serde::Deserialize)]
struct BincodeRow {
    key: i64,
    values: Vec<(String, Value)>,
}

fn serialize_row_bincode(row: &Row) -> Vec<u8> {
    let bc = BincodeRow {
        key: row.key,
        values: row
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_json_value()))
            .collect(),
    };
    bincode::serialize(&bc).expect("bincode serialize failed")
}

fn bincode_row_to_row(bc: BincodeRow) -> Row {
    let mut field_names = Vec::with_capacity(bc.values.len());
    let mut values = SmallVec::with_capacity(bc.values.len());
    for (k, v) in bc.values {
        field_names.push(k);
        values.push(CompactValue::from_json_value(v));
    }
    Row {
        key: bc.key,
        field_names: Arc::new(field_names),
        values,
    }
}

fn bincode_row_to_row_shared(bc: BincodeRow, shared_fn: &Arc<Vec<String>>) -> Row {
    let values: SmallVec<[CompactValue; 8]> = bc
        .values
        .into_iter()
        .map(|(_, v)| CompactValue::from_json_value(v))
        .collect();
    Row::with_shared_fields(bc.key, shared_fn.clone(), values)
}

fn serialize_pair(key: i64, values: &HashMap<String, Value>) -> Vec<u8> {
    let bc = BincodeRow {
        key,
        values: values.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    };
    let encoded = bincode::serialize(&bc).expect("bincode serialize failed");
    let mut data = Vec::with_capacity(1 + encoded.len());
    data.push(FORMAT_BINCODE);
    data.extend_from_slice(&encoded);
    data
}

/// 搴忓垪鍖?Row锛堟牴鎹?schema 鍙敤鎬ч€夋嫨 V2 鎴?V1 鏍煎紡锛?/// V2锛堟棤瀛楁鍚?+ bitmap锛夛細schema 宸叉敞鍐岋紝瀛楁椤哄簭鐢?shared_fn 淇濊瘉
/// V1锛坆incode 甯﹀瓧娈靛悕锛夛細鏃?schema锛屽瓧娈靛悕瀛樺偍鍦ㄦ暟鎹腑
fn serialize_row(row: &Row, table: &str) -> Vec<u8> {
    let schema_fn = get_field_names(table);
    if schema_fn.is_empty() {
        // 鏃?schema 鈫?V1 鏍煎紡锛堝瓧娈靛悕瀛樺偍鍦ㄦ暟鎹腑锛岀‘淇濆弽搴忓垪鍖栨椂鍙仮澶嶏級
        let encoded = serialize_row_bincode(row);
        let mut data = Vec::with_capacity(1 + encoded.len());
        data.push(FORMAT_BINCODE);
        data.extend_from_slice(&encoded);
        data
    } else {
        serialize_row_v2(row, &schema_fn)
    }
}

/// JSON 鍥為€€鍙嶅簭鍒楀寲锛坈old path锛氭棫鏍煎紡鍏煎锛?#[cold]
fn deserialize_row_json(bytes: &[u8]) -> Option<Row> {
    let map: HashMap<String, Value> = serde_json::from_slice(bytes).ok()?;
    let field_names: Vec<String> = map.keys().cloned().collect();
    let values = field_names
        .iter()
        .map(|k| {
            map.get(k)
                .cloned()
                .map(CompactValue::from_json_value)
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    Some(Row {
        key: 0,
        field_names: Arc::new(field_names),
        values,
    })
}

/// 鍙嶅簭鍒楀寲 Row锛堝吋瀹规棫鏍煎紡 + 鏂?bincode 鏍煎紡 + V2 鏍煎紡锛?/// 鐑矾寰勪紭鍖栵細bincode 鐩存帴鍙嶅簭鍒楀寲涓?Vec<Value>锛岄伩鍏?HashMap 鏋勫缓
fn deserialize_row(bytes: &[u8], table: &str) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // V2 鏍煎紡锛氭棤瀛楁鍚?+ bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let shared_fn = get_field_names(table);
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], &shared_fn);
    }
    // V1 鏍煎紡锛歜incode with format tag
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        return Some(bincode_row_to_row(bc));
    }
    // 鏃ф牸寮忥細JSON锛堟棤鏍囪澶达紝鍚戝悗鍏煎锛?    deserialize_row_json(bytes)
}

/// 鐢ㄥ叡浜?field_names 鍙嶅簭鍒楀寲 bincode 琛岋紙scan 鐑矾寰勪笓鐢級
/// 鍋囪 bincode 瀛楁椤哄簭涓?shared_fn 涓€鑷达紝鐩存帴璺宠繃 field_names 鎻愬彇
fn deserialize_row_shared(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    // V2 鏍煎紡锛氭棤瀛楁鍚?+ bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
        return fast_scan_values_v2(key, &bytes[9..], shared_fn);
    }
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let bc: BincodeRow = bincode::deserialize(&bytes[1..]).ok()?;
        return Some(bincode_row_to_row_shared(bc, shared_fn));
    }
    // JSON 鍥為€€锛氭棤娉曞鐢?shared_fn锛堝瓧娈甸『搴忓彲鑳戒笉鍚岋級
    deserialize_row_json(bytes)
}

/// 浠?bincode 瀛楄妭娴佷腑鐩存帴瑙ｇ爜涓€涓?BincodeValue 涓?CompactValue
/// 杩斿洖 (CompactValue, bytes_consumed)锛屽け璐ヨ繑鍥?None
/// 姣?bincode::deserialize::<BincodeValue> + bincode_to_compact_value 鏇村揩锛氶浂涓棿鍒嗛厤
#[inline]
// 瑙ｇ爜鍑芥暟浠?binary_codec 妯″潡瀵煎叆

/// 蹇€?scan 璺緞锛氫粠 bincode 鍊煎瓧鑺傜洿鎺ヨВ鐮侊紝璺宠繃瀛楁鍚?/// `key`: 宸茬煡鐨?record key
/// bincode v1 缂栫爜鐨?BincodeValue 瑙ｇ爜锛坲32 variant tag + u64 瀛楃涓查暱搴︼級
/// 鏍煎紡锛歷ariant=u32(4B), 鏁版嵁鍙栧喅浜?variant
fn decode_bincode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    if bytes.len() < 4 {
        return None;
    }
    let variant = u32::from_le_bytes(bytes[0..4].try_into().unwrap());
    match variant {
        0 => Some((CompactValue::Null, 4)),
        1 => {
            if bytes.len() < 5 {
                return None;
            }
            Some((CompactValue::Bool(bytes[4] != 0), 5))
        }
        2 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = i64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::I64(v), 12))
        }
        3 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = u64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::U64(v), 12))
        }
        4 => {
            if bytes.len() < 12 {
                return None;
            }
            let v = f64::from_le_bytes(bytes[4..12].try_into().unwrap());
            Some((CompactValue::F64(v), 12))
        }
        5 => {
            if bytes.len() < 12 {
                return None;
            }
            let len = u64::from_le_bytes(bytes[4..12].try_into().unwrap()) as usize;
            if bytes.len() < 12 + len {
                return None;
            }
            let s = std::str::from_utf8(&bytes[12..12 + len]).ok()?;
            let cv = SmallStr::new(s)
                .map(CompactValue::SmallStr)
                .unwrap_or(CompactValue::String(s.to_string()));
            Some((cv, 12 + len))
        }
        6 => {
            /* Array: u32 tag + u64 count + items (璺宠繃锛岀敤 bincode::deserialize 鍥為€€) */
            None
        }
        7 => {
            /* Object: u32 tag + u64 count + entries (璺宠繃锛岀敤 bincode::deserialize 鍥為€€) */
            None
        }
        _ => None,
    }
}

fn fast_scan_values(key: i64, value_bincode: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if value_bincode.len() < 8 {
        return None;
    }
    // Vec length: u64 LE (8 bytes)
    let vec_len = u64::from_le_bytes(value_bincode[0..8].try_into().unwrap()) as usize;
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(vec_len);
    for _ in 0..vec_len {
        // Skip field name String: [u64 len][bytes]
        if value_bincode.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(value_bincode[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        // Decode bincode-encoded BincodeValue (u32 variant tags)
        if value_bincode.len() < pos {
            return None;
        }
        let (val, consumed) = decode_bincode_value_from_bytes(&value_bincode[pos..])?;
        pos += consumed;
        values.push(val);
    }
    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// 蹇€?scan 璺緞锛堝畬鏁存牸寮忥級锛氫粠瀹屾暣 bincode 瀛楄妭瑙ｇ爜
fn fast_scan_row(bytes: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if bytes.is_empty() || bytes.len() < 18 {
        return None;
    }
    match bytes[0] {
        FORMAT_BINCODE => {
            let data = &bytes[1..];
            let key = i64::from_le_bytes(data[0..8].try_into().unwrap());
            fast_scan_values(key, &data[8..], shared_fn)
        }
        FORMAT_V2 => {
            let data = &bytes[1..];
            let key = i64::from_le_bytes(data[0..8].try_into().unwrap());
            fast_scan_values_v2(key, &data[8..], shared_fn)
        }
        _ => None,
    }
}

/// V2 鏍煎紡搴忓垪鍖?Row锛氭棤瀛楁鍚?+ bitmap 鏍囪闈炵┖鍊?/// layout: [FORMAT_V2:1][key:8][bitmap:8][values...]
/// bitmap 鎸?field_names 椤哄簭锛宐it i=1 琛ㄧず绗?i 涓瓧娈甸潪绌?fn serialize_row_v2(row: &Row, field_names: &[String]) -> Vec<u8> {
    // 鏋勫缓 Row 瀛楁鍊兼煡鎵捐〃
    let num_fields = field_names.len();
    let mut bitmap: u64 = 0;
    let mut values_buf = Vec::with_capacity(64);

    // Row 鐨?field_names 涓?schema field_names 椤哄簭涓€鑷达紙閮芥潵鑷?get_field_names锛?    // 鐩存帴鎸?Row 鐨?values 椤哄簭缂栫爜
    for (i, val) in row.values.iter().enumerate() {
        if i >= num_fields {
            break;
        }
        if !val.is_null() {
            bitmap |= 1u64 << i;
            encode_value_to_bytes(val, &mut values_buf);
        }
    }

    let total_len = 1 + 8 + 8 + values_buf.len();
    let mut data = Vec::with_capacity(total_len);
    data.push(FORMAT_V2);
    data.extend_from_slice(&row.key.to_le_bytes());
    data.extend_from_slice(&bitmap.to_le_bytes());
    data.extend_from_slice(&values_buf);
    data
}

/// V2 鏍煎紡蹇€?scan 瑙ｇ爜锛氫粠 bitmap + values 鐩存帴瑙ｇ爜涓?Row
/// `data` 甯冨眬: [bitmap:8B][values...]锛堜笉鍚?FORMAT_V2 鍜?key锛?#[inline]
fn fast_scan_values_v2(key: i64, data: &[u8], shared_fn: &Arc<Vec<String>>) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = shared_fn.len();
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(num_fields);

    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            // 闈炵┖锛氳В鐮佸€?            let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
            pos += consumed;
            values.push(val);
        } else {
            // 绌哄€硷細璺宠繃
            values.push(CompactValue::Null);
        }
    }

    Some(Row::with_shared_fields(
        key,
        shared_fn.clone(),
        values.into(),
    ))
}

/// V2 鎶曞奖瑙ｇ爜锛氬埄鐢?bitmap 鍙В鐮佹寚瀹氬瓧娈碉紝璺宠繃鍏朵綑瀛楁
/// `data` 甯冨眬: [bitmap:8B][values...]锛堜笉鍚?FORMAT_V2 鍜?key锛?/// `full_fn`: 瀹屾暣 schema锛堢敤浜庣‘瀹氬瓧娈垫€绘暟鍜?bitmap 浣嶆暟锛?/// `field_indices`: 鎶曞奖瀛楁鍦?schema 涓殑浣嶇疆
/// `projected_fn`: 鎶曞奖瀛楁鍚嶅垪琛?fn fast_scan_values_v2_projected(
    key: i64,
    data: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let bitmap = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let num_fields = full_fn.len();
    // 棰勮绠楁瘡涓?schema 瀛楁鐨勫亸绉伙紙鍙绠楅潪绌哄瓧娈碉級
    // 鍚屾椂璁板綍鐩爣瀛楁鐨勫亸绉?    let mut pos = 8;
    let mut values = SmallVec::with_capacity(field_indices.len());
    let mut target_set: u64 = 0;
    for &idx in field_indices {
        if idx < 64 {
            target_set |= 1u64 << idx;
        }
    }
    for i in 0..num_fields {
        if (bitmap >> i) & 1 == 1 {
            if (target_set >> i) & 1 == 1 {
                // 鐩爣瀛楁锛氳В鐮?                let (val, consumed) = decode_value_from_bytes(&data[pos..])?;
                values.push(val);
                pos += consumed;
            } else {
                // 闈炵洰鏍囧瓧娈碉細璺宠繃
                let consumed = skip_value(&data[pos..])?;
                pos += consumed;
            }
        }
        // 绌哄€煎瓧娈碉細bitmap bit=0锛屾棤闇€鎿嶄綔
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// V1 鎶曞奖瑙ｇ爜锛氶亶鍘嗘墍鏈夊瓧娈靛悕锛屽彧瑙ｇ爜鐩爣瀛楁鐨勫€?/// `data` 甯冨眬: [vec_len:8B][str_len:8B][str_bytes][value]...锛堜笉鍚?FORMAT_BINCODE 鍜?key锛?fn fast_scan_values_v1_projected(
    key: i64,
    data: &[u8],
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if data.len() < 8 {
        return None;
    }
    let vec_len = u64::from_le_bytes(data[0..8].try_into().unwrap()) as usize;
    // 鏋勫缓 field_indices 鐨勫揩閫熸煡鎵鹃泦
    let max_idx = field_indices.iter().copied().max().unwrap_or(0);
    let mut is_target = vec![false; max_idx + 1];
    for &idx in field_indices {
        if idx <= max_idx {
            is_target[idx] = true;
        }
    }
    let mut pos = 8;
    let mut values = SmallVec::with_capacity(field_indices.len());
    for i in 0..vec_len {
        if data.len() < pos + 8 {
            return None;
        }
        let str_len = u64::from_le_bytes(data[pos..pos + 8].try_into().unwrap()) as usize;
        pos += 8 + str_len;
        if i <= max_idx && is_target[i] {
            // 鐩爣瀛楁锛氳В鐮?            let (val, consumed) = decode_bincode_value_from_bytes(&data[pos..])?;
            values.push(val);
            pos += consumed;
        } else {
            // 闈炵洰鏍囧瓧娈碉細璺宠繃
            let consumed = skip_bincode_value(&data[pos..])?;
            pos += consumed;
        }
    }
    Some(Row::with_shared_fields(
        key,
        projected_fn.clone(),
        values.into(),
    ))
}

/// 鏍煎紡鎰熺煡鐨勬姇褰卞弽搴忓垪鍖栵紙fallback 璺緞锛歠or_each_value_direct锛?#[inline(never)]
fn deserialize_row_projected_opt(
    bytes: &[u8],
    full_fn: &Arc<Vec<String>>,
    field_indices: &[usize],
    projected_fn: &Arc<Vec<String>>,
) -> Option<Row> {
    if bytes.is_empty() {
        return None;
    }
    match bytes[0] {
        FORMAT_V2 if bytes.len() > 9 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            fast_scan_values_v2_projected(key, &bytes[9..], full_fn, field_indices, projected_fn)
        }
        FORMAT_BINCODE if bytes.len() > 9 => {
            let key = i64::from_le_bytes(bytes[1..9].try_into().unwrap());
            fast_scan_values_v1_projected(key, &bytes[9..], field_indices, projected_fn)
        }
        _ => None,
    }
}

/// 浠?JSON 瀛楄妭涓彁鍙栧瓧娈碉紙鍘?extract_field_from_raw 鐨?JSON 璺緞锛?fn extract_field_from_json(json_bytes: &[u8], field: &str) -> Option<Value> {
    // 蹇€熻矾寰勶細鎼滅储 "field": 妯″紡
    let search = format!("\"{}\":", field);
    let search_bytes = search.as_bytes();
    let mut pos = 0;
    while pos + search_bytes.len() <= json_bytes.len() {
        if &json_bytes[pos..pos + search_bytes.len()] == search_bytes {
            let val_start = pos + search_bytes.len();
            // 璺宠繃绌烘牸
            let mut vs = val_start;
            while vs < json_bytes.len() && json_bytes[vs] == b' ' {
                vs += 1;
            }
            if vs < json_bytes.len() {
                // 鎵惧埌鍊肩殑缁撴潫浣嶇疆锛堥€楀彿鎴栧彸鑺辨嫭鍙凤級
                let mut depth = 0;
                let mut in_string = false;
                let mut escape = false;
                let mut end = vs;
                for &b in &json_bytes[vs..] {
                    if escape {
                        escape = false;
                        end += 1;
                        continue;
                    }
                    if b == b'\\' {
                        escape = true;
                        end += 1;
                        continue;
                    }
                    if b == b'"' {
                        in_string = !in_string;
                    }
                    if !in_string {
                        if b == b'{' || b == b'[' {
                            depth += 1;
                        } else if b == b'}' || b == b']' {
                            depth -= 1;
                            if depth < 0 {
                                break;
                            }
                        } else if b == b',' && depth == 0 {
                            break;
                        }
                    }
                    end += 1;
                }
                if end > vs {
                    let val_bytes = &json_bytes[vs..end];
                    if let Ok(val) = serde_json::from_slice::<Value>(val_bytes) {
                        return Some(val);
                    }
                }
            }
        }
        pos += 1;
    }
    None
}

/// 鎶?serde_json 鏌ヨ鏉′欢杞负 BincodeValue锛堝彧杞煡璇㈡潯浠讹紝涓嶈浆鏁版嵁锛?// 浣跨敤 binary_codec 鐨?eval_filter_binary 杩涜浜岃繘鍒舵瘮杈?
/// 璇诲彇 bincode v1 鐨?u64锛? 瀛楄妭 little-endian锛夛紝杩斿洖 (value, bytes_consumed)
fn read_bincode_u64(bytes: &[u8]) -> Option<(u64, usize)> {
    if bytes.len() < 8 {
        return None;
    }
    let val = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ]);
    Some((val, 8))
}

/// 璇诲彇 bincode v1 鐨?u32锛? 瀛楄妭 little-endian锛夛紝鐢ㄤ簬 enum variant index
fn read_bincode_u32(bytes: &[u8]) -> Option<(u32, usize)> {
    if bytes.len() < 4 {
        return None;
    }
    let val = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    Some((val, 4))
}

/// 璺宠繃涓€涓?BincodeValue 鍦ㄥ瓧鑺傛祦涓殑瀛楄妭鏁帮紙涓嶅弽搴忓垪鍖栵級
/// 杩斿洖璺宠繃鐨勫瓧鑺傛暟锛屽け璐ヨ繑鍥?None
/// 璺宠繃 V2 鏍煎紡涓殑涓€涓€硷紙u8 variant tag 缂栫爜锛?// skip_value 鍑芥暟浠?binary_codec 妯″潡瀵煎叆

fn skip_bincode_value(bytes: &[u8]) -> Option<usize> {
    if bytes.is_empty() {
        return None;
    }
    // bincode v1: enum variant 涓?u32 (4 bytes LE)
    let (variant, variant_size) = read_bincode_u32(bytes)?;
    let mut consumed = variant_size;
    match variant {
        0 => {}                     // Null: 鏃犻澶栨暟鎹?        1 => consumed += 1,         // Bool: 1 byte
        2 | 3 | 4 => consumed += 8, // I64/U64/F64: 8 bytes
        5 => {
            // String: [len: u64 LE][bytes]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size + len as usize;
        }
        6 => {
            // Array: [len: u64 LE][items...]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size;
            for _ in 0..len {
                let item_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += item_size;
            }
        }
        7 => {
            // Object: [len: u64 LE][entries...]
            let (len, len_size) = read_bincode_u64(&bytes[consumed..])?;
            consumed += len_size;
            for _ in 0..len {
                // key: String [len: u64 LE][bytes]
                let (key_len, key_len_size) = read_bincode_u64(&bytes[consumed..])?;
                consumed += key_len_size + key_len as usize;
                // value: BincodeValue
                let val_size = skip_bincode_value(&bytes[consumed..])?;
                consumed += val_size;
            }
        }
        _ => return None,
    }
    Some(consumed)
}

/// JSON 瀛楁鍖归厤鍥為€€锛坈old path锛?#[cold]
fn raw_field_matches_json(
    bytes: &[u8],
    field: &str,
    _filter_cv: &CompactValue,
    op: &FilterOp,
) -> bool {
    if let Some(field_val) = extract_field_from_json(bytes, field) {
        crate::storage::pks_backend::eval_filter_op(&CompactValue::from_json_value(field_val), op)
    } else {
        false
    }
}

/// 浠庡師濮嬩簩杩涘埗瀛楄妭涓洿鎺ユ瘮杈冨瓧娈靛€硷紙绾簩杩涘埗姣旇緝锛屾棤涓棿灞傦級
/// 浣跨敤 binary_codec 鐨?eval_filter_binary 杩涜淇濆簭浜岃繘鍒舵瘮杈?fn raw_field_matches_binary(
    bytes: &[u8],
    field: &str,
    filter_cv: &CompactValue,
    op: &FilterOp,
    shared_fn: &[String],
) -> bool {
    if bytes.is_empty() {
        return false;
    }
    // V2 鏍煎紡锛氭棤瀛楁鍚?+ bitmap
    if bytes[0] == FORMAT_V2 && bytes.len() > 17 {
        let data = &bytes[1..]; // skip FORMAT_V2 tag
                                // data: [key:8][bitmap:8][values...]
        if data.len() < 16 {
            return false;
        }
        let bitmap = u64::from_le_bytes(data[8..16].try_into().unwrap());
        // 鎵惧埌鐩爣瀛楁鍦?shared_fn 涓殑绱㈠紩
        let field_idx = match shared_fn.iter().position(|f| f == field) {
            Some(idx) => idx,
            None => return false,
        };
        // 妫€鏌?bitmap 涓搴斾綅
        if (bitmap >> field_idx) & 1 == 0 {
            // 瀛楁涓?null
            return matches!(op, FilterOp::IsNull(true));
        }
        // 璺宠繃 field_idx 涔嬪墠鐨勫€?        let mut pos = 16;
        for i in 0..field_idx {
            if (bitmap >> i) & 1 == 1 {
                match skip_value(&data[pos..]) {
                    Some(size) => pos += size,
                    None => return false,
                }
            }
        }
        // 鑾峰彇鎿嶄綔绗︿唬鐮?        let op_code = match op {
            FilterOp::Eq(_) => 0,
            FilterOp::Ne(_) => 1,
            FilterOp::Gt(_) => 2,
            FilterOp::Gte(_) => 3,
            FilterOp::Lt(_) => 4,
            FilterOp::Lte(_) => 5,
            _ => return false,
        };
        // 缂栫爜杩囨护鍊?        let mut filter_bytes = Vec::new();
        encode_value_to_bytes(filter_cv, &mut filter_bytes);
        // 鐩存帴鍦ㄤ簩杩涘埗灞傞潰姣旇緝
        return eval_filter_binary(&data[pos..], &filter_bytes, op_code);
    }
    // bincode 鏍煎紡锛堝悜鍚庡吋瀹癸級
    if bytes[0] == FORMAT_BINCODE && bytes.len() > 1 {
        let data = &bytes[1..];
        if data.len() < 8 {
            return false;
        }
        let mut pos = 8;
        let (vec_len, len_size) = match read_bincode_u64(&data[pos..]) {
            Some(v) => v,
            None => return false,
        };
        pos += len_size;

        for _ in 0..vec_len {
            let (name_len, len_size) = match read_bincode_u64(&data[pos..]) {
                Some(v) => v,
                None => return false,
            };
            pos += len_size;
            if pos + name_len as usize > data.len() {
                return false;
            }
            let name_bytes = &data[pos..pos + name_len as usize];
            pos += name_len as usize;

            if name_bytes == field.as_bytes() {
                // 瑙ｇ爜鐩爣瀛楁鐨勫€?                let (field_cv, _) = match decode_value_from_bytes_bincode(&data[pos..]) {
                    Some(v) => v,
                    None => return false,
                };
                // 缂栫爜涓や釜鍊煎苟姣旇緝
                let mut field_bytes = Vec::new();
                let mut filter_bytes = Vec::new();
                encode_value_to_bytes(&field_cv, &mut field_bytes);
                encode_value_to_bytes(filter_cv, &mut filter_bytes);
                let op_code = match op {
                    FilterOp::Eq(_) => 0,
                    FilterOp::Ne(_) => 1,
                    FilterOp::Gt(_) => 2,
                    FilterOp::Gte(_) => 3,
                    FilterOp::Lt(_) => 4,
                    FilterOp::Lte(_) => 5,
                    _ => return false,
                };
                return eval_filter_binary(&field_bytes, &filter_bytes, op_code);
            } else {
                match skip_bincode_value(&data[pos..]) {
                    Some(size) => pos += size,
                    None => return false,
                }
            }
        }
        return false;
    }
    // JSON 鏍煎紡锛堝悜鍚庡吋瀹癸級
    raw_field_matches_json(bytes, field, filter_cv, op)
}

/// 鑷爺 Bitcask 瀛樺偍鍚庣
pub struct BitcaskBackend {
    engine: PksEngine,
    transactions: RwLock<HashMap<String, Transaction>>,
    /// Per-table Field Index for indexed fields (in-memory)
    #[allow(dead_code)]
    indexes: RwLock<HashMap<String, FieldIndex>>,
    /// L2: 鐑偣缂撳瓨 鈥?鍙屽眰缁撴瀯娑堥櫎 String 鍒嗛厤锛宲arking_lot 娑堥櫎 syscall
    record_cache: PLRwLock<HashMap<String, HashMap<i64, Arc<Row>>>>,
    /// 鍧楃骇绱㈠紩锛圸one Map锛? 澶氱骇绱㈠紩鏀寔浜屽垎鏌ユ壘璺宠繃涓嶅尮閰嶅潡
    block_indexes: RwLock<HashMap<String, ZoneMap>>,
}

impl BitcaskBackend {
    /// 鎵撳紑鍐呭瓨鏁版嵁搴?    pub fn open_memory() -> PksResult<Self> {
        let engine = PksEngine::open_memory().map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: RwLock::new(HashMap::new()),
        })
    }

    /// 鎵撳紑鎸佷箙鍖栨暟鎹簱
    pub fn open_path(path: &Path) -> PksResult<Self> {
        let engine = PksEngine::open(path).map_err(|e| PksError::StorageError(e.to_string()))?;
        Ok(Self {
            engine,
            transactions: RwLock::new(HashMap::new()),
            indexes: RwLock::new(HashMap::new()),
            record_cache: PLRwLock::new(HashMap::new()),
            block_indexes: RwLock::new(HashMap::new()),
        })
    }

    /// 纭繚鍛藉悕绌洪棿瀛樺湪锛屽苟涓?i64 涓婚敭琛ㄥ惎鐢ㄧ洿鎺ユ暟缁勭储寮?    fn ensure_namespace(&self, table: &str) -> PksResult<()> {
        if self.engine.namespace_id(table).is_err() {
            // 濡傛灉鏈?entity 瀹氫箟甯?indexed fields锛岀敤甯︾储寮曠殑鐗堟湰鍒涘缓
            let indexed: Vec<String> = entity::get_entity(table)
                .map(|e| {
                    e.fields
                        .iter()
                        .filter(|f| f.indexed)
                        .map(|f| f.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            if indexed.is_empty() {
                self.engine
                    .create_namespace(table)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            } else {
                self.engine
                    .create_namespace_with_index(table, &indexed)
                    .map_err(|e| PksError::StorageError(e.to_string()))?;
            }

            // L 浼樺寲锛氫负 i64 涓婚敭琛ㄥ惎鐢ㄧ洿鎺ユ暟缁勭储寮?            if let Some(ent) = entity::get_entity(table) {
                if let Some(pk) = ent.primary_key() {
                    if pk.field_type == entity::FieldType::I64 {
                        let cap = 65536; // 鍒濆瀹归噺锛屽悗缁姩鎬佹墿瀹?                        let _ = self.engine.enable_direct_index(table, cap);
                    }
                }
            }
        }
        Ok(())
    }

    /// 淇濆瓨鍒颁簨鍔″揩鐓?    fn save_to_snapshot(&self, table: &str, key: i64, old_bytes: &[u8]) -> PksResult<()> {
        let snapshot_key = format!("{}\x00{}", table, key);
        let has_active = {
            let txns = self
                .transactions
                .read()
                .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
            txns.iter().any(|(_, txn)| {
                txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            })
        };

        if !has_active {
            return Ok(());
        }

        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;
        for (_, txn) in txns.iter_mut() {
            if txn.status == TransactionStatus::Active && !txn.snapshot.contains_key(&snapshot_key)
            {
                txn.snapshot
                    .insert(snapshot_key.clone(), old_bytes.to_vec());
            }
        }
        Ok(())
    }

    /// 鐩存帴鍐欏叆 Row锛堝叏浜岃繘鍒讹紝鏃?JSON 杞崲锛?    fn insert_row_impl(&self, table: &str, row: &Row) -> PksResult<()> {
        let data = serialize_row(row, table);
        let key_bytes = row.key.to_le_bytes();
        let offset = self
            .engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                di.set(row.key, offset);
            }
        }
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(row.key, Arc::new(row.clone()));
        Ok(())
    }

    /// 鐩存帴鎵归噺鍐欏叆 Row锛堝叏浜岃繘鍒讹紝鏃?JSON 杞崲锛?    fn insert_many_rows_impl(&self, table: &str, rows: &[(i64, Row)]) -> PksResult<()> {
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = if rows.len() <= 1024 {
            rows.iter()
                .map(|(key, row)| {
                    let data = serialize_row(row, table);
                    (key.to_le_bytes().to_vec(), data)
                })
                .collect()
        } else {
            let num_threads = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(rows.len());
            let chunk_size = (rows.len() + num_threads - 1) / num_threads;
            std::thread::scope(|s| {
                let mut handles = Vec::with_capacity(num_threads);
                for chunk in rows.chunks(chunk_size) {
                    handles.push(s.spawn(move || {
                        let mut local = Vec::with_capacity(chunk.len());
                        for (key, row) in chunk {
                            let data = serialize_row(row, table);
                            local.push((key.to_le_bytes().to_vec(), data));
                        }
                        local
                    }));
                }
                let mut result = Vec::with_capacity(rows.len());
                for h in handles {
                    result.extend(h.join().unwrap());
                }
                result
            })
        };

        let offsets = self
            .engine
            .insert_many(table, &pairs)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        if let Some(ns) = self.engine.get_ns_runtime_arc(table) {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                for (i, &off) in offsets.iter().enumerate() {
                    di.set(rows[i].0, off);
                }
            }
        }
        {
            let mut cache = self.record_cache.write();
            let table_cache = cache.entry(table.to_string()).or_default();
            for (key, row) in rows {
                table_cache.insert(*key, Arc::new(row.clone()));
            }
        }
        Ok(())
    }

    /// Update field index for a single record
    #[allow(dead_code)]
    fn update_index(&self, table: &str, key: i64, values: &HashMap<String, Value>) {
        // Check which fields are indexed
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for field_name in &indexed_fields {
            if let Some(val) = values.get(field_name) {
                let val_str = match val {
                    Value::Number(n) => n.to_string(),
                    Value::String(s) => s.clone(),
                    Value::Bool(b) => b.to_string(),
                    Value::Null => "null".to_string(),
                    _ => serde_json::to_string(val).unwrap_or_default(),
                };
                idx.add_record(field_name, &val_str, key as u32);
            }
        }
    }

    /// Batch update field index for multiple records (single lock acquisition)
    #[allow(dead_code)]
    fn update_index_batch(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) {
        let indexed_fields: Vec<String> = if let Some(entity) = entity::get_entity(table) {
            entity
                .fields
                .iter()
                .filter(|f| f.indexed)
                .map(|f| f.name.clone())
                .collect()
        } else {
            return;
        };

        if indexed_fields.is_empty() {
            return;
        }

        let mut indexes = match self.indexes.write() {
            Ok(guard) => guard,
            Err(_) => return,
        };

        let idx = indexes
            .entry(table.to_string())
            .or_insert_with(|| FieldIndex::new(0));

        for (key, values) in rows {
            for field_name in &indexed_fields {
                if let Some(val) = values.get(field_name) {
                    let val_str = match val {
                        Value::Number(n) => n.to_string(),
                        Value::String(s) => s.clone(),
                        Value::Bool(b) => b.to_string(),
                        Value::Null => "null".to_string(),
                        _ => serde_json::to_string(val).unwrap_or_default(),
                    };
                    idx.add_record(field_name, &val_str, *key as u32);
                }
            }
        }
    }

    /// Use field index to look up matching keys for equality filters.
    /// Returns None if no indexed field can be used.
    #[allow(dead_code)]
    fn index_lookup(&self, table: &str, filters: &HashMap<String, Value>) -> Option<Vec<i64>> {
        let indexes = self.indexes.read().ok()?;
        let idx = indexes.get(table)?;

        // Try to find eq filters on indexed fields
        let mut result_bitmap: Option<Bitmap> = None;
        let mut used_index = false;

        for (field, val) in filters {
            // Only use for simple eq: val is a primitive (not an operator object)
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                continue;
            }

            // Check if this field is indexed
            if idx.indexed_fields().is_empty() || !idx.indexed_fields().contains(&field.as_str()) {
                continue;
            }

            let val_str = match val {
                Value::Number(n) => n.to_string(),
                Value::String(s) => s.clone(),
                Value::Bool(b) => b.to_string(),
                Value::Null => "null".to_string(),
                _ => continue,
            };

            if let Some(bm) = idx.get_eq(field, &val_str) {
                used_index = true;
                result_bitmap = Some(match result_bitmap {
                    Some(existing) => existing.and(bm),
                    None => bm.clone(),
                });
            } else {
                // Value not in index 鈫?no matches
                used_index = true;
                result_bitmap = Some(Bitmap::new());
            }
        }

        if !used_index {
            return None;
        }

        let bm = result_bitmap?;
        Some(bm.iter_set().map(|pos| pos as i64).collect())
    }
}

/// 浠庡叏灞€ Entity 娉ㄥ唽琛ㄨ幏鍙栬〃鐨勫瓧娈靛悕椤哄簭锛圓rc 鍏变韩锛宻can 鐑矾寰勫鐢級
fn get_field_names(table: &str) -> Arc<Vec<String>> {
    Arc::new(
        crate::entity::get_entity(table)
            .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
            .unwrap_or_default(),
    )
}

/// 浠?HashMap 鏋勯€?Row锛堜娇鐢?schema 瀛楁椤哄簭锛?fn hashmap_to_row(key: i64, map: &HashMap<String, Value>, field_names: &Arc<Vec<String>>) -> Row {
    if field_names.is_empty() {
        // Fallback: 鐢?HashMap 鐨勯敭椤哄簭锛堜笉绋冲畾锛屼粎鐢ㄤ簬鏃?schema 鐨勫満鏅級
        let fn_vec: Vec<String> = map.keys().cloned().collect();
        let values = fn_vec
            .iter()
            .map(|k| {
                map.get(k)
                    .cloned()
                    .map(CompactValue::from_json_value)
                    .unwrap_or(CompactValue::Null)
            })
            .collect();
        return Row {
            key,
            field_names: Arc::new(fn_vec),
            values,
        };
    }
    let values = field_names
        .iter()
        .map(|f| {
            map.get(f.as_str())
                .cloned()
                .map(CompactValue::from_json_value)
                .unwrap_or(CompactValue::Null)
        })
        .collect();
    Row {
        key,
        field_names: field_names.clone(),
        values,
    }
}

impl StorageBackend for BitcaskBackend {
    fn open(&self, _path: &Path) -> PksResult<()> {
        unimplemented!("浣跨敤 BitcaskBackend::open_path() 鎴?open_memory()")
    }

    fn create_table(&self, entity: &EntityDef) -> PksResult<()> {
        crate::entity::register_entity(entity.clone());
        self.ensure_namespace(&entity.table_name)?;
        Ok(())
    }

    fn insert(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = get_field_names(table);
        let row = hashmap_to_row(key, &values, &field_names);
        BitcaskBackend::insert_row_impl(self, table, &row)
    }

    fn insert_binary(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let field_names = get_field_names(table);

        let row = Row {
            key,
            field_names: field_names.clone(),
            values: values.to_vec().into(),
        };

        BitcaskBackend::insert_row_impl(self, table, &row)
    }

    fn insert_many(&self, table: &str, rows: &[(i64, HashMap<String, Value>)]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }

        let field_names = get_field_names(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(key, values)| {
                let row = hashmap_to_row(*key, values, &field_names);
                (*key, row)
            })
            .collect();

        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
    }

    fn insert_many_binary(&self, table: &str, rows: &[(i64, &[CompactValue])]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        if rows.is_empty() {
            return Ok(());
        }

        let field_names = get_field_names(table);
        let binary_rows: Vec<_> = rows
            .iter()
            .map(|(key, values)| {
                let row = Row {
                    key: *key,
                    field_names: field_names.clone(),
                    values: values.to_vec().into(),
                };
                (*key, row)
            })
            .collect();

        BitcaskBackend::insert_many_rows_impl(self, table, &binary_rows)
    }

    fn get(&self, table: &str, key: i64) -> PksResult<Option<Arc<Row>>> {
        // L2 缂撳瓨鍛戒腑锛氱洿鎺ヨ繑鍥?Arc<Row>锛堜粎鍘熷瓙寮曠敤璁℃暟 +1锛岄浂鍫嗗垎閰嶏級
        if let Some(cached) = self
            .record_cache
            .read()
            .get(table)
            .and_then(|m| m.get(&key))
            .cloned()
        {
            return Ok(Some(cached));
        }
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => {
                let row = deserialize_row(&bytes, table)
                    .ok_or_else(|| PksError::StorageError("鍙嶅簭鍒楀寲 Row 澶辫触".into()))?;
                let arc_row = Arc::new(row);
                self.record_cache
                    .write()
                    .entry(table.to_string())
                    .or_default()
                    .insert(key, Arc::clone(&arc_row));
                Ok(Some(arc_row))
            }
            None => Ok(None),
        }
    }

    /// 闆跺弽搴忓垪鍖栧彇鍘熷瀛楄妭锛堢洿鎺ヤ粠寮曟搸璇诲彇锛屼笉缁忚繃 Row 缂撳瓨锛?    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        match self
            .engine
            .get(table, &key.to_le_bytes())
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            Some(bytes) => Ok(Some(Arc::new(bytes))),
            None => Ok(None),
        }
    }

    fn update(&self, table: &str, key: i64, values: HashMap<String, Value>) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 鑾峰彇鏃у€煎苟淇濆瓨鍒颁簨鍔″揩鐓?        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            }
        };

        for (k, v) in values {
            row.set(&k, CompactValue::from_json_value(v));
        }

        row.key = key;
        let data = serialize_row(&row, table);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // Inline cache锛氭洿鏂板悗鍒锋柊缂撳瓨
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn update_binary(&self, table: &str, key: i64, updates: &[CompactValue]) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 鑾峰彇鏃у€煎苟淇濆瓨鍒颁簨鍔″揩鐓?        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        // 鑾峰彇瀛楁鍚嶅垪琛?        let field_names = get_field_names(table);
        
        // 鏋勫缓鏇存柊鍚庣殑琛?        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: field_names.clone(),
                values: SmallVec::new(),
            }
        };

        // 搴旂敤鏇存柊
        for (i, val) in updates.iter().enumerate() {
            if i < field_names.len() {
                row.set(&field_names[i], val.clone());
            }
        }

        row.key = key;
        let data = serialize_row(&row, table);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // Inline cache锛氭洿鏂板悗鍒锋柊缂撳瓨
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &HashMap<String, Value>,
    ) -> PksResult<()> {
        self.ensure_namespace(table)?;
        let key_bytes = key.to_le_bytes();

        // 鑾峰彇鏃у€煎苟淇濆瓨鍒颁簨鍔″揩鐓?        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        let mut row = if let Some(bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            deserialize_row(&bytes, table).unwrap_or_else(|| Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            })
        } else {
            Row {
                key,
                field_names: get_field_names(table),
                values: SmallVec::new(),
            }
        };

        for (k, v) in atomic_data {
            if let Some(op) = crate::protocol::parse_update_operation(v) {
                if let Some(existing_val) = row.get_mut(k) {
                    crate::storage::pks_backend::apply_update_operation_to_value(
                        existing_val,
                        &op,
                    )?;
                }
            } else {
                row.set(k, CompactValue::from_json_value(v.clone()));
            }
        }

        row.key = key;
        let data = serialize_row(&row, table);
        self.engine
            .insert(table, &key_bytes, &data)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // Inline cache锛氬師瀛愭洿鏂板悗鍒锋柊缂撳瓨
        self.record_cache
            .write()
            .entry(table.to_string())
            .or_default()
            .insert(key, Arc::new(row));
        Ok(())
    }

    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        let key_bytes = key.to_le_bytes();

        // 淇濆瓨鏃у€煎埌浜嬪姟蹇収
        if let Some(old_bytes) = self
            .engine
            .get(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?
        {
            self.save_to_snapshot(table, key, &old_bytes)?;
        }

        self.engine
            .remove(table, &key_bytes)
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        // 澶辨晥 L2 缂撳瓨
        if let Some(table_cache) = self.record_cache.write().get_mut(table) {
            table_cache.remove(&key);
        }
        Ok(())
    }

    fn scan(&self, table: &str) -> PksResult<Vec<Row>> {
        let shared_fn = get_field_names(table);
        let has_direct = self
            .engine
            .get_ns_runtime_arc(table)
            .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
            .unwrap_or(false);
        // 闆舵嫹璐濊矾寰勶細scan_direct_foreach 鐩存帴浠?mmap 鍒囩墖瑙ｇ爜锛屾棤涓棿 Vec<u8> 鍒嗛厤
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let row = if fmt == FORMAT_V2 {
                    fast_scan_values_v2(key, data, &shared_fn)
                } else {
                    fast_scan_values(key, data, &shared_fn)
                };
                if let Some(row) = row {
                    unsafe {
                        std::ptr::write(ptr.add(count), row);
                    }
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            // fallback: hash index + 鍥炶皟璺緞
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Some(row) = fast_scan_row(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        // DirectIndex 宸叉寜 key 鎺掑簭锛宧ash index 闇€瑕佹帓搴?        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    /// 鎶曞奖鎵弿 鈥?鍙弽搴忓垪鍖栨寚瀹氬瓧娈碉紝璺宠繃鍏朵綑瀛楁鐨勮В鐮?    /// 浼樺寲璺緞锛欴irectIndex mmap 鐩存壂 + V2 bitmap 璺宠繃 + 鍙В鐮佺洰鏍囧瓧娈?    fn scan_projected(&self, table: &str, fields: &[String]) -> PksResult<Vec<Row>> {
        if fields.is_empty() {
            return self.scan(table);
        }
        let shared_fn = get_field_names(table);
        // 璁＄畻鎶曞奖瀛楁鍦?schema 涓殑浣嶇疆
        let field_indices: Vec<usize> = fields
            .iter()
            .filter_map(|f| shared_fn.iter().position(|s| s == f))
            .collect();
        if field_indices.is_empty() {
            return Ok(Vec::new());
        }
        let projected_fn: Arc<Vec<String>> = Arc::new(
            field_indices
                .iter()
                .map(|&i| shared_fn[i].clone())
                .collect(),
        );
        let has_direct = self
            .engine
            .get_ns_runtime_arc(table)
            .and_then(|ns| ns.direct_index.read().as_ref().map(|_| true))
            .unwrap_or(false);
        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        if capacity == 0 {
            return Ok(Vec::new());
        }
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);
        let used_direct = if has_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            let ptr = rows.as_mut_ptr();
            let mut count = 0usize;
            let result = self.engine.scan_direct_foreach(table, |key, fmt, data| {
                if count >= capacity {
                    return;
                }
                let row = if fmt == FORMAT_V2 {
                    fast_scan_values_v2_projected(key, data, sf, fi, pf)
                } else {
                    fast_scan_values_v1_projected(key, data, fi, pf)
                };
                if let Some(row) = row {
                    unsafe {
                        std::ptr::write(ptr.add(count), row);
                    }
                    count += 1;
                }
            });
            if result.is_ok() {
                unsafe {
                    rows.set_len(count);
                }
                true
            } else {
                false
            }
        } else {
            false
        };
        if !used_direct {
            let pf = &projected_fn;
            let fi = &field_indices;
            let sf = &shared_fn;
            self.engine
                .for_each_value_direct(table, |value_bytes| {
                    if let Some(row) = deserialize_row_projected_opt(value_bytes, sf, fi, pf) {
                        rows.push(row);
                    }
                })
                .map_err(|e| PksError::StorageError(e.to_string()))?;
        }
        if !has_direct {
            rows.sort_unstable_by_key(|r| r.key);
        }
        Ok(rows)
    }

    /// 鍘熷瀛楄妭鎵弿 鈥?闆跺弽搴忓垪鍖栧紑閿€锛屾€ц兘涓?emdb 瀵规爣
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        // 浼樺厛浣跨敤 DirectIndex 闆跺洖璋冩壂鎻忚矾寰?        if let Ok(result) = self.engine.scan_raw_direct(table) {
            return Ok(result);
        }
        // fallback锛歨ash index + 鍥炶皟璺緞
        let mut result: Vec<(i64, Vec<u8>)> = Vec::new();
        self.engine
            .for_each_value(table, |value_bytes| {
                if !value_bytes.is_empty()
                    && value_bytes[0] == FORMAT_BINCODE
                    && value_bytes.len() > 9
                {
                    let key = i64::from_le_bytes(value_bytes[1..9].try_into().unwrap());
                    let raw = value_bytes[9..].to_vec();
                    result.push((key, raw));
                } else if !value_bytes.is_empty() {
                    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(value_bytes) {
                        if let Some(key) = val.get("key").and_then(|k| k.as_i64()) {
                            result.push((key, value_bytes.to_vec()));
                        }
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        result.sort_unstable_by_key(|(k, _)| *k);
        Ok(result)
    }

    /// 鎺掑簭绱㈠紩浜屽垎鑼冨洿鏌ユ壘锛堣繑鍥?record_ptr 鍒楄〃锛?    fn find_range_sorted(&self, field: &str, low: f64, high: f64) -> Vec<u64> {
        self.engine.find_range_sorted(field, low, high)
    }

    fn scan_filtered(&self, table: &str, filters: &HashMap<String, Value>) -> PksResult<Vec<Row>> {
        if filters.is_empty() {
            return self.scan(table);
        }

        // Extract single-table filters (v0.5 multi-table format)
        let single_filters: HashMap<String, Value> = match filters.get(table) {
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => {
                // Try using filters directly (single-table format)
                filters.clone()
            }
        };

        if single_filters.is_empty() {
            return self.scan(table);
        }

        let shared_fn = get_field_names(table);

        // 鐢?engine 鐨?field index 鐩存帴瀹氫綅锛堟瘮 backend 鐨?key 涓浆鏇村揩锛?        // 鎵惧嚭绗竴涓瓑鍊艰繃婊ゆ潯浠剁敤浜庣储寮曟煡鎵?        let indexed_field = single_filters.iter().find(|(field, val)| {
            let is_primitive = matches!(
                val,
                Value::Number(_) | Value::String(_) | Value::Bool(_) | Value::Null
            );
            if !is_primitive {
                return false;
            }
            if let Some(entity) = entity::get_entity(table) {
                entity.fields.iter().any(|f| f.indexed && f.name == **field)
            } else {
                false
            }
        });

        if let Some((idx_field, idx_val)) = indexed_field {
            // 棰勮绠楅潪绱㈠紩杩囨护鏉′欢锛堢敤浜庡師濮嬪瓧鑺傝繃婊わ級
            let remaining_filters: Vec<(String, CompactValue, FilterOp)> = single_filters
                .iter()
                .filter(|(field, _val)| {
                    // 璺宠繃宸茶蛋绱㈠紩鐨勫瓧娈?                    if let Some(entity) = entity::get_entity(table) {
                        !entity.fields.iter().any(|f| f.indexed && f.name == **field)
                    } else {
                        true
                    }
                })
                .map(|(field, val)| {
                    let cv_val = CompactValue::from_json_value(val.clone());
                    let op = parse_filter(field, val);
                    (field.clone(), cv_val, op)
                })
                .collect();

            // engine 鐩存帴閫氳繃 field index 瀹氫綅 鈫?杩斿洖 (key, value) 瀵?            let entries = self
                .engine
                .query_by_field(table, idx_field, idx_val)
                .map_err(|e| PksError::StorageError(e.to_string()))?;

            // P0 浼樺寲锛氬厛鍦ㄥ師濮嬪瓧鑺備笂杩囨护锛屽啀鍙嶅簭鍒楀寲锛堢渷鎺変笉鍖归厤璁板綍鐨勫弽搴忓垪鍖栧紑閿€锛?            let mut rows: Vec<Row> = if remaining_filters.is_empty() {
                // 娌℃湁棰濆杩囨护鏉′欢锛岀洿鎺ュ弽搴忓垪鍖栨墍鏈夌储寮曞懡涓褰?                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| deserialize_row_shared(&value_bytes, &shared_fn))
                    .collect()
            } else {
                // 鏈夐澶栬繃婊ゆ潯浠讹細鍏堝湪鍘熷瀛楄妭涓婃鏌ワ紝鍙弽搴忓垪鍖栭€氳繃鐨勮褰?                entries
                    .into_iter()
                    .filter_map(|(_, value_bytes)| {
                        let passes = remaining_filters.iter().all(|(field, cv_val, op)| {
                            raw_field_matches_binary(&value_bytes, field, cv_val, op, &shared_fn)
                        });
                        if passes {
                            deserialize_row_shared(&value_bytes, &shared_fn)
                        } else {
                            None
                        }
                    })
                    .collect()
            };

            rows.sort_by_key(|r| r.key);
            return Ok(rows);
        }

        // No index available: 鏍稿績浼樺寲璺緞 鈥?鍦ㄤ簩杩涘埗绌洪棿鍖归厤锛屼笉杞崲涓?Value
        // 1. 鎶婃煡璇㈡潯浠惰浆涓?CompactValue锛堝彧鍋氫竴娆★級
        let binary_filters: Vec<(String, CompactValue, FilterOp)> = single_filters
            .iter()
            .map(|(field, val)| {
                let cv = CompactValue::from_json_value(val.clone());
                let op = parse_filter(field, val);
                (field.clone(), cv, op)
            })
            .collect();

        // 2. BlockIndex 瑁佸壀锛氫娇鐢ㄤ簩鍒嗘煡鎵捐烦杩囦笉鍖归厤鐨勫潡
        // 妫€鏌ユ槸鍚︽湁 key 瀛楁鐨勮寖鍥磋繃婊ゆ潯浠?        let key_filter: Option<(i64, u8)> = single_filters.get("key").and_then(|val| {
            val.as_i64().map(|v| {
                // 榛樿浣跨敤 >= 鎿嶄綔绗?                (v, 3) // op=3 means Ge
            })
        });

        // 灏濊瘯浣跨敤 BlockIndex 杩涜瑁佸壀
        let should_use_block_index = key_filter.is_some() && {
            let block_indexes = self.block_indexes.read().unwrap();
            block_indexes
                .get(table)
                .map(|idx| !idx.is_empty())
                .unwrap_or(false)
        };

        // 3. 鍦ㄥ師濮嬪瓧鑺傞噷鍖归厤锛堥浂 Value 杞崲锛?        let capacity = self.engine.count(table).unwrap_or(0) as usize;
        let mut rows: Vec<Row> = Vec::with_capacity(capacity);

        // 妫€鏌?ZoneMap 鏄惁鍙互瑁佸壀锛堝鏋滃潡绱㈠紩琛ㄦ槑娌℃湁鍖归厤鐨勫潡锛岀洿鎺ヨ繑鍥炵┖锛?        let has_empty_blocks = should_use_block_index && key_filter.is_some() && {
            let (filter_value, op) = key_filter.unwrap();
            let filter_bytes = encode_i64_ordered(filter_value).to_le_bytes().to_vec();

            let block_indexes = self.block_indexes.read().unwrap();
            block_indexes
                .get(table)
                .map(|idx| idx.get_candidate_blocks(&filter_bytes, op).is_empty())
                .unwrap_or(false)
        };

        if has_empty_blocks {
            return Ok(Vec::new());
        }

        // 鍦ㄥ師濮嬪瓧鑺傞噷鍖归厤锛堥浂 Value 杞崲锛?        // 浣跨敤 DirectIndex mmap 閬嶅巻锛堣烦杩?hash index 鐨?collect+sort 寮€閿€锛?        self.engine
            .for_each_value_direct(table, |value_bytes| {
                let passes = binary_filters.iter().all(|(field, cv_val, op)| {
                    raw_field_matches_binary(value_bytes, field, cv_val, op, &shared_fn)
                });
                if passes {
                    if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                        rows.push(row);
                    }
                }
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        rows.sort_unstable_by_key(|r| r.key);
        Ok(rows)
    }

    fn scan_range(&self, table: &str, start: i64, end: i64) -> PksResult<Vec<Row>> {
        let values = self
            .engine
            .iter_values_where(table, |key| {
                if key.len() != 8 {
                    return false;
                }
                let key = i64::from_le_bytes(key.try_into().unwrap());
                key >= start && key < end
            })
            .map_err(|e| PksError::StorageError(e.to_string()))?;

        // P0 浼樺寲锛歩ter_values_where 宸茬粡鎸?key 鑼冨洿杩囨护锛岃繖閲岀洿鎺ュ弽搴忓垪鍖?        let shared_fn = get_field_names(table);
        let mut rows: Vec<Row> = Vec::with_capacity(values.len());
        for value_bytes in &values {
            if let Some(row) = deserialize_row_shared(value_bytes, &shared_fn) {
                rows.push(row);
            }
        }
        rows.sort_unstable_by_key(|row| row.key);
        Ok(rows)
    }

    fn count(&self, table: &str) -> PksResult<u64> {
        self.engine
            .count(table)
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn flush(&self) -> PksResult<()> {
        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))
    }

    fn begin(&self, txn_id: &str) -> PksResult<Transaction> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        if txns.contains_key(txn_id) {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 宸插瓨鍦?,
                txn_id
            )));
        }

        let txn = Transaction {
            txn_id: txn_id.to_string(),
            status: TransactionStatus::Active,
            snapshot: HashMap::new(),
        };

        txns.insert(txn_id.to_string(), txn.clone());
        Ok(txn)
    }

    fn commit(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
                txn_id
            )));
        }

        self.engine
            .flush()
            .map_err(|e| PksError::StorageError(e.to_string()))?;
        txn.status = TransactionStatus::Committed;
        Ok(())
    }

    fn rollback(&self, txn_id: &str) -> PksResult<()> {
        let mut txns = self
            .transactions
            .write()
            .map_err(|_| PksError::DatabaseError("浜嬪姟閿佽幏鍙栧け璐?.into()))?;

        let txn = txns
            .get_mut(txn_id)
            .ok_or_else(|| PksError::TransactionError(format!("浜嬪姟 {} 涓嶅瓨鍦?, txn_id)))?;

        if txn.status != TransactionStatus::Active {
            return Err(PksError::TransactionError(format!(
                "浜嬪姟 {} 鐘舵€佹棤鏁?,
                txn_id
            )));
        }

        // 鎭㈠蹇収鏁版嵁
        for (key, bytes) in &txn.snapshot {
            let parts: Vec<&str> = key.split('\x00').collect();
            if parts.len() >= 2 {
                if let Ok(key_val) = parts[1].parse::<i64>() {
                    let table = parts[0];
                    self.engine
                        .insert(table, &key_val.to_le_bytes(), bytes)
                        .map_err(|e| PksError::StorageError(e.to_string()))?;
                    // 鎭㈠缂撳瓨锛氫粠蹇収瀛楄妭鍙嶅簭鍒楀寲骞舵洿鏂扮紦瀛?                    if let Some(row) = deserialize_row(bytes, table) {
                        self.record_cache
                            .write()
                            .entry(table.to_string())
                            .or_default()
                            .insert(key_val, Arc::new(row));
                    }
                }
            }
        }

        txn.status = TransactionStatus::RolledBack;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_get_after_insert() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();
        backend
            .insert("items", 42, HashMap::from([("value".into(), json!(42))]))
            .unwrap();
        let row = backend.get("items", 42).unwrap();
        assert!(row.is_some(), "get should return the inserted row");
        assert_eq!(row.unwrap().key, 42);
    }

    #[test]
    fn test_scan_range_uses_key_filter() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "items".into(),
                ..Default::default()
            })
            .unwrap();

        for key in -5..5 {
            backend
                .insert("items", key, HashMap::from([("value".into(), json!(key))]))
                .unwrap();
        }

        let rows = backend.scan_range("items", -2, 3).unwrap();
        let keys: Vec<i64> = rows.into_iter().map(|row| row.key).collect();
        assert_eq!(keys, vec![-2, -1, 0, 1, 2]);
    }

    // =========================================================================
    // 杈呭姪鍑芥暟
    // =========================================================================

    /// 鍒涘缓宸叉敞鍐?schema 鐨勫唴瀛樺悗绔紙鐢ㄤ簬 V2 鏍煎紡璺緞锛?    fn make_backend_with_schema(table: &str) -> BitcaskBackend {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: table.into(),
                ..Default::default()
            })
            .unwrap();
        backend
    }

    // =========================================================================
    // 1. V2 鏍煎紡缂栫爜/瑙ｇ爜 鈥?encode_value_to_bytes / decode_value_from_bytes
    // =========================================================================

    #[test]
    fn test_v2_encode_decode_null() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::Null, &mut buf);
        assert_eq!(buf, vec![0u8]);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 1);
        assert!(val.is_null());
    }

    #[test]
    fn test_v2_encode_decode_bool() {
        for b in [true, false] {
            let mut buf = Vec::new();
            encode_value_to_bytes(&CompactValue::Bool(b), &mut buf);
            assert_eq!(buf.len(), 2);
            let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
            assert_eq!(consumed, 2);
            assert_eq!(val.as_bool(), Some(b));
        }
    }

    #[test]
    fn test_v2_encode_decode_i64() {
        for i in [0i64, -1, i64::MAX, i64::MIN] {
            let mut buf = Vec::new();
            encode_value_to_bytes(&CompactValue::I64(i), &mut buf);
            assert_eq!(buf.len(), 9);
            let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
            assert_eq!(consumed, 9);
            assert_eq!(val.as_i64(), Some(i));
        }
    }

    #[test]
    fn test_v2_encode_decode_u64() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::U64(u64::MAX), &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 9);
        match val {
            CompactValue::U64(u) => assert_eq!(u, u64::MAX),
            _ => panic!("expected U64"),
        }
    }

    #[test]
    fn test_v2_encode_decode_f64() {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::F64(std::f64::consts::PI), &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, 9);
        match val {
            CompactValue::F64(f) => assert!((f - std::f64::consts::PI).abs() < 1e-15),
            _ => panic!("expected F64"),
        }
    }

    #[test]
    fn test_v2_encode_decode_string() {
        let s = "hello 涓栫晫";
        let cv = CompactValue::String(s.to_string());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.as_str(), Some(s));
    }

    #[test]
    fn test_v2_encode_decode_json_array() {
        let v = Value::Array(vec![json!(1), json!("two"), json!(null)]);
        let cv = CompactValue::Json(v.clone());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.to_json_value(), v);
    }

    #[test]
    fn test_v2_encode_decode_json_object() {
        let v = json!({"x": 10, "y": "hello"});
        let cv = CompactValue::Json(v.clone());
        let mut buf = Vec::new();
        encode_value_to_bytes(&cv, &mut buf);
        let (val, consumed) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(consumed, buf.len());
        assert_eq!(val.to_json_value(), v);
    }

    // =========================================================================
    // 6. V2 serialize_row_v2 / fast_scan_values_v2 roundtrip
    // =========================================================================

    #[test]
    fn test_v2_row_roundtrip_all_fields() {
        let field_names = Arc::new(vec![
            "name".to_string(),
            "age".to_string(),
            "active".to_string(),
        ]);
        let row = Row::with_shared_fields(
            999,
            field_names.clone(),
            vec![
                CompactValue::String("Bob".into()),
                CompactValue::I64(25),
                CompactValue::Bool(true),
            ]
            .into(),
        );

        let encoded = serialize_row_v2(&row, &field_names);
        assert_eq!(encoded[0], FORMAT_V2);
        // key 浠?offset 1 寮€濮?        let key = i64::from_le_bytes(encoded[1..9].try_into().unwrap());
        assert_eq!(key, 999);

        let decoded = fast_scan_values_v2(999, &encoded[9..], &field_names).unwrap();
        assert_eq!(decoded.key, 999);
        assert_eq!(decoded.values.len(), 3);
        assert_eq!(decoded.values[0].as_str(), Some("Bob"));
        assert_eq!(decoded.values[1].as_i64(), Some(25));
        assert_eq!(decoded.values[2].as_bool(), Some(true));
    }

    #[test]
    fn test_v2_row_roundtrip_with_nulls() {
        let field_names = Arc::new(vec!["a".to_string(), "b".to_string(), "c".to_string()]);
        let row = Row::with_shared_fields(
            1,
            field_names.clone(),
            vec![
                CompactValue::I64(10),
                CompactValue::Null,
                CompactValue::String("ok".into()),
            ]
            .into(),
        );

        let encoded = serialize_row_v2(&row, &field_names);
        // bitmap 搴斾负 0b101 = 5
        let bitmap = u64::from_le_bytes(encoded[9..17].try_into().unwrap());
        assert_eq!(bitmap, 0b101);

        let decoded = fast_scan_values_v2(1, &encoded[9..], &field_names).unwrap();
        assert_eq!(decoded.values[0].as_i64(), Some(10));
        assert!(decoded.values[1].is_null());
        assert_eq!(decoded.values[2].as_str(), Some("ok"));
    }

    // =========================================================================
    // 7. skip_value 璺宠繃姝ｇ‘瀛楄妭鏁?    // =========================================================================

    #[test]
    fn test_skip_value_null() {
        assert_eq!(skip_value(&[0]).unwrap(), 1);
    }

    #[test]
    fn test_skip_value_bool() {
        assert_eq!(skip_value(&[1, 1]).unwrap(), 2);
    }

    #[test]
    fn test_skip_value_i64() {
        assert_eq!(skip_value(&[2, 0, 0, 0, 0, 0, 0, 0, 0]).unwrap(), 9);
    }

    #[test]
    fn test_skip_value_string() {
        // tag=5, len=3, data=3 bytes
        let bytes = [5u8, 3, 0, 0, 0, b'a', b'b', b'c'];
        assert_eq!(skip_value(&bytes).unwrap(), 8);
    }

    #[test]
    fn test_skip_value_empty_bytes() {
        assert!(skip_value(&[]).is_none());
    }

    #[test]
    fn test_skip_value_invalid_variant() {
        assert!(skip_value(&[99]).is_none());
    }

    // =========================================================================
    // 8. decode_value_from_bytes 杈圭晫鎯呭喌
    // =========================================================================

    #[test]
    fn test_decode_value_from_bytes_empty() {
        assert!(decode_value_from_bytes(&[]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_bool() {
        // tag=1 浣嗘病鏈夊悗缁瓧鑺?        assert!(decode_value_from_bytes(&[1]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_i64() {
        // tag=2 浣嗗彧鏈?4 瀛楄妭锛堥渶瑕?8锛?        assert!(decode_value_from_bytes(&[2, 1, 2, 3, 4]).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_truncated_string() {
        // tag=5, len=100 浣嗗悗缁瓧鑺備笉瓒?        let bytes = [5u8, 100, 0, 0, 0, b'a'];
        assert!(decode_value_from_bytes(&bytes).is_none());
    }

    #[test]
    fn test_decode_value_from_bytes_invalid_variant() {
        assert!(decode_value_from_bytes(&[99]).is_none());
    }

    // =========================================================================
    // 9. raw_field_matches_binary 浼樺寲璺緞锛堢函浜岃繘鍒舵瘮杈冿級
    // =========================================================================

    #[test]
    fn test_raw_field_matches_v2_eq() {
        let field_names = Arc::new(vec!["name".to_string(), "score".to_string()]);
        let row = Row::with_shared_fields(
            10,
            field_names.clone(),
            vec![CompactValue::String("Alice".into()), CompactValue::I64(95)].into(),
        );
        let encoded = serialize_row_v2(&row, &field_names);

        // 鏌ヨ score == 95
        let filter = CompactValue::I64(95);
        let op = FilterOp::Eq(json!(95));
        assert!(raw_field_matches_binary(
            &encoded,
            "score",
            &filter,
            &op,
            &field_names
        ));

        // 鏌ヨ score == 99锛堜笉鍖归厤锛?        let filter_miss = CompactValue::I64(99);
        let op_miss = FilterOp::Eq(json!(99));
        assert!(!raw_field_matches_binary(
            &encoded,
            "score",
            &filter_miss,
            &op_miss,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_v2_null_field() {
        let field_names = Arc::new(vec!["a".to_string(), "b".to_string()]);
        let row = Row::with_shared_fields(
            5,
            field_names.clone(),
            vec![CompactValue::I64(1), CompactValue::Null].into(),
        );
        let encoded = serialize_row_v2(&row, &field_names);

        // 鏌ヨ b IS NULL
        let filter = CompactValue::Null;
        let op = FilterOp::IsNull(true);
        assert!(raw_field_matches_binary(
            &encoded,
            "b",
            &filter,
            &op,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_v2_field_not_in_schema() {
        let field_names = Arc::new(vec!["a".to_string()]);
        let row =
            Row::with_shared_fields(1, field_names.clone(), vec![CompactValue::I64(1)].into());
        let encoded = serialize_row_v2(&row, &field_names);

        let filter = CompactValue::I64(1);
        let op = FilterOp::Eq(json!(1));
        // 鏌ユ壘涓嶅瓨鍦ㄧ殑瀛楁
        assert!(!raw_field_matches_binary(
            &encoded,
            "nonexistent",
            &filter,
            &op,
            &field_names
        ));
    }

    #[test]
    fn test_raw_field_matches_empty_bytes() {
        let filter = CompactValue::Null;
        let op = FilterOp::IsNull(true);
        assert!(!raw_field_matches_binary(&[], "field", &filter, &op, &[]));
    }

    // =========================================================================
    // 10. record_cache L2 鐑偣缂撳瓨
    // =========================================================================

    #[test]
    fn test_record_cache_hit_after_insert() {
        let backend = make_backend_with_schema("cache_test");
        backend
            .insert("cache_test", 1, HashMap::from([("val".into(), json!(42))]))
            .unwrap();

        // 绗竴娆?get 搴旇鍛戒腑缂撳瓨锛坕nsert 鏃跺凡棰勫～鍏咃級
        let row = backend.get("cache_test", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);

        // 绗簩娆?get 涔熷簲鍛戒腑
        let row2 = backend.get("cache_test", 1).unwrap().unwrap();
        assert_eq!(row2.key, 1);
    }

    #[test]
    fn test_record_cache_invalidated_on_delete() {
        let backend = make_backend_with_schema("cache_del");
        backend
            .insert(
                "cache_del",
                10,
                HashMap::from([("x".into(), json!("hello"))]),
            )
            .unwrap();

        // 楠岃瘉缂撳瓨瀛樺湪
        assert!(backend.get("cache_del", 10).unwrap().is_some());

        // 鍒犻櫎鍚庣紦瀛樺簲澶辨晥
        backend.delete("cache_del", 10).unwrap();
        assert!(backend.get("cache_del", 10).unwrap().is_none());
    }

    #[test]
    fn test_record_cache_updated_on_update() {
        let backend = make_backend_with_schema("cache_upd");
        backend
            .insert("cache_upd", 1, HashMap::from([("v".into(), json!(10))]))
            .unwrap();

        // 鏇存柊
        backend
            .update("cache_upd", 1, HashMap::from([("v".into(), json!(20))]))
            .unwrap();

        // 缂撳瓨搴旀洿鏂?        let row = backend.get("cache_upd", 1).unwrap().unwrap();
        assert_eq!(
            *row.get("v").unwrap(),
            CompactValue::from_json_value(json!(20))
        );
    }

    // =========================================================================
    // 11. BitcaskBackend 鈥?鍩烘湰 CRUD 鎿嶄綔
    // =========================================================================

    #[test]
    fn test_insert_and_get() {
        let backend = make_backend_with_schema("crud");
        backend
            .insert(
                "crud",
                1,
                HashMap::from([("name".into(), json!("Alice")), ("age".into(), json!(30))]),
            )
            .unwrap();

        let row = backend.get("crud", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert_eq!(
            *row.get("name").unwrap(),
            CompactValue::from_json_value(json!("Alice"))
        );
        assert_eq!(
            *row.get("age").unwrap(),
            CompactValue::from_json_value(json!(30))
        );
    }

    #[test]
    fn test_get_nonexistent_returns_none() {
        let backend = make_backend_with_schema("empty");
        assert!(backend.get("empty", 999).unwrap().is_none());
    }

    #[test]
    fn test_delete_removes_record() {
        let backend = make_backend_with_schema("del_test");
        backend
            .insert("del_test", 1, HashMap::from([("v".into(), json!(1))]))
            .unwrap();

        backend.delete("del_test", 1).unwrap();
        assert!(backend.get("del_test", 1).unwrap().is_none());
    }

    #[test]
    fn test_update_merges_fields() {
        let backend = make_backend_with_schema("upd_merge");
        backend
            .insert(
                "upd_merge",
                1,
                HashMap::from([("a".into(), json!(1)), ("b".into(), json!(2))]),
            )
            .unwrap();

        // 鍙洿鏂?b
        backend
            .update("upd_merge", 1, HashMap::from([("b".into(), json!(99))]))
            .unwrap();

        let row = backend.get("upd_merge", 1).unwrap().unwrap();
        assert_eq!(*row.get("a").unwrap(), CompactValue::I64(1));
        assert_eq!(*row.get("b").unwrap(), CompactValue::I64(99));
    }

    #[test]
    fn test_update_nonexistent_inserts() {
        let backend = make_backend_with_schema("upd_new");
        backend
            .update("upd_new", 5, HashMap::from([("x".into(), json!("new"))]))
            .unwrap();

        let row = backend.get("upd_new", 5).unwrap().unwrap();
        assert_eq!(
            *row.get("x").unwrap(),
            CompactValue::from_json_value(json!("new"))
        );
    }

    // =========================================================================
    // 12. insert_many 鎵归噺鍐欏叆
    // =========================================================================

    #[test]
    fn test_insert_many_and_scan() {
        let backend = make_backend_with_schema("batch");
        let rows: Vec<(i64, HashMap<String, Value>)> = (0..100)
            .map(|i| (i, HashMap::from([("val".into(), json!(i * 10))])))
            .collect();

        backend.insert_many("batch", &rows).unwrap();

        assert_eq!(backend.count("batch").unwrap(), 100);
        let scanned = backend.scan("batch").unwrap();
        assert_eq!(scanned.len(), 100);
    }

    #[test]
    fn test_insert_many_empty() {
        let backend = make_backend_with_schema("batch_empty");
        let rows: Vec<(i64, HashMap<String, Value>)> = vec![];
        backend.insert_many("batch_empty", &rows).unwrap();
        assert_eq!(backend.count("batch_empty").unwrap(), 0);
    }

    // =========================================================================
    // 13. scan 鎿嶄綔
    // =========================================================================

    #[test]
    fn test_scan_returns_all_rows_sorted() {
        let backend = make_backend_with_schema("scan_sort");
        for i in [5, 3, 1, 4, 2] {
            backend
                .insert("scan_sort", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }

        let rows = backend.scan("scan_sort").unwrap();
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![1, 2, 3, 4, 5]);
    }

    #[test]
    fn test_scan_empty_table() {
        let backend = make_backend_with_schema("scan_empty");
        let rows = backend.scan("scan_empty").unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn test_count() {
        let backend = make_backend_with_schema("cnt");
        for i in 0..50 {
            backend
                .insert("cnt", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        assert_eq!(backend.count("cnt").unwrap(), 50);
    }

    // =========================================================================
    // 14. get_raw 闆跺弽搴忓垪鍖栬鍙?    // =========================================================================

    #[test]
    fn test_get_raw_returns_bytes() {
        let backend = make_backend_with_schema("raw");
        backend
            .insert("raw", 1, HashMap::from([("v".into(), json!("data"))]))
            .unwrap();

        let raw = backend.get_raw("raw", 1).unwrap();
        assert!(raw.is_some());
        let bytes = raw.unwrap();
        assert!(!bytes.is_empty());
    }

    #[test]
    fn test_get_raw_nonexistent() {
        let backend = make_backend_with_schema("raw_none");
        assert!(backend.get_raw("raw_none", 999).unwrap().is_none());
    }

    // =========================================================================
    // 15. flush 鎿嶄綔
    // =========================================================================

    #[test]
    fn test_flush_succeeds() {
        let backend = make_backend_with_schema("flush");
        backend
            .insert("flush", 1, HashMap::from([("v".into(), json!(1))]))
            .unwrap();
        assert!(backend.flush().is_ok());
    }

    // =========================================================================
    // 16. 浜嬪姟 begin/commit/rollback
    // =========================================================================

    #[test]
    fn test_begin_returns_active_transaction() {
        let backend = make_backend_with_schema("txn_begin");
        let txn = backend.begin("tx1").unwrap();
        assert_eq!(txn.txn_id, "tx1");
        assert_eq!(txn.status, TransactionStatus::Active);
    }

    #[test]
    fn test_begin_duplicate_id_errors() {
        let backend = make_backend_with_schema("txn_dup");
        backend.begin("tx1").unwrap();
        assert!(backend.begin("tx1").is_err());
    }

    #[test]
    fn test_commit_nonexistent_errors() {
        let backend = make_backend_with_schema("txn_nocommit");
        assert!(backend.commit("ghost").is_err());
    }

    #[test]
    fn test_rollback_nonexistent_errors() {
        let backend = make_backend_with_schema("txn_noroll");
        assert!(backend.rollback("ghost").is_err());
    }

    #[test]
    fn test_commit_then_rollback_errors() {
        let backend = make_backend_with_schema("txn_after_commit");
        backend
            .insert(
                "txn_after_commit",
                1,
                HashMap::from([("v".into(), json!(1))]),
            )
            .unwrap();
        backend.begin("tx1").unwrap();
        backend.commit("tx1").unwrap();
        // commit 鍚庝笉鑳藉啀 rollback
        assert!(backend.rollback("tx1").is_err());
    }

    #[test]
    fn test_rollback_restores_deleted_record() {
        let backend = make_backend_with_schema("txn_restore");
        backend
            .insert("txn_restore", 1, HashMap::from([("v".into(), json!(100))]))
            .unwrap();

        backend.begin("tx1").unwrap();
        backend.delete("txn_restore", 1).unwrap();
        assert!(backend.get("txn_restore", 1).unwrap().is_none());

        backend.rollback("tx1").unwrap();
        let row = backend.get("txn_restore", 1).unwrap().unwrap();
        assert_eq!(
            *row.get("v").unwrap(),
            CompactValue::from_json_value(json!(100))
        );
    }

    // =========================================================================
    // 17. 鎸佷箙鍖?open_path + 鎸佷箙鎬ч獙璇?    // =========================================================================

    #[test]
    fn test_open_path_persists_data() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.pksdb");
        {
            let backend = BitcaskBackend::open_path(&db_path).unwrap();
            backend
                .create_table(&EntityDef {
                    table_name: "persist".into(),
                    ..Default::default()
                })
                .unwrap();
            backend
                .insert("persist", 1, HashMap::from([("v".into(), json!("hello"))]))
                .unwrap();
            backend.flush().unwrap();
        } // drop backend to release file locks on Windows

        // 鎵撳紑鍚屼竴鏂囦欢
        let backend2 = BitcaskBackend::open_path(&db_path).unwrap();
        backend2
            .create_table(&EntityDef {
                table_name: "persist".into(),
                ..Default::default()
            })
            .unwrap();
        let row = backend2.get("persist", 1).unwrap();
        assert!(row.is_some(), "data should persist across open");
    }

    // =========================================================================
    // 18. scan_range 杈圭晫鏉′欢
    // =========================================================================

    #[test]
    fn test_scan_range_empty_result() {
        let backend = make_backend_with_schema("range_empty");
        for i in 0..5 {
            backend
                .insert("range_empty", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        // 鑼冨洿澶?        let rows = backend.scan_range("range_empty", 100, 200).unwrap();
        assert!(rows.is_empty());
    }

    #[test]
    fn test_scan_range_all_negative_keys() {
        let backend = make_backend_with_schema("range_neg");
        for i in -10..-5 {
            backend
                .insert("range_neg", i, HashMap::from([("v".into(), json!(i))]))
                .unwrap();
        }
        let rows = backend.scan_range("range_neg", -8, -6).unwrap();
        let keys: Vec<i64> = rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, vec![-8, -7]);
    }

    // =========================================================================
    // 19. extract_field_from_json 鎻愬彇 JSON 瀛楁
    // =========================================================================

    #[test]
    fn test_extract_field_from_json_simple() {
        let json_bytes = r#"{"name":"Alice","age":30}"#.as_bytes();
        let val = extract_field_from_json(json_bytes, "name").unwrap();
        assert_eq!(val, json!("Alice"));
    }

    #[test]
    fn test_extract_field_from_json_nested() {
        let json_bytes = r#"{"a":1,"b":{"x":2},"c":3}"#.as_bytes();
        let val = extract_field_from_json(json_bytes, "b").unwrap();
        assert_eq!(val, json!({"x": 2}));
    }

    #[test]
    fn test_extract_field_from_json_not_found() {
        let json_bytes = r#"{"a":1}"#.as_bytes();
        assert!(extract_field_from_json(json_bytes, "missing").is_none());
    }

    // =========================================================================
    // 23. 澶氱鍊肩被鍨嬬患鍚?insert/get roundtrip
    // =========================================================================

    #[test]
    fn test_insert_get_all_json_types() {
        let backend = make_backend_with_schema("all_types");
        let values = HashMap::from([
            ("null_val".into(), Value::Null),
            ("bool_val".into(), json!(true)),
            ("int_val".into(), json!(i64::MIN)),
            ("uint_val".into(), json!(u64::MAX)),
            ("float_val".into(), json!(std::f64::consts::E)),
            ("str_val".into(), json!("test string")),
            ("arr_val".into(), json!([1, 2, 3])),
            ("obj_val".into(), json!({"key": "value"})),
        ]);

        backend.insert("all_types", 1, values.clone()).unwrap();

        let row = backend.get("all_types", 1).unwrap().unwrap();
        assert_eq!(row.key, 1);
        assert!(row.get("null_val").unwrap().is_null());
        assert_eq!(*row.get("bool_val").unwrap(), CompactValue::Bool(true));
        assert_eq!(*row.get("int_val").unwrap(), CompactValue::I64(i64::MIN));
        assert_eq!(
            *row.get("str_val").unwrap(),
            CompactValue::from_json_value(json!("test string"))
        );
    }

    // =========================================================================
    // 24. 澶氳〃闅旂娴嬭瘯
    // =========================================================================

    #[test]
    fn test_multi_table_isolation() {
        let backend = BitcaskBackend::open_memory().unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "table_a".into(),
                ..Default::default()
            })
            .unwrap();
        backend
            .create_table(&EntityDef {
                table_name: "table_b".into(),
                ..Default::default()
            })
            .unwrap();

        backend
            .insert("table_a", 1, HashMap::from([("v".into(), json!("a"))]))
            .unwrap();
        backend
            .insert("table_b", 1, HashMap::from([("v".into(), json!("b"))]))
            .unwrap();

        let row_a = backend.get("table_a", 1).unwrap().unwrap();
        let row_b = backend.get("table_b", 1).unwrap().unwrap();
        assert_eq!(
            *row_a.get("v").unwrap(),
            CompactValue::from_json_value(json!("a"))
        );
        assert_eq!(
            *row_b.get("v").unwrap(),
            CompactValue::from_json_value(json!("b"))
        );

        backend.delete("table_a", 1).unwrap();
        assert!(backend.get("table_a", 1).unwrap().is_none());
        // table_b 涓嶅彈褰卞搷
        assert!(backend.get("table_b", 1).unwrap().is_some());
    }
}
