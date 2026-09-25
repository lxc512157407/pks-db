//! 值编码与比较工具
//!
//! 提供 CompactValue 到二进制字节的编码能力，
//! 以及编码后的二进制比较和过滤评估。
//!
//! 编码方案：
//! - tag 字节标识类型（0x00=Null, 0x01=Bool, 0x02=I64, 0x03=U64, 0x04=F64, 0x05=String, 0x06=Array, 0x07=Object）
//! - 数值类型使用 XOR 编码保持排序语义
//! - 字符串使用长度前缀 + UTF-8 字节

use crate::value::{CompactValue, SmallStr};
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
///
/// 调用方 `eval_filter_binary` 对 None 返回 false，不 panic。
pub fn compare_encoded(a: &[u8], b: &[u8]) -> Option<Ordering> {
    let tag_a = *a.first()?;
    let tag_b = *b.first()?;

    // 不同类型按 tag 值排序
    if tag_a != tag_b {
        return Some(tag_a.cmp(&tag_b));
    }

    match tag_a {
        0x00 => Some(Ordering::Equal),
        0x01 => Some(a.get(1)?.cmp(b.get(1)?)),
        0x02..=0x04 => {
            // 修复：LE 字节数组字典序比较会破坏数值排序（L136），
            // 应解析为 u64 LE 后数值比较，确保排序正确。
            let va = u64::from_le_bytes(a.get(1..9)?.try_into().ok()?);
            let vb = u64::from_le_bytes(b.get(1..9)?.try_into().ok()?);
            Some(va.cmp(&vb))
        }
        0x05 => {
            let len_a = u32::from_le_bytes(a.get(1..5)?.try_into().ok()?) as usize;
            let len_b = u32::from_le_bytes(b.get(1..5)?.try_into().ok()?) as usize;
            Some(a.get(5..5 + len_a)?.cmp(b.get(5..5 + len_b)?))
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
            let s = crate::decimal::format_decimal_i128(*v, *scale);
            buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
            buf.extend_from_slice(s.as_bytes());
        }
        CompactValue::Json(j) => encode_json_value(j, buf, 0),
        // batch-3：向量 = tag 0x08 + len(4B, 元素数) + f32 LE 平铺
        //（独立 tag 而非借 0x05 字符串——解码无需 schema 即可还原 f32 流）
        CompactValue::Vector(v) => {
            buf.push(0x08);
            buf.extend_from_slice(&(v.len() as u32).to_le_bytes());
            for f in v.iter() {
                buf.extend_from_slice(&f.to_le_bytes());
            }
        }
    }
}

/// 将 serde_json::Value 编码为二进制字节
///
/// 递归编码 JSON 值，支持所有 JSON 类型。
/// Array：tag(0x06) + count(4B) + 逐元素编码
/// Object：tag(0x07) + count(4B) + 逐键值对编码
///
/// 深度限制：超过 MAX_RECURSION_DEPTH 时降级为 Null，防止恶意超深嵌套 JSON 导致栈溢出。
///
/// BATCH-42 对齐注记：降级阈值取 `depth + 1 >= MAX_RECURSION_DEPTH`（即 depth=127
/// 处降级）而非 `depth >= 128`——解码侧 `MAX_DECODE_DEPTH=128` 拒读 depth≥128 的值，
/// 若允许在 depth=128 写降级 Null 叶子，会产出"写入成功、读取解码失败"的数据
///（写入/读取不对称）。降级后产物最深 Null 叶子 depth=127，编解码全程对称。
const MAX_RECURSION_DEPTH: u32 = 128;

pub(crate) fn encode_json_value(value: &Value, buf: &mut Vec<u8>, depth: u32) {
    // 超深嵌套降级为 Null，防止栈溢出（审查 #6 修复）；阈值 -1 对齐解码侧读边界（BATCH-42）
    if depth + 1 >= MAX_RECURSION_DEPTH {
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

#[cfg(test)]
mod encoding_order_tests {
    use super::*;

    fn enc(v: &CompactValue) -> Vec<u8> {
        let mut b = Vec::new();
        encode_value_to_bytes(v, &mut b);
        b
    }
    #[test]
    fn i64_ordered_encoding_preserves_sign_order() {
        // 翻转最高位后无符号比较 = 有符号比较
        assert!(encode_i64_ordered(i64::MIN) < encode_i64_ordered(-1));
        assert!(encode_i64_ordered(-1) < encode_i64_ordered(0));
        assert!(encode_i64_ordered(0) < encode_i64_ordered(1));
        assert!(encode_i64_ordered(i64::MAX) > encode_i64_ordered(0));
    }

    #[test]
    fn compare_encoded_numeric_orders() {
        let a = enc(&CompactValue::I64(10));
        let b = enc(&CompactValue::I64(20));
        assert_eq!(compare_encoded(&a, &b), Some(Ordering::Less));
        assert_eq!(compare_encoded(&b, &a), Some(Ordering::Greater));
        assert_eq!(compare_encoded(&a, &a), Some(Ordering::Equal));
        // 负数 < 正数（排序语义保持）
        let neg = enc(&CompactValue::I64(-5));
        assert_eq!(compare_encoded(&neg, &a), Some(Ordering::Less));
    }

    #[test]
    fn compare_encoded_string_orders_lexicographic() {
        let a = enc(&CompactValue::SmallStr(SmallStr::new("apple").unwrap()));
        let b = enc(&CompactValue::SmallStr(SmallStr::new("banana").unwrap()));
        assert_eq!(compare_encoded(&a, &b), Some(Ordering::Less));
    }

    #[test]
    fn compare_encoded_bool_orders() {
        let f = enc(&CompactValue::Bool(false));
        let t = enc(&CompactValue::Bool(true));
        assert_eq!(compare_encoded(&f, &t), Some(Ordering::Less));
    }

    #[test]
    fn compare_encoded_malformed_returns_none() {
        // 🔴-3 守卫：截断字节返回 None 而非 panic
        let t = enc(&CompactValue::Bool(true));
        let truncated = &t[..1];
        assert_eq!(compare_encoded(truncated, &t), None);
        assert_eq!(compare_encoded(&[], &t), None);
    }

    #[test]
    fn eval_filter_binary_six_ops() {
        let five = enc(&CompactValue::I64(5));
        let ten = enc(&CompactValue::I64(10));
        // op: 0=eq 1=ne 2=gt 3=ge 4=lt 5=le
        assert!(eval_filter_binary(&ten, &ten, 0), "eq");
        assert!(eval_filter_binary(&ten, &five, 1), "ne");
        assert!(eval_filter_binary(&ten, &five, 2), "gt");
        assert!(eval_filter_binary(&ten, &ten, 3), "ge");
        assert!(eval_filter_binary(&five, &ten, 4), "lt");
        assert!(eval_filter_binary(&five, &ten, 5), "le");
        // 不成立的方向
        assert!(!eval_filter_binary(&five, &ten, 2));
        assert!(!eval_filter_binary(&ten, &five, 4));
    }

    #[test]
    fn roundtrip_via_decode() {
        use super::super::decoding::decode_value_from_bytes;
        for v in [
            CompactValue::Null,
            CompactValue::Bool(true),
            CompactValue::I64(-42),
            CompactValue::U64(u64::MAX),
            CompactValue::F64(3.25),
        ] {
            let bytes = enc(&v);
            let (out, consumed) = decode_value_from_bytes(&bytes)
                .unwrap_or_else(|| panic!("decode 失败: {v:?}"));
            assert_eq!(consumed, bytes.len(), "全量消费: {v:?}");
            assert_eq!(out, v, "往返一致: {v:?}");
        }
    }

    // ── 以下为 R15 覆盖率实测补缺（比较分支 + 变长/Decimal/JSON 编码臂）──

    #[test]
    fn compare_encoded_tag_order_and_null_equal() {
        // 不同 tag 按 tag 值排序：Bool(0x01) < I64(0x02)
        let b = enc(&CompactValue::Bool(true));
        let i = enc(&CompactValue::I64(0));
        assert_eq!(compare_encoded(&b, &i), Some(Ordering::Less));
        assert_eq!(compare_encoded(&i, &b), Some(Ordering::Greater));

        // 同 tag 0x00（Null）→ Equal（equal 分支）
        let nul = enc(&CompactValue::Null);
        assert_eq!(compare_encoded(&nul, &nul), Some(Ordering::Equal));
    }

    #[test]
    fn compare_encoded_numeric_value_order_not_lexicographic() {
        // L136 修复语义：LE 字节序数值比较，非字典序
        let neg = enc(&CompactValue::I64(-1));
        let zero = enc(&CompactValue::I64(0));
        let one = enc(&CompactValue::I64(1));
        assert_eq!(compare_encoded(&neg, &zero), Some(Ordering::Less));
        assert_eq!(compare_encoded(&zero, &one), Some(Ordering::Less));
        assert_eq!(compare_encoded(&one, &one), Some(Ordering::Equal));
    }

    #[test]
    fn compare_encoded_string_branch_including_unknown_tag_none() {
        let sa = enc(&CompactValue::from("a"));
        let sb = enc(&CompactValue::from("b"));
        assert_eq!(compare_encoded(&sa, &sb), Some(Ordering::Less));

        // 前缀串："ab" < "abc"（len+bytes 比较）
        let sab = enc(&CompactValue::from("ab"));
        let sabc = enc(&CompactValue::from("abc"));
        assert_eq!(compare_encoded(&sab, &sabc), Some(Ordering::Less));

        // 未知 tag → None（`_ => None` 分支）
        assert_eq!(compare_encoded(&[0x77], &[0x77]), None);
    }

    #[test]
    fn eval_filter_binary_incomparable_and_unknown_op() {
        let five = enc(&CompactValue::I64(5));
        // 不可比较（None）→ false：给 Bool 截断字节
        assert!(!eval_filter_binary(&[0x01], &five, 0));
        // 未知 op → false
        assert!(!eval_filter_binary(&five, &five, 9));
    }

    #[test]
    fn encode_heap_string_and_decimal_canonical() {
        // 堆 String 臂（>22 字节）
        let long = "y".repeat(40);
        let bytes = enc(&CompactValue::String(long.clone()));
        assert_eq!(bytes[0], 0x05);
        assert_eq!(&bytes[5..], long.as_bytes());

        // Decimal128 按 canonical 字符串编码（plan28：tag 0x05 + "250.00"）
        let bytes = enc(&CompactValue::Decimal128(25_000, 2));
        assert_eq!(bytes[0], 0x05);
        let len = u32::from_le_bytes(bytes[1..5].try_into().unwrap()) as usize;
        assert_eq!(&bytes[5..5 + len], b"250.00", "canonical 字符串带 scale 语义");
    }

    #[test]
    fn encode_json_all_value_kinds_roundtrip() {
        use super::super::decoding::decode_value_from_bytes;
        let json = serde_json::json!({
            "nul": null,
            "b": true,
            "i": -7,
            "u": 18446744073709551615u64,
            "f": 2.5,
            "neg_f": -2.5,
            "s": "text",
            "arr": [1, "two"],
            "obj": {"inner": false}
        });
        let bytes = enc(&CompactValue::Json(json.clone()));
        let (out, consumed) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(consumed, bytes.len());
        assert_eq!(out.to_json_value(), json, "JSON 全类型编码解码往返");
    }

    #[test]
    fn encode_json_negative_float_sorts_before_positive() {
        // BugHunt-R3 修复语义：JSON Number 浮点分支的 total order 公式与 F64 臂一致
        let neg = enc(&CompactValue::Json(serde_json::json!(-1.5)));
        let pos = enc(&CompactValue::Json(serde_json::json!(1.5)));
        assert_eq!(
            compare_encoded(&neg, &pos),
            Some(Ordering::Less),
            "负浮点必须排在正浮点前（符号位翻转公式一致性）"
        );
    }

    #[test]
    fn encode_json_depth_cap_degrades_to_null() {
        // 自内向外构造 135 层嵌套数组（> MAX_RECURSION_DEPTH=128）
        // BATCH-42 修正：超深产物降级后**必须可解码**（写入成功的数据必须可读——
        // 原断言"被解码器拒绝=双向防御一致"实为写入/读取不对称，见 BATCH-42 登记册）。
        // 降级阈值 depth+1>=128 → 最深 Null 叶子 depth=127，解码侧可读。
        let mut v = serde_json::Value::Array(vec![serde_json::Value::Null]);
        for _ in 0..135 {
            v = serde_json::Value::Array(vec![v]);
        }
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::Json(v), &mut buf);
        assert_eq!(buf[0], 0x06, "超深编码不栈溢出，顶层保持数组帧");
        let (out, n) = super::super::decoding::decode_value_from_bytes(&buf)
            .expect("B42 对齐后：超深降级产物必须可解码（写入成功的数据必须可读）");
        assert_eq!(n, buf.len(), "consumed 守恒");
        // 降级语义：深层被截为 Null 叶子——读回值 != 原输入，但深度有限且结构完整
        let mut depth = 0;
        let mut cur = &out.to_json_value();
        while cur.is_array() {
            cur = &cur[0];
            depth += 1;
        }
        assert!(depth < 128, "降级产物深度受限（实测 {depth} 层）");
        assert!(cur.is_null(), "最深层为降级 Null");

        // 双守卫之内（100 层）完整往返
        let mut v = serde_json::Value::Array(vec![serde_json::Value::Null]);
        for _ in 0..100 {
            v = serde_json::Value::Array(vec![v]);
        }
        let mut buf2 = Vec::new();
        encode_value_to_bytes(&CompactValue::Json(v.clone()), &mut buf2);
        let (out, n) = super::super::decoding::decode_value_from_bytes(&buf2).unwrap();
        assert_eq!(n, buf2.len());
        assert_eq!(out.to_json_value(), v);
    }
}
