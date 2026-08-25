//! BugHunt-R2: binary_codec 边界/异常测试
//!
//! 目标：用截断输入、恶意输入、边界值测出 compare_encoded / decode_value_from_bytes /
//! skip_value / eval_filter_binary 中的真实 panic 和逻辑错误。
//!
//! 已发现 bug：
//! - BUG-4: compare_encoded Bool tag (0x01) 仅 1 字节时 a[1] 越界 panic
//! - BUG-5: compare_encoded String tag (0x05) 声明长度超出实际数据时 a[5..5+len] 越界 panic

use pks_db::storage::binary_codec::{
    compare_encoded, decode_value_from_bytes, encode_i64_ordered, encode_value_to_bytes,
    eval_filter_binary, skip_value,
};
use pks_db::storage::pks_backend::CompactValue;
use std::cmp::Ordering;

// ========================================================================
// compare_encoded: Bool tag (0x01) 边界
// ========================================================================

#[test]
fn bughunt_compare_bool_truncated_tag_only_returns_none() {
    // BUG-4: tag=0x01 (Bool) 但只有 1 字节，a[1] 越界 panic
    // 修复后应返回 None
    let a = [0x01u8]; // 仅 tag，无值字节
    let b = [0x01u8, 1]; // tag + true
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "Bool tag 仅 1 字节应返回 None，而非 panic");
}

#[test]
fn bughunt_compare_bool_both_truncated_returns_none() {
    // 两侧都截断
    let a = [0x01u8];
    let b = [0x01u8];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "两侧 Bool tag 都仅 1 字节应返回 None");
}

#[test]
fn bughunt_compare_bool_second_truncated_returns_none() {
    // 第二个截断
    let a = [0x01u8, 0];
    let b = [0x01u8];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "第二个 Bool tag 仅 1 字节应返回 None");
}

#[test]
fn bughunt_compare_bool_valid_false_vs_true() {
    // 正常情况：false (0) vs true (1)
    let a = [0x01u8, 0];
    let b = [0x01u8, 1];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Less));
}

#[test]
fn bughunt_compare_bool_valid_true_vs_false() {
    let a = [0x01u8, 1];
    let b = [0x01u8, 0];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Greater));
}

#[test]
fn bughunt_compare_bool_valid_equal() {
    let a = [0x01u8, 1];
    let b = [0x01u8, 1];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Equal));
}

// ========================================================================
// compare_encoded: String tag (0x05) 边界
// ========================================================================

#[test]
fn bughunt_compare_string_truncated_data_returns_none() {
    // BUG-5: tag=0x05, len=3 但实际只有 0 字节数据 → a[5..8] 越界 panic
    // 修复后应返回 None
    let a = [0x05u8, 0x03, 0x00, 0x00, 0x00]; // tag + len(3) 但无数据
    let b = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'x']; // tag + len(1) + "x"
    let result = compare_encoded(&a, &b);
    assert_eq!(
        result, None,
        "String tag 声明长度超出实际数据应返回 None，而非 panic"
    );
}

#[test]
fn bughunt_compare_string_second_truncated_returns_none() {
    let a = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'x'];
    let b = [0x05u8, 0x03, 0x00, 0x00, 0x00]; // 声明 len=3 但无数据
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "第二个 String tag 截断应返回 None");
}

#[test]
fn bughunt_compare_string_both_truncated_returns_none() {
    let a = [0x05u8, 0x0A, 0x00, 0x00, 0x00]; // len=10 但无数据
    let b = [0x05u8, 0x0A, 0x00, 0x00, 0x00];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "两侧 String tag 都截断应返回 None");
}

#[test]
fn bughunt_compare_string_huge_len_returns_none() {
    // 恶意大长度：len = u32::MAX，实际只有 2 字节数据
    let a = [
        0x05u8, 0xFF, 0xFF, 0xFF, 0xFF, // len = u32::MAX
        b'a', b'b', // 仅 2 字节数据
    ];
    let b = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'x'];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, None, "恶意大长度 String tag 应返回 None");
}

#[test]
fn bughunt_compare_string_zero_len_valid() {
    // 空字符串 vs 空字符串
    let a = [0x05u8, 0x00, 0x00, 0x00, 0x00];
    let b = [0x05u8, 0x00, 0x00, 0x00, 0x00];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Equal));
}

#[test]
fn bughunt_compare_string_empty_vs_nonempty() {
    // 空字符串 < 非空字符串
    let a = [0x05u8, 0x00, 0x00, 0x00, 0x00];
    let b = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'a'];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Less));
}

#[test]
fn bughunt_compare_string_lexicographic() {
    let a = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'a'];
    let b = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'b'];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Less));
}

#[test]
fn bughunt_compare_string_different_lengths() {
    // "ab" > "a" (前者是后者的前缀，长的更大)
    let a = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'a'];
    let b = [0x05u8, 0x02, 0x00, 0x00, 0x00, b'a', b'b'];
    let result = compare_encoded(&a, &b);
    assert_eq!(result, Some(Ordering::Less));
}

// ========================================================================
// compare_encoded: Null / I64 / U64 / F64 tag 边界
// ========================================================================

#[test]
fn bughunt_compare_null_both_empty_tag() {
    let a = [0x00u8];
    let b = [0x00u8];
    assert_eq!(compare_encoded(&a, &b), Some(Ordering::Equal));
}

#[test]
fn bughunt_compare_i64_truncated_returns_none() {
    // tag=0x02 但只有 4 字节数据（需 8 字节）
    let a = [0x02u8, 0x01, 0x02, 0x03, 0x04]; // 仅 4 字节
    let b = [
        0x02u8, 0x00, 0x00, 0x00, 0x00, 0x80, 0x00, 0x00, 0x00, // 完整 8 字节 (encoded 0)
    ];
    assert_eq!(compare_encoded(&a, &b), None);
}

#[test]
fn bughunt_compare_u64_truncated_returns_none() {
    let a = [0x03u8, 0x01, 0x00, 0x00]; // 仅 3 字节
    let b = [0x03u8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(compare_encoded(&a, &b), None);
}

#[test]
fn bughunt_compare_f64_truncated_returns_none() {
    let a = [0x04u8, 0x01]; // 仅 1 字节
    let b = [0x04u8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(compare_encoded(&a, &b), None);
}

#[test]
fn bughunt_compare_empty_input_returns_none() {
    let a: [u8; 0] = [];
    let b = [0x00u8];
    assert_eq!(compare_encoded(&a, &b), None);
    assert_eq!(compare_encoded(&b, &a), None);
    assert_eq!(compare_encoded(&a, &a), None);
}

#[test]
fn bughunt_compare_unknown_tag_returns_none() {
    let a = [0xFFu8, 0x01, 0x02];
    let b = [0xFFu8, 0x01, 0x02];
    assert_eq!(compare_encoded(&a, &b), None);
}

#[test]
fn bughunt_compare_different_tags_ordered_by_tag() {
    // Null (0x00) < Bool (0x01) < I64 (0x02) < U64 (0x03) < F64 (0x04) < String (0x05)
    let null = [0x00u8];
    let bool_v = [0x01u8, 1];
    assert_eq!(compare_encoded(&null, &bool_v), Some(Ordering::Less));
    assert_eq!(compare_encoded(&bool_v, &null), Some(Ordering::Greater));
}

#[test]
fn bughunt_compare_i64_min_max_ordering() {
    // i64::MIN encoded < 0 encoded < i64::MAX encoded
    let min_encoded = encode_i64_ordered(i64::MIN).to_le_bytes();
    let zero_encoded = encode_i64_ordered(0).to_le_bytes();
    let max_encoded = encode_i64_ordered(i64::MAX).to_le_bytes();

    let mut a = vec![0x02u8];
    a.extend_from_slice(&min_encoded);
    let mut b = vec![0x02u8];
    b.extend_from_slice(&zero_encoded);
    let mut c = vec![0x02u8];
    c.extend_from_slice(&max_encoded);

    assert_eq!(compare_encoded(&a, &b), Some(Ordering::Less));
    assert_eq!(compare_encoded(&b, &c), Some(Ordering::Less));
    assert_eq!(compare_encoded(&a, &c), Some(Ordering::Less));
}

// ========================================================================
// eval_filter_binary: 边界
// ========================================================================

#[test]
fn bughunt_eval_filter_bool_truncated_returns_false() {
    // 继承 compare_encoded 的 Bool 截断 bug：不应 panic，应安全返回 false
    let field = [0x01u8]; // 截断 Bool
    let filter = [0x01u8, 1]; // Bool true
    // op=0 (EQ)
    let result = eval_filter_binary(&field, &filter, 0);
    assert!(
        !result,
        "截断 Bool 不应 panic，eval_filter_binary 应安全返回 false"
    );
}

#[test]
fn bughunt_eval_filter_string_truncated_returns_false() {
    // 继承 compare_encoded 的 String 截断 bug
    let field = [0x05u8, 0x0A, 0x00, 0x00, 0x00]; // len=10 但无数据
    let filter = [0x05u8, 0x01, 0x00, 0x00, 0x00, b'x'];
    let result = eval_filter_binary(&field, &filter, 0);
    assert!(!result, "截断 String 不应 panic，应返回 false");
}

#[test]
fn bughunt_eval_filter_unknown_op_returns_false() {
    let mut field = vec![0x02u8];
    field.extend_from_slice(&encode_i64_ordered(42).to_le_bytes());
    let mut filter = vec![0x02u8];
    filter.extend_from_slice(&encode_i64_ordered(42).to_le_bytes());
    // op=99 不存在
    assert!(!eval_filter_binary(&field, &filter, 99));
}

#[test]
fn bughunt_eval_filter_all_ops() {
    let mut field = vec![0x02u8];
    field.extend_from_slice(&encode_i64_ordered(10).to_le_bytes());
    let mut filter = vec![0x02u8];
    filter.extend_from_slice(&encode_i64_ordered(5).to_le_bytes());

    // 10 > 5
    assert!(eval_filter_binary(&field, &filter, 2)); // GT
    assert!(eval_filter_binary(&field, &filter, 3)); // GTE
    assert!(!eval_filter_binary(&field, &filter, 4)); // LT
    assert!(!eval_filter_binary(&field, &filter, 5)); // LTE
    assert!(!eval_filter_binary(&field, &filter, 0)); // EQ
    assert!(eval_filter_binary(&field, &filter, 1)); // NE
}

// ========================================================================
// decode_value_from_bytes: 边界
// ========================================================================

#[test]
fn bughunt_decode_empty_returns_none() {
    assert_eq!(decode_value_from_bytes(&[]), None);
}

#[test]
fn bughunt_decode_null() {
    let (val, sz) = decode_value_from_bytes(&[0x00u8]).unwrap();
    assert_eq!(val, CompactValue::Null);
    assert_eq!(sz, 1);
}

#[test]
fn bughunt_decode_bool_truncated_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x01u8]), None);
}

#[test]
fn bughunt_decode_bool_false() {
    let (val, sz) = decode_value_from_bytes(&[0x01u8, 0x00]).unwrap();
    assert_eq!(val, CompactValue::Bool(false));
    assert_eq!(sz, 2);
}

#[test]
fn bughunt_decode_bool_true() {
    let (val, sz) = decode_value_from_bytes(&[0x01u8, 0x01]).unwrap();
    assert_eq!(val, CompactValue::Bool(true));
    assert_eq!(sz, 2);
}

#[test]
fn bughunt_decode_bool_nonzero_is_true() {
    // 任何非零值都是 true
    let (val, _) = decode_value_from_bytes(&[0x01u8, 0xFF]).unwrap();
    assert_eq!(val, CompactValue::Bool(true));
}

#[test]
fn bughunt_decode_i64_truncated_returns_none() {
    // 需 9 字节，只给 5 字节
    assert_eq!(decode_value_from_bytes(&[0x02u8, 0, 0, 0, 0]), None);
}

#[test]
fn bughunt_decode_i64_min() {
    let encoded = encode_i64_ordered(i64::MIN).to_le_bytes();
    let mut buf = vec![0x02u8];
    buf.extend_from_slice(&encoded);
    let (val, sz) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::I64(i64::MIN));
    assert_eq!(sz, 9);
}

#[test]
fn bughunt_decode_i64_max() {
    let encoded = encode_i64_ordered(i64::MAX).to_le_bytes();
    let mut buf = vec![0x02u8];
    buf.extend_from_slice(&encoded);
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::I64(i64::MAX));
}

#[test]
fn bughunt_decode_i64_zero() {
    let encoded = encode_i64_ordered(0).to_le_bytes();
    let mut buf = vec![0x02u8];
    buf.extend_from_slice(&encoded);
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::I64(0));
}

#[test]
fn bughunt_decode_u64_truncated_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x03u8, 0, 0, 0, 0]), None);
}

#[test]
fn bughunt_decode_u64_max() {
    let val_bytes = u64::MAX.to_le_bytes();
    let mut buf = vec![0x03u8];
    buf.extend_from_slice(&val_bytes);
    let (val, sz) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::U64(u64::MAX));
    assert_eq!(sz, 9);
}

#[test]
fn bughunt_decode_f64_truncated_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x04u8, 0, 0, 0, 0]), None);
}

#[test]
fn bughunt_decode_f64_zero() {
    // f64 0.0 的 bits = 0x0000000000000000 (positive)
    // encode mask = (0 * MAX) | (1 << 63) = 0x8000000000000000
    // signed_bits = 0x0000... ^ 0x8000... = 0x8000000000000000
    let mut buf = vec![0x04u8];
    buf.extend_from_slice(&0x8000000000000000u64.to_le_bytes());
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::F64(0.0_f64));
}

#[test]
fn bughunt_decode_f64_neg_zero() {
    // f64 -0.0 的 bits = 0x8000000000000000 (negative)
    // encode mask = (1 * MAX) | (1 << 63) = 0xFFFFFFFFFFFFFFFF
    // signed_bits = 0x8000... ^ 0xFFFF... = 0x7FFFFFFFFFFFFFFF
    let mut buf = vec![0x04u8];
    buf.extend_from_slice(&0x7FFFFFFFFFFFFFFFu64.to_le_bytes());
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(val, CompactValue::F64(-0.0_f64));
}

#[test]
fn bughunt_decode_f64_nan() {
    // NaN bits = 0x7FF8000000000000 (positive)
    // encode mask = 0x8000000000000000
    // signed_bits = 0x7FF8000000000000 ^ 0x8000000000000000 = 0xFFF8000000000000
    let mut buf = vec![0x04u8];
    buf.extend_from_slice(&0xFFF8000000000000u64.to_le_bytes());
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    match val {
        CompactValue::F64(f) => assert!(f.is_nan(), "应解码为 NaN"),
        _ => panic!("应为 F64"),
    }
}

#[test]
fn bughunt_decode_f64_infinity() {
    // f64 +inf bits = 0x7FF0000000000000 (positive)
    // encode mask = 0x8000000000000000
    // signed_bits = 0x7FF0000000000000 ^ 0x8000000000000000 = 0xFFF0000000000000
    let mut buf = vec![0x04u8];
    buf.extend_from_slice(&0xFFF0000000000000u64.to_le_bytes());
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    match val {
        CompactValue::F64(f) => assert!(f.is_infinite() && f.is_sign_positive()),
        _ => panic!("应为 F64"),
    }
}

#[test]
fn bughunt_decode_f64_neg_infinity() {
    // f64 -inf bits = 0xFFF0000000000000 (negative)
    // encode mask = 0xFFFFFFFFFFFFFFFF
    // signed_bits = 0xFFF0000000000000 ^ 0xFFFF... = 0x000FFFFFFFFFFFFF
    let mut buf = vec![0x04u8];
    buf.extend_from_slice(&0x000FFFFFFFFFFFFFu64.to_le_bytes());
    let (val, _) = decode_value_from_bytes(&buf).unwrap();
    match val {
        CompactValue::F64(f) => assert!(f.is_infinite() && f.is_sign_negative()),
        _ => panic!("应为 F64"),
    }
}

#[test]
fn bughunt_decode_string_truncated_header_returns_none() {
    // 需 5 字节 header，只给 3 字节
    assert_eq!(decode_value_from_bytes(&[0x05u8, 0x01, 0x00]), None);
}

#[test]
fn bughunt_decode_string_truncated_data_returns_none() {
    // 声明 len=5 但只有 2 字节数据
    assert_eq!(
        decode_value_from_bytes(&[0x05u8, 0x05, 0x00, 0x00, 0x00, b'a', b'b']),
        None
    );
}

#[test]
fn bughunt_decode_string_empty() {
    let (val, sz) = decode_value_from_bytes(&[0x05u8, 0x00, 0x00, 0x00, 0x00]).unwrap();
    assert_eq!(sz, 5);
    // 空字符串可能是 SmallStr 或 String
    match val {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), ""),
        CompactValue::String(s) => assert_eq!(s, ""),
        _ => panic!("应为字符串类型"),
    }
}

#[test]
fn bughunt_decode_string_utf8_invalid() {
    // 无效 UTF-8 序列：0xFF 0xFE 不是有效 UTF-8
    // from_utf8_lossy 会用替代字符，不应 panic
    let buf = [0x05u8, 0x02, 0x00, 0x00, 0x00, 0xFF, 0xFE];
    let result = decode_value_from_bytes(&buf);
    assert!(
        result.is_some(),
        "无效 UTF-8 应通过 lossy 转换，不返回 None"
    );
    let (val, sz) = result.unwrap();
    assert_eq!(sz, 7);
    let _ = val; // 不 panic 即可
}

#[test]
fn bughunt_decode_unknown_tag_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x99u8]), None);
    assert_eq!(decode_value_from_bytes(&[0x08u8, 0x01]), None);
}

// ========================================================================
// decode_value_from_bytes: Array / Object 边界
// ========================================================================

#[test]
fn bughunt_decode_array_truncated_header_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x06u8, 0x01, 0x00]), None);
}

#[test]
fn bughunt_decode_array_empty() {
    let (val, sz) = decode_value_from_bytes(&[0x06u8, 0x00, 0x00, 0x00, 0x00]).unwrap();
    assert_eq!(sz, 5);
    match val {
        CompactValue::Json(serde_json::Value::Array(arr)) => {
            assert!(arr.is_empty(), "空数组应解码为空 Vec");
        }
        _ => panic!("应为 JSON Array"),
    }
}

#[test]
fn bughunt_decode_array_with_null_elements() {
    // [null, null]
    let buf = [0x06u8, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00];
    let (val, sz) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(sz, 7);
    match val {
        CompactValue::Json(serde_json::Value::Array(arr)) => {
            assert_eq!(arr.len(), 2);
            assert_eq!(arr[0], serde_json::Value::Null);
            assert_eq!(arr[1], serde_json::Value::Null);
        }
        _ => panic!("应为 JSON Array"),
    }
}

#[test]
fn bughunt_decode_array_truncated_element_returns_none() {
    // count=2 但只有 1 个完整 null
    let buf = [0x06u8, 0x02, 0x00, 0x00, 0x00, 0x00];
    assert_eq!(decode_value_from_bytes(&buf), None);
}

#[test]
fn bughunt_decode_object_truncated_header_returns_none() {
    assert_eq!(decode_value_from_bytes(&[0x07u8, 0x01]), None);
}

#[test]
fn bughunt_decode_object_empty() {
    let (val, sz) = decode_value_from_bytes(&[0x07u8, 0x00, 0x00, 0x00, 0x00]).unwrap();
    assert_eq!(sz, 5);
    match val {
        CompactValue::Json(serde_json::Value::Object(obj)) => {
            assert!(obj.is_empty());
        }
        _ => panic!("应为 JSON Object"),
    }
}

#[test]
fn bughunt_decode_object_wrong_key_tag_returns_none() {
    // 对象的 key 必须以 0x05 开头，这里用 0x02
    let buf = [
        0x07u8, 0x01, 0x00, 0x00, 0x00, // count=1
        0x02, // 错误的 key tag（应为 0x05）
    ];
    assert_eq!(decode_value_from_bytes(&buf), None);
}

#[test]
fn bughunt_decode_object_truncated_key_returns_none() {
    // key tag=0x05, key_len=5 但只有 2 字节 key
    let buf = [
        0x07u8, 0x01, 0x00, 0x00, 0x00, // count=1
        0x05, 0x05, 0x00, 0x00, 0x00, // key tag + len=5
        b'a', b'b', // 只有 2 字节
    ];
    assert_eq!(decode_value_from_bytes(&buf), None);
}

#[test]
fn bughunt_decode_object_with_null_value() {
    // {"ab": null}
    let buf = [
        0x07u8, 0x01, 0x00, 0x00, 0x00, // count=1
        0x05, 0x02, 0x00, 0x00, 0x00, b'a', b'b', // key="ab"
        0x00, // null value
    ];
    let (val, sz) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(sz, buf.len());
    match val {
        CompactValue::Json(serde_json::Value::Object(obj)) => {
            assert_eq!(obj.len(), 1);
            assert_eq!(obj["ab"], serde_json::Value::Null);
        }
        _ => panic!("应为 JSON Object"),
    }
}

// ========================================================================
// skip_value: 边界
// ========================================================================

#[test]
fn bughunt_skip_empty_returns_none() {
    assert_eq!(skip_value(&[]), None);
}

#[test]
fn bughunt_skip_null() {
    assert_eq!(skip_value(&[0x00u8]), Some(1));
}

#[test]
fn bughunt_skip_bool() {
    assert_eq!(skip_value(&[0x01u8, 0x01]), Some(2));
}

#[test]
fn bughunt_skip_i64() {
    assert_eq!(skip_value(&[0x02u8, 0, 0, 0, 0, 0, 0, 0, 0]), Some(9));
}

#[test]
fn bughunt_skip_string_truncated_returns_none() {
    // len=3 但无数据
    assert_eq!(skip_value(&[0x05u8, 0x03, 0x00, 0x00, 0x00]), None);
}

#[test]
fn bughunt_skip_string_zero_len() {
    assert_eq!(skip_value(&[0x05u8, 0x00, 0x00, 0x00, 0x00]), Some(5));
}

#[test]
fn bughunt_skip_string_valid() {
    let buf = [0x05u8, 0x03, 0x00, 0x00, 0x00, b'a', b'b', b'c'];
    assert_eq!(skip_value(&buf), Some(8));
}

#[test]
fn bughunt_skip_array_empty() {
    assert_eq!(skip_value(&[0x06u8, 0x00, 0x00, 0x00, 0x00]), Some(5));
}

#[test]
fn bughunt_skip_array_with_nulls() {
    // [null, null] → 5 + 1 + 1 = 7
    assert_eq!(
        skip_value(&[0x06u8, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00]),
        Some(7)
    );
}

#[test]
fn bughunt_skip_array_truncated_returns_none() {
    // count=2 但只有 1 个 null
    assert_eq!(skip_value(&[0x06u8, 0x02, 0x00, 0x00, 0x00, 0x00]), None);
}

#[test]
fn bughunt_skip_object_empty() {
    assert_eq!(skip_value(&[0x07u8, 0x00, 0x00, 0x00, 0x00]), Some(5));
}

#[test]
fn bughunt_skip_object_wrong_key_tag_returns_none() {
    let buf = [
        0x07u8, 0x01, 0x00, 0x00, 0x00, // count=1
        0x02, // 错误 key tag
    ];
    assert_eq!(skip_value(&buf), None);
}

#[test]
fn bughunt_skip_unknown_tag_returns_none() {
    assert_eq!(skip_value(&[0x99u8]), None);
    assert_eq!(skip_value(&[0x08u8]), None);
}

// ========================================================================
// encode_value_to_bytes + decode roundtrip 不变量
// ========================================================================

#[test]
fn bughunt_roundtrip_null() {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::Null, &mut buf);
    let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
    assert_eq!(decoded, CompactValue::Null);
    assert_eq!(sz, buf.len());
}

#[test]
fn bughunt_roundtrip_bool() {
    for b in [true, false] {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::Bool(b), &mut buf);
        let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(decoded, CompactValue::Bool(b));
        assert_eq!(sz, buf.len());
    }
}

#[test]
fn bughunt_roundtrip_i64_extremes() {
    for v in [i64::MIN, -1, 0, 1, i64::MAX] {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::I64(v), &mut buf);
        let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(decoded, CompactValue::I64(v));
        assert_eq!(sz, buf.len());
    }
}

#[test]
fn bughunt_roundtrip_u64_extremes() {
    for v in [0u64, 1, u64::MAX] {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::U64(v), &mut buf);
        let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
        assert_eq!(decoded, CompactValue::U64(v));
        assert_eq!(sz, buf.len());
    }
}

#[test]
fn bughunt_roundtrip_f64_specials() {
    for v in [0.0_f64, -0.0, 1.0, -1.0, f64::INFINITY, f64::NEG_INFINITY] {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::F64(v), &mut buf);
        let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
        match decoded {
            CompactValue::F64(d) => {
                assert!(
                    d.to_bits() == v.to_bits(),
                    "f64 roundtrip 失败: {} → {}",
                    v,
                    d
                );
            }
            _ => panic!("应为 F64"),
        }
        assert_eq!(sz, buf.len());
    }
}

#[test]
fn bughunt_roundtrip_f64_nan() {
    let mut buf = Vec::new();
    encode_value_to_bytes(&CompactValue::F64(f64::NAN), &mut buf);
    let (decoded, _) = decode_value_from_bytes(&buf).unwrap();
    match decoded {
        CompactValue::F64(d) => assert!(d.is_nan(), "NaN roundtrip 应保持 NaN"),
        _ => panic!("应为 F64"),
    }
}

#[test]
fn bughunt_roundtrip_string() {
    for s in ["", "a", "hello", "你好世界", "🎉🚀"] {
        let mut buf = Vec::new();
        encode_value_to_bytes(&CompactValue::String(s.to_string()), &mut buf);
        let (decoded, sz) = decode_value_from_bytes(&buf).unwrap();
        // 解码后可能是 SmallStr 或 String
        match decoded {
            CompactValue::SmallStr(ss) => assert_eq!(ss.as_str(), s),
            CompactValue::String(ss) => assert_eq!(ss, s),
            _ => panic!("应为字符串类型"),
        }
        assert_eq!(sz, buf.len());
    }
}
