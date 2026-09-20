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
        // batch-3：向量 = tag 0x08 + len(4B) + f32 LE 平铺
        0x08 => decode_vector_value(bytes),
        // Array
        0x06 => decode_array_value(bytes, depth + 1),
        // Object
        0x07 => decode_object_value(bytes, depth + 1),
        _ => None,
    }
}

/// 解码字符串值
/// 向量值解码：tag 0x08 + len(4B, 元素数) + f32 LE 平铺（batch-3）
fn decode_vector_value(bytes: &[u8]) -> Option<(CompactValue, usize)> {
    if bytes.len() < 5 {
        return None;
    }
    let n = u32::from_le_bytes(bytes[1..5].try_into().ok()?) as usize;
    // 元素守卫：f32 流上界 1M 元素（4MB）——畸形 len 防大分配
    if n > (1 << 20) {
        return None;
    }
    let need = 5 + n * 4;
    if bytes.len() < need {
        return None;
    }
    let mut vals = Vec::with_capacity(n);
    for i in 0..n {
        let off = 5 + i * 4;
        let bits = u32::from_le_bytes(bytes[off..off + 4].try_into().ok()?);
        vals.push(f32::from_bits(bits));
    }
    Some((CompactValue::Vector(vals.into_boxed_slice()), need))
}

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

    // ── 以下为 R15 覆盖率实测补缺（解码 String/Array/Object + skip 守卫）──

    fn enc(v: &CompactValue) -> Vec<u8> {
        let mut b = Vec::new();
        crate::binary_codec::encode_value_to_bytes(v, &mut b);
        b
    }

    #[test]
    fn decode_u64_and_f64_roundtrip() {
        for v in [CompactValue::U64(0), CompactValue::U64(u64::MAX)] {
            let bytes = enc(&v);
            let (back, n) = decode_value_from_bytes(&bytes).unwrap();
            assert_eq!(back, v);
            assert_eq!(n, 9);
        }
        for v in [CompactValue::F64(1.5), CompactValue::F64(-2.5)] {
            let bytes = enc(&v);
            let (back, n) = decode_value_from_bytes(&bytes).unwrap();
            assert_eq!(back.to_json_value(), v.to_json_value());
            assert_eq!(n, 9);
        }
    }

    #[test]
    fn decode_string_small_inline_uses_smallstr() {
        let bytes = enc(&CompactValue::from("hi"));
        let (v, n) = decode_value_from_bytes(&bytes).unwrap();
        assert!(matches!(v, CompactValue::SmallStr(_)), "短串解码走 SmallStr inline");
        assert_eq!(v.as_str(), Some("hi"));
        assert_eq!(n, 5 + 2);
    }

    #[test]
    fn decode_string_long_falls_to_heap_string() {
        let long = "x".repeat(64);
        let bytes = enc(&CompactValue::from(long.as_str()));
        let (v, n) = decode_value_from_bytes(&bytes).unwrap();
        assert!(matches!(v, CompactValue::String(_)), "超 22 字节解码落堆 String");
        assert_eq!(v.as_str(), Some(long.as_str()));
        assert_eq!(n, 5 + 64);
    }

    #[test]
    fn decode_string_invalid_utf8_lossy_replacement() {
        // 手工构造非法 UTF-8 载荷：tag 0x05 + len=2 + [0xFF, 0xFE]
        let mut bytes = vec![0x05];
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0xFF, 0xFE]);
        let (v, n) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(n, 7);
        assert_eq!(v.as_str(), Some("\u{FFFD}\u{FFFD}"), "非法 UTF-8 走 lossy 替换");
    }

    #[test]
    fn decode_array_roundtrip_and_count_guard() {
        let json = serde_json::json!([1, "a", true, null]);
        let bytes = enc(&CompactValue::Json(json.clone()));
        let (v, n) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(n, bytes.len(), "数组解码必须消费全部字节");
        assert_eq!(v.to_json_value(), json);

        // 声明 count 超过剩余字节 → None（OOM 防御，实测 60GB 分配事故的闸）
        let mut evil = vec![0x06];
        evil.extend_from_slice(&10u32.to_le_bytes());
        assert!(decode_value_from_bytes(&evil).is_none());
    }

    #[test]
    fn decode_object_roundtrip_and_rejections() {
        let json = serde_json::json!({"k": 1, "flag": true});
        let bytes = enc(&CompactValue::Json(json.clone()));
        let (v, n) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(v.to_json_value(), json);

        // 键 tag 非 0x05 → None
        let mut evil = vec![0x07];
        evil.extend_from_slice(&1u32.to_le_bytes());
        evil.push(0x01); // 非 0x05 键 tag
        evil.extend_from_slice(&0u32.to_le_bytes());
        assert!(decode_value_from_bytes(&evil).is_none());

        // 声明 count 超过剩余字节 → None（对称防御）
        let mut evil2 = vec![0x07];
        evil2.extend_from_slice(&9u32.to_le_bytes());
        assert!(decode_value_from_bytes(&evil2).is_none());
    }

    #[test]
    fn skip_value_guards_reject_truncated() {
        // Bool 截断（1 字节）
        assert!(skip_value(&[0x01]).is_none());
        // Numeric 截断（< 9 字节）
        assert!(skip_value(&[0x02, 0, 0, 0]).is_none());
        // String 声明长度越界
        let mut s = vec![0x05];
        s.extend_from_slice(&100u32.to_le_bytes());
        s.extend_from_slice(b"ab");
        assert!(skip_value(&s).is_none());
        // Array 声明 count 超过剩余字节
        let mut a = vec![0x06];
        a.extend_from_slice(&10u32.to_le_bytes());
        assert!(skip_value(&a).is_none());
        // Object 键 tag 非法
        let mut o = vec![0x07];
        o.extend_from_slice(&1u32.to_le_bytes());
        o.push(0x02);
        assert!(skip_value(&o).is_none());
        // 未知 tag
        assert!(skip_value(&[0xAB]).is_none());
    }

    #[test]
    fn skip_array_and_object_nested_widths() {
        // [1, "ab"] 嵌套结构：skip 与 decode 宽度一致
        let json = serde_json::json!([1, "ab"]);
        let bytes = enc(&CompactValue::Json(json));
        let skip_n = skip_value(&bytes).unwrap();
        let dec_n = decode_value_from_bytes(&bytes).unwrap().1;
        assert_eq!(skip_n, dec_n);

        // {"k": [true, null]} 对象嵌套
        let json2 = serde_json::json!({"k": [true, null]});
        let bytes2 = enc(&CompactValue::Json(json2));
        assert_eq!(
            skip_value(&bytes2).unwrap(),
            decode_value_from_bytes(&bytes2).unwrap().1
        );
    }

    #[test]
    fn decode_depth_guard_rejects_over_128_nesting() {
        // 构造 depth+1 层嵌套数组（内层 [null]）：>128 层 → None（栈溢出守卫）
        let mut bytes = vec![0x06];
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.push(0x00); // 最内层 [null] 的 null
        let mut nested = bytes.clone();
        for _ in 0..135 {
            let mut wrapper = vec![0x06];
            wrapper.extend_from_slice(&1u32.to_le_bytes());
            wrapper.extend_from_slice(&nested);
            nested = wrapper;
        }
        assert!(
            decode_value_from_bytes(&nested).is_none(),
            "超 MAX_DECODE_DEPTH(128) 的嵌套必须拒绝"
        );
        // 浅层照常解码
        let mut shallow = vec![0x06];
        shallow.extend_from_slice(&1u32.to_le_bytes());
        shallow.extend_from_slice(&bytes);
        assert!(decode_value_from_bytes(&shallow).is_some(), "10 层内正常解码");
    }

    #[test]
    fn decode_stream_stops_at_garbage_tail() {
        let mut data = enc(&CompactValue::I64(7));
        data.push(0xFF); // 垃圾尾
        let out = decode_compact_values(&data);
        assert_eq!(out.len(), 1, "垃圾尾处停止解码（None → break）");
        assert_eq!(out[0], CompactValue::I64(7));
    }
}
