//! 值编码与比较工具
//!
//! 提供 CompactValue 到二进制字节的编码能力，
//! 以及编码后的二进制比较和过滤评估。
//!
//! 编码方案：
//! - tag 字节标识类型（0x00=Null, 0x01=Bool, 0x02=I64, 0x03=U64, 0x04=F64, 0x05=String, 0x06=Array, 0x07=Object）
//! - 数值类型使用 XOR 编码保持排序语义
//! - 字符串使用长度前缀 + UTF-8 字节

use crate::storage::pks_backend::CompactValue;
use serde_json::Value;
use std::cmp::Ordering;

/// 将 i64 编码为保持排序语义的 u64
///
/// 通过翻转最高位，使得负数在无符号比较下仍然正确排序。
/// 例如：i64::MIN → 0x00...00, 0 → 0x80...00, i64::MAX → 0xFF...FF
pub fn encode_i64_ordered(v: i64) -> u64 {
    (v as u64) ^ 0x8000000000000000
}

/// 比较两个二进制编码值的大小
///
/// 基于 tag 字节判断类型，然后按类型特定的规则比较。
/// 返回 None 表示无法比较（格式错误）。
///
/// --- 审计备注（🔴-3 binary_codec 越界 panic） ---
/// 各分支均实现长度守卫，防止切片越界：
/// - Bool（0x01）：`a.len() < 2 || b.len() < 2` → None（BugHunt-R2 FIX BUG-4）
/// - Numeric（0x02..=0x04）：`a.len() < 9 || b.len() < 9` → None
/// - String（0x05）：`a.get(1..5)?` 安全取长度前缀 + `5 + len_a > a.len()` 边界检查（BugHunt-R2 FIX BUG-5）
/// 调用方 `eval_filter_binary` 对 None 返回 false，不 panic。
pub fn compare_encoded(a: &[u8], b: &[u8]) -> Option<Ordering> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let tag_a = a[0];
    let tag_b = b[0];

    // 不同类型按 tag 值排序
    if tag_a != tag_b {
        return Some(tag_a.cmp(&tag_b));
    }

    match tag_a {
        0x00 => Some(Ordering::Equal),
        0x01 => {
            // BugHunt-R2 FIX (BUG-4): Bool tag 仅含 tag 字节时 a[1]/b[1] 越界 panic
            if a.len() < 2 || b.len() < 2 {
                None
            } else {
                Some(a[1].cmp(&b[1]))
            }
        }
        0x02..=0x04 => {
            if a.len() < 9 || b.len() < 9 {
                None
            } else {
                // 修复：LE 字节数组字典序比较会破坏数值排序（L136），
                // 应解析为 u64 LE 后数值比较，确保排序正确。
                let va = u64::from_le_bytes(a[1..9].try_into().ok()?);
                let vb = u64::from_le_bytes(b[1..9].try_into().ok()?);
                Some(va.cmp(&vb))
            }
        }
        0x05 => {
            // BugHunt-R3 FIX: a.len() < 5 时 a[1..5] 切片越界 panic
            // （BugHunt-R2 只修了 Bool/Numeric，String tag 漏修同款缺陷）
            // 用 get(1..5)? 安全取长度前缀，越界返回 None 而非 panic
            let len_a = u32::from_le_bytes(a.get(1..5)?.try_into().ok()?) as usize;
            let len_b = u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize;
            // BugHunt-R2 FIX (BUG-5): 声明长度超出实际数据时
            // a[5..5+len_a] 越界 panic，应返回 None
            if 5 + len_a > a.len() || 5 + len_b > b.len() {
                None
            } else {
                let data_a = &a[5..5 + len_a];
                let data_b = &b[5..5 + len_b];
                Some(data_a.cmp(data_b))
            }
        }
        _ => None,
    }
}

/// 评估二进制过滤条件
///
/// 对编码后的字段值与过滤值进行比较，根据操作符返回是否匹配。
/// op 值：0=EQ, 1=NE, 2=GT, 3=GTE, 4=LT, 5=LTE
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

/// 将 CompactValue 编码为二进制字节
///
/// 编码格式：tag(1B) + 类型特定数据。
/// 字符串：tag + len(4B LE) + utf8_bytes
/// 数值：tag + 编码后的 8 字节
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
            // IEEE 754 total order: 正数翻转符号位，负数翻转所有位
            let signed_bits = bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63));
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
        // plan28：定点数按 canonical 字符串编码（tag 0x05），解码回 String，
        // 与 V3 buffer 线格式策略一致
        CompactValue::Decimal128(v, scale) => {
            buf.push(0x05);
            let s = crate::storage::pks_backend::decimal::format_decimal_i128(*v, *scale);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        CompactValue::Json(j) => encode_json_value(j, buf, 0),
    }
}

/// 将 serde_json::Value 编码为二进制字节
///
/// 递归编码 JSON 值，支持所有 JSON 类型。
/// Array：tag(0x06) + count(4B) + 逐元素编码
/// Object：tag(0x07) + count(4B) + 逐键值对编码
///
/// 深度限制：超过 MAX_RECURSION_DEPTH 时降级为 Null，防止恶意超深嵌套 JSON 导致栈溢出。
const MAX_RECURSION_DEPTH: u32 = 128;

pub(crate) fn encode_json_value(value: &Value, buf: &mut Vec<u8>, depth: u32) {
    // 超深嵌套降级为 Null，防止栈溢出（审查 #6 修复）
    if depth >= MAX_RECURSION_DEPTH {
        buf.push(0x00);
        return;
    }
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
                // BugHunt-R3 FIX: 缺少 | (1<<63) 导致正数未翻转符号位，
                // 负数与正数最高位都为 0，total order 破坏（负数排在正数后）。
                // 必须与 CompactValue::F64 分支（L122）公式一致。
                let signed_bits = bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63));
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
                encode_json_value(item, buf, depth + 1);
            }
        }
        Value::Object(obj) => {
            buf.push(0x07);
            buf.extend_from_slice(&(obj.len() as u32).to_le_bytes());
            for (k, v) in obj {
                buf.push(0x05);
                buf.extend_from_slice(&(k.len() as u32).to_le_bytes());
                buf.extend_from_slice(k.as_bytes());
                encode_json_value(v, buf, depth + 1);
            }
        }
    }
}
