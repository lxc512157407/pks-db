//! 二进制值解码
//!
//! 提供从二进制字节解码 CompactValue 的能力，
//! 以及跳过未知值的快速定位功能。

use crate::value::{CompactValue, SmallStr};
use serde_json::Value;

/// 解码递归深度上限。与 skip_value_depth 保持一致（审查 #6）。
/// 超深嵌套的二进制值（如 0x06 00000001 0x06 00000001 ...）会让
/// decode_value_from_bytes → decode_array_value → decode_value_from_bytes
/// 无限递归导致栈溢出。skip_value 早已守卫此值，decode 路径此前未守卫。
const MAX_DECODE_DEPTH: u32 = 128;

/// 从二进制字节解码 CompactValue
///
/// 返回解码后的值和消耗的字节数。
/// 如果数据格式不正确或截断，返回 None。
///
/// --- 审计备注（🔴-3 binary_codec 越界 panic） ---
/// 解码路径已实现双重防御：
/// 1. 递归深度守卫：`decode_value_depth` 入口检查 `depth >= MAX_DECODE_DEPTH`（128），防止超深嵌套栈溢出
/// 2. 长度守卫：每个 tag 分支在访问切片前检查 `bytes.len()`（Bool < 2, Numeric < 9, String 调用 decode_string_value 内部检查）
///
/// 与 encoding.rs 的 `compare_encoded` 形成对称防御，编解码两端均无越界 panic。
pub fn decode_value_from_bytes(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    decode_value_depth(bytes, 0)
}

/// 带深度守卫的解码（内部递归实现）
fn decode_value_depth(bytes: &[u8], depth: u32) -> Option<(CompactValue, usize)> {
    if depth >= MAX_DECODE_DEPTH {
        return None;
    }
    let tag = *bytes.first()?;
    match tag {
        // Null
        0x00 => Some((CompactValue::Null, 1)),
        // Bool
        0x01 => Some((CompactValue::Bool(*bytes.get(1)? != 0), 2)),
        // I64（XOR 编码）
        0x02 => {
            let encoded = u64::from_le_bytes(bytes.get(1..9)?.try_into().ok()?);
            let value = (encoded ^ 0x8000000000000000) as i64;
            Some((CompactValue::I64(value), 9))
        }
        // U64
        0x03 => {
            let value = u64::from_le_bytes(bytes.get(1..9)?.try_into().ok()?);
            Some((CompactValue::U64(value), 9))
        }
        // F64（符号翻转编码）
        0x04 => {
            let signed_bits = u64::from_le_bytes(bytes.get(1..9)?.try_into().ok()?);
            // 逆编码：MSB=1 则只翻转符号位（原正数），MSB=0 则翻转所有位（原负数）
            let bits =
                signed_bits ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
            Some((CompactValue::F64(f64::from_bits(bits)), 9))
        }
        // String（长度前缀）
        0x05 => decode_string_value(bytes),
        // Array
        0x06 => decode_array_value(bytes, depth + 1),
        // Object
        0x07 => decode_object_value(bytes, depth + 1),
        _ => None,
    }
}

/// 解码字符串值
fn decode_string_value(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    let len = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
    let raw = bytes.get(5..5 + len)?;
    // Q5: 避免 from_utf8_lossy → to_string() 双重分配
    // 先尝试 SmallStr（inline 不分配），失败再走 String::from_utf8_lossy
    // SmallStr 装得下时，直接从 bytes 构造，零堆分配
    if let Some(cv) = std::str::from_utf8(raw)
        .ok()
        .and_then(|s| SmallStr::new(s).map(CompactValue::SmallStr))
    {
        return Some((cv, 5 + len));
    }
    // SmallStr 装不下或非 UTF-8 → 走 lossy 转换
    let cow = String::from_utf8_lossy(raw);
    Some((CompactValue::String(cow.into_owned()), 5 + len))
}

/// 解码 JSON 数组
fn decode_array_value(bytes: &[u8], depth: u32) -> Option<(CompactValue, usize)> {
    let count = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
    let mut pos = 5;
    // 防 OOM/DoS：count 来自不可信输入，未校验会让 Vec::with_capacity 直接分配巨量内存
    // （实测可达 ~60GB，曾导致测试进程 STATUS_STACK_BUFFER_OVERRUN 崩溃，甚至间接触发系统蓝屏）。
    // 每个数组元素至少占 1 字节编码，故合法 count 不应超过剩余字节数。
    if count > bytes.len() - pos {
        return None;
    }
    let mut values = Vec::with_capacity(count);
    for _ in 0..count {
        let (val, sz) = decode_value_depth(bytes.get(pos..)?, depth)?;
        values.push(val.to_json_value());
        pos += sz;
    }
    Some((CompactValue::Json(Value::Array(values)), pos))
}

/// 解码 JSON 对象
fn decode_object_value(bytes: &[u8], depth: u32) -> Option<(CompactValue, usize)> {
    let count = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
    let mut pos = 5;
    // 与 decode_array_value 对称的防御：count 来自不可信输入，提前卡死。
    // 当前用 Map::new() 不预分配，但若未来引入 reserve(count)，这道校验可避免其退化为
    // 与 decode_array_value 同形的 OOM 入口（铁律 9：不可信长度先校验后用）。
    if count > bytes.len() - pos {
        return None;
    }
    let mut map = serde_json::Map::new();
    for _ in 0..count {
        // 键编码为 tag 0x05 + 4B 长度 + UTF-8 数据
        if *bytes.get(pos)? != 0x05 {
            return None;
        }
        pos += 1; // 跳过 0x05 tag
        let key_len = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        let key = String::from_utf8_lossy(bytes.get(pos..pos + key_len)?).to_string();
        pos += key_len;
        let (val, sz) = decode_value_depth(bytes.get(pos..)?, depth)?;
        map.insert(key, val.to_json_value());
        pos += sz;
    }
    Some((CompactValue::Json(Value::Object(map)), pos))
}

/// 跳过一个编码值，返回消耗的字节数
///
/// 不实际解码值内容，只计算字节长度，用于快速定位。
/// 跳过二进制编码中的值，返回跳过的字节数
///
/// 深度限制：超过 MAX_RECURSION_DEPTH 时返回 None，防止恶意超深嵌套导致栈溢出（审查 #6 修复）。
const MAX_RECURSION_DEPTH: u32 = 128;

pub fn skip_value(bytes: &[u8]) -> Option<usize> {
    skip_value_depth(bytes, 0)
}

fn skip_value_depth(bytes: &[u8], depth: u32) -> Option<usize> {
    if depth >= MAX_RECURSION_DEPTH {
        return None;
    }
    let tag = *bytes.first()?;
    match tag {
        0x00 => Some(1),
        // 审计20 🟠-1 修复：镜像 decode_value 守卫。原对 0x01/0x02-04 直接返回 Some(2)/Some(9)
        // 不校验缓冲长度（String 分支已修 BUG-6），截断标签致 consumed>len → 调用方越界 panic。
        0x01 => {
            if bytes.len() >= 2 {
                Some(2)
            } else {
                None
            }
        }
        0x02..=0x04 => {
            if bytes.len() >= 9 {
                Some(9)
            } else {
                None
            }
        }
        0x05 => {
            let len = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
            // BugHunt-R2 FIX (BUG-6): 声明长度超出实际数据时返回 Some(5+len)，
            // 导致 skip_array_values/skip_object_values 中 pos += sz 后
            // &bytes[pos..] 越界 panic
            if 5 + len > bytes.len() {
                None
            } else {
                Some(5 + len)
            }
        }
        0x06 => skip_array_values_depth(bytes, depth + 1),
        0x07 => skip_object_values_depth(bytes, depth + 1),
        _ => None,
    }
}

/// 跳过数组中的所有元素
fn skip_array_values_depth(bytes: &[u8], depth: u32) -> Option<usize> {
    let count = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
    let mut pos = 5;
    for _ in 0..count {
        let sz = skip_value_depth(bytes.get(pos..)?, depth)?;
        pos += sz;
    }
    Some(pos)
}

/// 跳过对象中的所有键值对
fn skip_object_values_depth(bytes: &[u8], depth: u32) -> Option<usize> {
    let count = u32::from_le_bytes(bytes.get(1..5)?.try_into().ok()?) as usize;
    let mut pos = 5;
    for _ in 0..count {
        // 键编码为 tag 0x05 + 4B 长度 + UTF-8 数据
        if *bytes.get(pos)? != 0x05 {
            return None;
        }
        pos += 1; // 跳过 0x05 tag
        let key_len = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
        pos += 4;
        // ROUND-17 BUG-FIX-1：声明的 key_len 越界时必须返回 None。否则 pos += key_len
        // 后 &bytes[pos..] 越界 panic（畸形/损坏输入下的拒绝服务）。守卫与
        // decode_object_value 的对应分支保持一致。
        pos += key_len;
        let sz = skip_value_depth(bytes.get(pos..)?, depth)?;
        pos += sz;
    }
    Some(pos)
}

/// 从连续二进制流解码 `CompactValue[]`
///
/// 用于 WAL entry.data 的解码：`insert_binary` / `update_binary` 等路径
/// 将 `&[CompactValue]` 逐条序列化拼接成一段字节流，此函数做逆运算——
/// 逐条调用 `decode_value_from_bytes` 直到数据耗尽或遇到无效字节。
///
/// 空数据返回空 Vec（合法场景：Delete 操作 / 无字段的 Insert）。
///
/// **统一编解码**：单机引擎 WAL 路径与分布式 Raft apply 路径均用此格式，
/// 不再有 `PaxWalEntry` 的独立编解码（已随 `pax_wal` 模块删除）。
pub fn decode_compact_values(data: &[u8]) -> Vec<CompactValue> {
    let mut values = Vec::new();
    let mut pos = 0;
    while let Some(rest) = data.get(pos..) {
        if rest.is_empty() {
            break;
        }
        match decode_value_from_bytes(rest) {
            Some((cv, consumed)) => {
                values.push(cv);
                pos += consumed;
            }
            None => break,
        }
    }
    values
}

/// 将 `&[CompactValue]` 编码为连续二进制流（`decode_compact_values` 的逆运算）
///
/// 用于 WAL entry.data 的编码：DML 路径把行数据序列化后存入 `WalEntry.data`。
/// 每个值用 `encode_value_to_bytes` 逐条拼接。
pub fn encode_compact_values(values: &[CompactValue]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(values.len() * 16);
    for val in values {
        crate::binary_codec::encode_value_to_bytes(val, &mut buf);
    }
    buf
}

#[cfg(test)]
mod decoding_roundtrip_tests {
    use super::*;
    use crate::value::CompactValue;

    #[test]
    fn decode_null_and_bool() {
        let (v, n) = decode_value_from_bytes(&[0x00]).unwrap();
        assert_eq!(v, CompactValue::Null);
        assert_eq!(n, 1);
        let (v, n) = decode_value_from_bytes(&[0x01, 1]).unwrap();
        assert_eq!(v, CompactValue::Bool(true));
        assert_eq!(n, 2);
    }

    #[test]
    fn decode_truncated_returns_none() {
        // i64 需要 9 字节（tag+8），只给 5 → None
        assert!(decode_value_from_bytes(&[0x02, 0, 0, 0, 0]).is_none());
        // 未知 tag → None
        assert!(decode_value_from_bytes(&[0xFF, 1, 2]).is_none());
        // 空输入 → None
        assert!(decode_value_from_bytes(&[]).is_none());
    }

    #[test]
    fn skip_value_matches_decode_width() {
        // skip 与 decode 消费宽度必须一致（批量扫描对齐依赖）
        for bytes in [
            vec![0x00u8],
            vec![0x01, 1],
            vec![0x02].iter().chain(8u64.to_le_bytes().iter()).cloned().collect(),
        ] {
            let dec_n = decode_value_from_bytes(&bytes).map(|(_, n)| n);
            let skip_n = skip_value(&bytes);
            assert_eq!(dec_n, skip_n, "宽度一致: {bytes:?}");
        }
    }

    #[test]
    fn compact_values_batch_roundtrip() {
        let vals = vec![
            CompactValue::I64(1),
            CompactValue::I64(-2),
            CompactValue::Bool(false),
            CompactValue::Null,
            CompactValue::U64(77),
        ];
        let data = encode_compact_values(&vals);
        let out = decode_compact_values(&data);
        assert_eq!(out, vals, "批量编解码往返");
    }

    #[test]
    fn decode_compact_values_empty() {
        assert!(decode_compact_values(&[]).is_empty());
    }
}
