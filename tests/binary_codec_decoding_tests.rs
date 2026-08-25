//! binary_codec decoding 集成测试
//!
//! 覆盖 `decode_value_from_bytes`、`skip_value` 的全部代码路径。
//! 遵循铁律 17：AAA + 精确断言 + 行为描述命名。

use pks_db::storage::binary_codec::{decode_value_from_bytes, encode_value_to_bytes, skip_value};
use pks_db::storage::pks_backend::{CompactValue, SmallStr};

/// 辅助：编码 CompactValue 到字节
fn encode_val(v: &CompactValue) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(v, &mut buf);
    buf
}

// ============================================================================
// decode_value_from_bytes — Null
// ============================================================================

#[test]
fn decode_null_returns_null_and_consumes_one_byte() {
    let (val, consumed) = decode_value_from_bytes(&[0x00]).unwrap();
    assert_eq!(val, CompactValue::Null);
    assert_eq!(consumed, 1);
}

#[test]
fn decode_null_extra_bytes_still_succeeds_with_one_byte_consumed() {
    let (val, consumed) = decode_value_from_bytes(&[0x00, 0xFF, 0xFF]).unwrap();
    assert_eq!(val, CompactValue::Null);
    assert_eq!(consumed, 1);
}

// ============================================================================
// decode_value_from_bytes — Bool
// ============================================================================

#[test]
fn decode_bool_false_is_decoded_correctly() {
    let (val, consumed) = decode_value_from_bytes(&[0x01, 0x00]).unwrap();
    assert_eq!(val, CompactValue::Bool(false));
    assert_eq!(consumed, 2);
}

#[test]
fn decode_bool_true_is_decoded_correctly() {
    let (val, consumed) = decode_value_from_bytes(&[0x01, 0x01]).unwrap();
    assert_eq!(val, CompactValue::Bool(true));
    assert_eq!(consumed, 2);
}

#[test]
fn decode_bool_any_nonzero_second_byte_is_true() {
    let (val, _) = decode_value_from_bytes(&[0x01, 0x42]).unwrap();
    assert_eq!(val, CompactValue::Bool(true));
}

#[test]
fn decode_bool_truncated_one_byte_returns_none() {
    assert!(decode_value_from_bytes(&[0x01]).is_none());
}

// ============================================================================
// decode_value_from_bytes — I64
// ============================================================================

#[test]
fn decode_i64_zero_roundtrips() {
    let bytes = encode_val(&CompactValue::I64(0));
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::I64(0));
    assert_eq!(consumed, 9);
}

#[test]
fn decode_i64_min_roundtrips() {
    let bytes = encode_val(&CompactValue::I64(i64::MIN));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::I64(i64::MIN));
}

#[test]
fn decode_i64_max_roundtrips() {
    let bytes = encode_val(&CompactValue::I64(i64::MAX));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::I64(i64::MAX));
}

#[test]
fn decode_i64_negative_one_roundtrips() {
    let bytes = encode_val(&CompactValue::I64(-1));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::I64(-1));
}

#[test]
fn decode_i64_truncated_eight_bytes_returns_none() {
    // tag 0x02 + 7 bytes = 8 total, need 9
    assert!(decode_value_from_bytes(&[0x02, 0, 0, 0, 0, 0, 0, 0]).is_none());
}

#[test]
fn decode_i64_truncated_empty_returns_none() {
    assert!(decode_value_from_bytes(&[0x02]).is_none());
}

// ============================================================================
// decode_value_from_bytes — U64
// ============================================================================

#[test]
fn decode_u64_zero_roundtrips() {
    let bytes = encode_val(&CompactValue::U64(0));
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::U64(0));
    assert_eq!(consumed, 9);
}

#[test]
fn decode_u64_max_roundtrips() {
    let bytes = encode_val(&CompactValue::U64(u64::MAX));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::U64(u64::MAX));
}

#[test]
fn decode_u64_truncated_returns_none() {
    assert!(decode_value_from_bytes(&[0x03, 0, 0, 0]).is_none());
}

// ============================================================================
// decode_value_from_bytes — F64
// ============================================================================

#[test]
fn decode_f64_zero_roundtrips() {
    let bytes = encode_val(&CompactValue::F64(0.0));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::F64(0.0));
}

#[test]
fn decode_f64_negative_zero_roundtrips() {
    let bytes = encode_val(&CompactValue::F64(-0.0));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    let decoded = match val {
        CompactValue::F64(f) => f,
        _ => panic!("expected F64"),
    };
    assert!(decoded.is_sign_negative());
    assert_eq!(decoded, -0.0);
}

#[test]
fn decode_f64_positive_roundtrips() {
    for &v in &[1.0, 1.5, f64::MAX, f64::MIN_POSITIVE, 1e308] {
        let bytes = encode_val(&CompactValue::F64(v));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(val, CompactValue::F64(v), "roundtrip failed for {}", v);
    }
}

#[test]
fn decode_f64_negative_roundtrips() {
    for &v in &[-1.0, -1.5, f64::MIN, -f64::MIN_POSITIVE, -1e308] {
        let bytes = encode_val(&CompactValue::F64(v));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(val, CompactValue::F64(v), "roundtrip failed for {}", v);
    }
}

#[test]
fn decode_f64_infinity_roundtrips() {
    let bytes = encode_val(&CompactValue::F64(f64::INFINITY));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::F64(f64::INFINITY));
}

#[test]
fn decode_f64_neg_infinity_roundtrips() {
    let bytes = encode_val(&CompactValue::F64(f64::NEG_INFINITY));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::F64(f64::NEG_INFINITY));
}

#[test]
fn decode_f64_nan_roundtrips() {
    let bytes = encode_val(&CompactValue::F64(f64::NAN));
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    match val {
        CompactValue::F64(f) => assert!(f.is_nan()),
        _ => panic!("expected F64"),
    }
}

#[test]
fn decode_f64_truncated_returns_none() {
    assert!(decode_value_from_bytes(&[0x04, 0, 0, 0]).is_none());
}

// ============================================================================
// decode_value_from_bytes — String
// ============================================================================

#[test]
fn decode_string_roundtrips() {
    let original = CompactValue::String("hello world".to_string());
    let bytes = encode_val(&original);
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
    assert_eq!(consumed, 1 + 4 + 11); // tag + len + data
}

#[test]
fn decode_empty_string_roundtrips() {
    let original = CompactValue::String(String::new());
    let bytes = encode_val(&original);
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
    assert_eq!(consumed, 5); // tag + 4-byte len
}

#[test]
fn decode_small_str_roundtrips() {
    let s = SmallStr::new("hi").unwrap();
    let original = CompactValue::SmallStr(s);
    let bytes = encode_val(&original);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
}

#[test]
fn decode_string_truncated_len_returns_none() {
    // tag=0x05 + only 2 bytes (need 4 for len)
    assert!(decode_value_from_bytes(&[0x05, 0, 0]).is_none());
}

#[test]
fn decode_string_truncated_data_returns_none() {
    // tag + len=10 + only 3 bytes of data
    let buf = vec![0x05, 10, 0, 0, 0, b'a', b'b', b'c'];
    assert!(decode_value_from_bytes(&buf).is_none());
}

// ============================================================================
// decode_value_from_bytes — Array
// ============================================================================

#[test]
fn decode_empty_array_roundtrips() {
    let original = CompactValue::Json(serde_json::Value::Array(vec![]));
    let bytes = encode_val(&original);
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
    assert_eq!(consumed, 5); // tag + 4-byte count
}

#[test]
fn decode_array_of_ints_roundtrips() {
    let arr = serde_json::Value::Array(vec![
        serde_json::Value::Number(serde_json::Number::from(1)),
        serde_json::Value::Number(serde_json::Number::from(2)),
        serde_json::Value::Number(serde_json::Number::from(3)),
    ]);
    let original = CompactValue::Json(arr);
    let bytes = encode_val(&original);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
}

#[test]
fn decode_nested_array_roundtrips() {
    let arr = serde_json::Value::Array(vec![serde_json::Value::Array(vec![
        serde_json::Value::Number(serde_json::Number::from(1)),
    ])]);
    let original = CompactValue::Json(arr);
    let bytes = encode_val(&original);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
}

#[test]
fn decode_array_truncated_returns_none() {
    assert!(decode_value_from_bytes(&[0x06, 0, 0]).is_none());
}

// ============================================================================
// decode_value_from_bytes — Object
// ============================================================================

#[test]
fn decode_empty_object_roundtrips() {
    let obj = serde_json::Value::Object(serde_json::Map::new());
    let original = CompactValue::Json(obj);
    let bytes = encode_val(&original);
    let (val, consumed) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
    assert_eq!(consumed, 5); // tag + 4-byte count
}

#[test]
fn decode_simple_object_roundtrips() {
    let mut map = serde_json::Map::new();
    map.insert(
        "key".to_string(),
        serde_json::Value::String("value".to_string()),
    );
    let obj = serde_json::Value::Object(map);
    let original = CompactValue::Json(obj);
    let bytes = encode_val(&original);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
}

#[test]
fn decode_nested_object_roundtrips() {
    let mut inner = serde_json::Map::new();
    inner.insert("nested_key".to_string(), serde_json::Value::Bool(true));
    let mut outer = serde_json::Map::new();
    outer.insert("outer".to_string(), serde_json::Value::Object(inner));
    let obj = serde_json::Value::Object(outer);
    let original = CompactValue::Json(obj);
    let bytes = encode_val(&original);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, original);
}

#[test]
fn decode_object_truncated_returns_none() {
    assert!(decode_value_from_bytes(&[0x07, 0, 0]).is_none());
}

// ============================================================================
// decode_value_from_bytes — 错误 / 边界
// ============================================================================

#[test]
fn decode_empty_input_returns_none() {
    assert!(decode_value_from_bytes(&[]).is_none());
}

#[test]
fn decode_unknown_tag_returns_none() {
    // tag=0xFF is unknown
    assert!(decode_value_from_bytes(&[0xFF]).is_none());
}

#[test]
fn decode_tag_0x08_returns_none() {
    assert!(decode_value_from_bytes(&[0x08]).is_none());
}

#[test]
fn decode_consumed_offset_allows_sequential_decode() {
    // Encode: [Null, Bool(true), I64(42)]
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Null, &mut buf);
    encode_value_to_bytes(&CompactValue::Bool(true), &mut buf);
    encode_value_to_bytes(&CompactValue::I64(42), &mut buf);

    let (v1, off1) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(v1, CompactValue::Null);
    let (v2, off2) = decode_value_from_bytes(&buf[off1..]).unwrap();
    assert_eq!(v2, CompactValue::Bool(true));
    let (v3, _) = decode_value_from_bytes(&buf[off1 + off2..]).unwrap();
    assert_eq!(v3, CompactValue::I64(42));
}

// ============================================================================
// skip_value 测试
// ============================================================================

#[test]
fn skip_null_returns_one() {
    assert_eq!(skip_value(&[0x00]), Some(1));
}

#[test]
fn skip_bool_returns_two() {
    assert_eq!(skip_value(&[0x01, 0x00]), Some(2));
}

// 审计20 🟠-1 回归：Bool/Numeric 标签在截断缓冲上不得返回 Some(>len)
// 原代码对 0x01 返回 Some(2)、0x02..04 返回 Some(9)，不校验 bytes.len()，
// 而同文件 String 分支已修 BUG-6。畸形 bitcask 值可达 → 调用方 pos+=consumed → OOB panic。
#[test]
fn skip_bool_truncated_tag_returns_none() {
    // 仅有 tag 0x01，缺 payload 字节 → 不得声称 consumed=2
    assert_eq!(skip_value(&[0x01]), None);
}

#[test]
fn skip_numeric_truncated_tag_returns_none() {
    // 0x02(I64) 只有 tag，缺 8 字节 payload
    assert_eq!(skip_value(&[0x02]), None);
    // 有部分 payload 但不足 8 字节
    assert_eq!(skip_value(&[0x02, 0x00, 0x00, 0x00]), None);
    // 0x03(F64) 同理
    assert_eq!(skip_value(&[0x03, 0x01, 0x02]), None);
    // 0x04(U64) 同理
    assert_eq!(skip_value(&[0x04]), None);
}

#[test]
fn skip_bool_full_payload_still_returns_two() {
    // 修复后正常情况不受影响
    assert_eq!(skip_value(&[0x01, 0x01]), Some(2));
    assert_eq!(skip_value(&[0x01, 0x00]), Some(2));
}

#[test]
fn skip_i64_returns_nine() {
    let bytes = encode_val(&CompactValue::I64(42));
    assert_eq!(skip_value(&bytes), Some(9));
}

#[test]
fn skip_u64_returns_nine() {
    let bytes = encode_val(&CompactValue::U64(100));
    assert_eq!(skip_value(&bytes), Some(9));
}

#[test]
fn skip_f64_returns_nine() {
    let bytes = encode_val(&CompactValue::F64(1.5));
    assert_eq!(skip_value(&bytes), Some(9));
}

#[test]
fn skip_string_returns_correct_length() {
    let bytes = encode_val(&CompactValue::String("hello world".to_string()));
    assert_eq!(skip_value(&bytes), Some(1 + 4 + 11));
}

#[test]
fn skip_empty_string_returns_five() {
    let bytes = encode_val(&CompactValue::String(String::new()));
    assert_eq!(skip_value(&bytes), Some(5));
}

#[test]
fn skip_array_returns_correct_length() {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Null, &mut buf);
    encode_value_to_bytes(&CompactValue::Bool(true), &mut buf);
    // manual array: [Null, Bool(true)]
    let count = 2u32;
    let tag: u8 = 0x06;
    let mut arr_bytes = vec![tag];
    arr_bytes.extend_from_slice(&count.to_le_bytes());
    arr_bytes.extend_from_slice(&buf);
    assert_eq!(skip_value(&arr_bytes), Some(5 + buf.len()));
}

#[test]
fn skip_empty_array_returns_five() {
    assert_eq!(skip_value(&[0x06, 0, 0, 0, 0]), Some(5));
}

#[test]
fn skip_object_returns_correct_length() {
    let mut val_buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Bool(true), &mut val_buf);
    // manual object: {"k": true}
    // 键 "k" 编码为 string: tag 0x05 + 4B len + data
    let mut obj_bytes = vec![0x07, 0x01, 0x00, 0x00, 0x00]; // tag + count=1
    let key = b"k";
    obj_bytes.push(0x05); // key 的 string tag
    obj_bytes.extend_from_slice(&(key.len() as u32).to_le_bytes());
    obj_bytes.extend_from_slice(key);
    obj_bytes.extend_from_slice(&val_buf);
    assert_eq!(skip_value(&obj_bytes), Some(obj_bytes.len()));
}

#[test]
fn skip_empty_object_returns_five() {
    assert_eq!(skip_value(&[0x07, 0, 0, 0, 0]), Some(5));
}

#[test]
fn skip_empty_input_returns_none() {
    assert_eq!(skip_value(&[]), None);
}

#[test]
fn skip_unknown_tag_returns_none() {
    assert_eq!(skip_value(&[0xFF]), None);
}

#[test]
fn skip_truncated_string_returns_none() {
    assert_eq!(skip_value(&[0x05, 0, 0]), None);
}

#[test]
fn skip_truncated_array_returns_none() {
    assert_eq!(skip_value(&[0x06, 0]), None);
}

#[test]
fn skip_truncated_object_returns_none() {
    assert_eq!(skip_value(&[0x07, 0]), None);
}

#[test]
fn skip_tag_range_02_to_04_all_return_nine() {
    // I64, U64, F64 all have 9-byte fixed-length encoding
    let bytes_02 = encode_val(&CompactValue::I64(1));
    let bytes_03 = encode_val(&CompactValue::U64(1));
    let bytes_04 = encode_val(&CompactValue::F64(1.0));
    assert_eq!(skip_value(&bytes_02), Some(9));
    assert_eq!(skip_value(&bytes_03), Some(9));
    assert_eq!(skip_value(&bytes_04), Some(9));
}

#[test]
fn skip_value_consumed_offset_allows_sequential_skip() {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Null, &mut buf);
    encode_value_to_bytes(&CompactValue::Bool(true), &mut buf);
    encode_value_to_bytes(&CompactValue::I64(42), &mut buf);
    encode_value_to_bytes(&CompactValue::String("test".to_string()), &mut buf);

    let off1 = skip_value(&buf).unwrap();
    assert_eq!(off1, 1); // Null
    let off2 = skip_value(&buf[off1..]).unwrap();
    assert_eq!(off2, 2); // Bool
    let off3 = skip_value(&buf[off1 + off2..]).unwrap();
    assert_eq!(off3, 9); // I64
    let off4 = skip_value(&buf[off1 + off2 + off3..]).unwrap();
    assert_eq!(off4, 1 + 4 + 4); // String("test"): tag + len + data
}

// ============================================================================
// 往返测试（encode → decode，所有类型）
// ============================================================================

#[test]
fn roundtrip_null() {
    let bytes = encode_val(&CompactValue::Null);
    let (val, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(val, CompactValue::Null);
}

#[test]
fn roundtrip_bool_true_and_false() {
    for &b in &[true, false] {
        let bytes = encode_val(&CompactValue::Bool(b));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(val, CompactValue::Bool(b));
    }
}

#[test]
fn roundtrip_i64_various_values() {
    for &v in &[0, 1, -1, i64::MIN, i64::MAX, 42, -9876543210] {
        let bytes = encode_val(&CompactValue::I64(v));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(val, CompactValue::I64(v), "roundtrip failed for {}", v);
    }
}

#[test]
fn roundtrip_u64_various_values() {
    for &v in &[0, 1, u64::MAX, 42, 1_000_000] {
        let bytes = encode_val(&CompactValue::U64(v));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(val, CompactValue::U64(v), "roundtrip failed for {}", v);
    }
}

#[test]
fn roundtrip_f64_various_values() {
    for &v in &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        std::f64::consts::PI,
        1e-308,
        -1e-308,
    ] {
        let bytes = encode_val(&CompactValue::F64(v));
        let (val, _) = decode_value_from_bytes(&bytes).unwrap();
        match val {
            CompactValue::F64(decoded) => {
                if v.is_nan() {
                    assert!(decoded.is_nan(), "NaN roundtrip failed");
                } else {
                    assert_eq!(decoded, v, "roundtrip failed for {}", v);
                }
            }
            _ => panic!("expected F64, got {:?}", val),
        }
    }
}

#[test]
fn roundtrip_string_various_values() {
    for s in &["", "a", "hello world", "🦀 rust"] {
        let val = CompactValue::String(s.to_string());
        let bytes = encode_val(&val);
        let (decoded, _) = decode_value_from_bytes(&bytes).unwrap();
        assert_eq!(decoded, val, "roundtrip failed for {:?}", s);
    }
}

#[test]
fn roundtrip_json_mixed() {
    let json = serde_json::json!({
        "name": "pks-db",
        "version": 1,
        "active": true,
        "score": null,
        "tags": ["embedded", "ai-agent"]
    });
    let val = CompactValue::Json(json);
    let bytes = encode_val(&val);
    let (decoded, _) = decode_value_from_bytes(&bytes).unwrap();
    assert_eq!(decoded, val);
}
