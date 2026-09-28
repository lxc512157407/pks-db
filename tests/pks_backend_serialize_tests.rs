#![allow(clippy::cognitive_complexity)]
//! pks_backend/serialize.rs 专项覆盖测试（第十九轮）
//!
//! 目标：覆盖 deserialize_row_json（新旧格式 + 不匹配 + 无效 JSON）、
//! row_to_json_bytes（round-trip + 多类型 + 空值）、
//! deserialize_row_from_bytes（正常 Array + 非 Array + 无效数据）。

use std::sync::Arc;

use pks_db::storage::binary_codec::encode_value_to_bytes;
use pks_db::storage::pks_backend::serialize::{
    deserialize_row_from_bytes, deserialize_row_json, row_to_json_bytes,
};
use pks_db::storage::pks_backend::{CompactValue, Row};
use serde_json::Value;

// ── deserialize_row_json ────────────────────────────────────────────────

/// 验证新格式 JSON 反序列化（field_names + values 数组）
#[test]
fn deserialize_row_json_new_format() {
    let json = br#"{"key":42,"field_names":["age","name"],"values":[30,"Alice"]}"#;
    let row = deserialize_row_json(json).expect("新格式应解析成功");
    assert_eq!(row.key, 42);
    assert_eq!(&*row.field_names, &["age".to_string(), "name".to_string()]);
    assert_eq!(row.values.len(), 2);
    // 验证值类型
    match &row.values[0] {
        CompactValue::I64(v) => assert_eq!(*v, 30),
        other => panic!("第一个值应为 I64(30)，实际: {:?}", other),
    }
    match &row.values[1] {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "Alice"),
        CompactValue::String(s) => assert_eq!(s.as_str(), "Alice"),
        other => panic!("第二个值应为字符串 Alice，实际: {:?}", other),
    }
}

/// 验证旧格式 JSON 反序列化（values 为 Object）
#[test]
fn deserialize_row_json_old_format() {
    let json = br#"{"key":7,"values":{"active":true,"score":1.5}}"#;
    let row = deserialize_row_json(json).expect("旧格式应解析成功");
    assert_eq!(row.key, 7);
    // 旧格式按字段名字母序排序："active" < "score"
    assert_eq!(
        &*row.field_names,
        &["active".to_string(), "score".to_string()]
    );
    assert_eq!(row.values.len(), 2);
}

/// 验证旧格式字段排序（H95 修复：按字母序而非 Map 迭代序）
#[test]
fn deserialize_row_json_old_format_sorts_fields() {
    // 故意用反字母序的键名
    let json = br#"{"key":1,"values":{"zebra":"z","alpha":"a","mango":"m"}}"#;
    let row = deserialize_row_json(json).expect("旧格式应解析成功");
    // 应按字母序：alpha < mango < zebra
    assert_eq!(
        &*row.field_names,
        &[
            "alpha".to_string(),
            "mango".to_string(),
            "zebra".to_string()
        ],
        "旧格式字段应按字母序排序"
    );
}

/// 验证 field_names=Some + values=Object 的不匹配格式返回 None
#[test]
fn deserialize_row_json_mismatched_field_names_with_object() {
    let json = br#"{"key":1,"field_names":["a"],"values":{"a":1}}"#;
    assert!(
        deserialize_row_json(json).is_none(),
        "field_names+Object 不匹配应返回 None"
    );
}

/// 验证 field_names=None + values=Array 的不匹配格式返回 None
#[test]
fn deserialize_row_json_mismatched_none_with_array() {
    let json = br#"{"key":1,"values":[1,2,3]}"#;
    assert!(
        deserialize_row_json(json).is_none(),
        "None+Array 不匹配应返回 None"
    );
}

/// 验证无效 JSON 返回 None
#[test]
fn deserialize_row_json_invalid_json() {
    assert!(
        deserialize_row_json(b"not json at all").is_none(),
        "无效 JSON 应返回 None"
    );
    assert!(
        deserialize_row_json(b"{}").is_none(),
        "缺少 key 字段应返回 None"
    );
    assert!(deserialize_row_json(b"").is_none(), "空输入应返回 None");
}

/// 验证旧格式空 Object 产生空 field_names
#[test]
fn deserialize_row_json_old_format_empty_object() {
    let json = br#"{"key":99,"values":{}}"#;
    let row = deserialize_row_json(json).expect("空 Object 旧格式应解析成功");
    assert_eq!(row.key, 99);
    assert!(row.field_names.is_empty(), "空 Object 应产生空 field_names");
    assert!(row.values.is_empty());
}

/// 验证新格式空 values 数组
#[test]
fn deserialize_row_json_new_format_empty_values() {
    let json = br#"{"key":5,"field_names":[],"values":[]}"#;
    let row = deserialize_row_json(json).expect("空数组新格式应解析成功");
    assert_eq!(row.key, 5);
    assert!(row.field_names.is_empty());
    assert!(row.values.is_empty());
}

/// 验证各种 CompactValue 类型的新格式解析
#[test]
fn deserialize_row_json_various_value_types() {
    let json = br#"{"key":1,"field_names":["n","b","f","s"],"values":[null,true,1.5,"hi"]}"#;
    let row = deserialize_row_json(json).expect("多类型应解析成功");
    assert!(matches!(row.values[0], CompactValue::Null));
    assert!(matches!(row.values[1], CompactValue::Bool(true)));
    assert!(matches!(row.values[2], CompactValue::F64(_)));
    if let CompactValue::F64(f) = row.values[2] {
        assert!((f - 1.5).abs() < f64::EPSILON);
    }
}

// ── row_to_json_bytes ───────────────────────────────────────────────────

/// 验证 Row → JSON 字节 round-trip（序列化后可反序列化还原）
#[test]
fn row_to_json_bytes_roundtrip() {
    let row = Row {
        key: 100,
        field_names: Arc::new(vec!["x".to_string(), "y".to_string()]),
        values: smallvec::smallvec![CompactValue::I64(10), CompactValue::I64(20)],
     system_values: std::collections::HashMap::new()};
    let bytes = row_to_json_bytes(&row);
    assert!(!bytes.is_empty(), "序列化结果不应为空");

    // 反序列化验证
    let decoded = deserialize_row_json(&bytes).expect("round-trip 反序列化应成功");
    assert_eq!(decoded.key, 100);
    assert_eq!(&*decoded.field_names, &*row.field_names);
    assert_eq!(decoded.values.len(), 2);
}

/// 验证 row_to_json_bytes 保留各种值类型
#[test]
fn row_to_json_bytes_preserves_types() {
    let row = Row {
        key: 1,
        field_names: Arc::new(vec!["a".to_string(), "b".to_string(), "c".to_string()]),
        values: smallvec::smallvec![
            CompactValue::Bool(false),
            CompactValue::Null,
            CompactValue::I64(-42),
        ],
     system_values: std::collections::HashMap::new()};
    let bytes = row_to_json_bytes(&row);
    let decoded = deserialize_row_json(&bytes).expect("类型保留 round-trip 应成功");
    assert!(matches!(decoded.values[0], CompactValue::Bool(false)));
    assert!(matches!(decoded.values[1], CompactValue::Null));
    assert!(matches!(decoded.values[2], CompactValue::I64(-42)));
}

/// 验证 row_to_json_bytes 处理空 values
#[test]
fn row_to_json_bytes_empty_values() {
    let row = Row {
        key: 0,
        field_names: Arc::new(Vec::new()),
        values: smallvec::smallvec![],
     system_values: std::collections::HashMap::new()};
    let bytes = row_to_json_bytes(&row);
    assert!(!bytes.is_empty(), "即使空 values 也应产生 JSON 输出");
    let decoded = deserialize_row_json(&bytes).expect("空 values round-trip 应成功");
    assert_eq!(decoded.key, 0);
    assert!(decoded.values.is_empty());
}

/// 验证 row_to_json_bytes 输出是新格式（包含 field_names）
#[test]
fn row_to_json_bytes_produces_new_format() {
    let row = Row {
        key: 1,
        field_names: Arc::new(vec!["col".to_string()]),
        values: smallvec::smallvec![CompactValue::I64(42)],
     system_values: std::collections::HashMap::new()};
    let bytes = row_to_json_bytes(&row);
    let json_str = std::str::from_utf8(&bytes).expect("JSON 应为合法 UTF-8");
    assert!(
        json_str.contains("\"field_names\""),
        "新格式应包含 field_names"
    );
    assert!(json_str.contains("\"values\""), "新格式应包含 values 数组");
    assert!(json_str.contains("\"key\":1"), "应包含 key 字段");
}

// ── deserialize_row_from_bytes ──────────────────────────────────────────

/// 验证二进制反序列化正常路径（编码 Array → 解码）
#[test]
fn deserialize_row_from_bytes_valid_array() {
    // 构造一个 CompactValue::Json(Value::Array) 的二进制编码
    let arr = Value::Array(vec![Value::Number(1.into()), Value::Number(2.into())]);
    let cv = CompactValue::Json(arr);
    let mut buf = Vec::new();
    encode_value_to_bytes(&cv, &mut buf);
    assert!(!buf.is_empty(), "编码应产生非空字节");

    let row = deserialize_row_from_bytes(55, &buf);
    assert_eq!(row.key, 55, "key 应正确传递");
    assert_eq!(row.values.len(), 2, "应解码出 2 个值");
    // 验证解码的值
    match &row.values[0] {
        CompactValue::I64(v) => assert_eq!(*v, 1),
        other => panic!("第一个值应为 I64(1)，实际: {:?}", other),
    }
}

/// 验证二进制反序列化无效数据产生空 values
#[test]
fn deserialize_row_from_bytes_invalid_data() {
    let garbage = [0xFF, 0xEE, 0xDD];
    let row = deserialize_row_from_bytes(1, &garbage);
    assert_eq!(row.key, 1, "key 应正确传递");
    assert!(row.values.is_empty(), "无效数据应产生空 values");
}

/// 验证二进制反序列化解码成功但非 Array 时产生空 values
#[test]
fn deserialize_row_from_bytes_non_array() {
    // 编码一个非 Array 的 CompactValue（如 I64）
    let cv = CompactValue::I64(42);
    let mut buf = Vec::new();
    encode_value_to_bytes(&cv, &mut buf);

    let row = deserialize_row_from_bytes(7, &buf);
    assert_eq!(row.key, 7);
    assert!(row.values.is_empty(), "非 Array 解码应产生空 values");
}

/// 验证 deserialize_row_from_bytes 的 field_names 始终为空
#[test]
fn deserialize_row_from_bytes_empty_field_names() {
    let arr = Value::Array(vec![Value::String("test".into())]);
    let cv = CompactValue::Json(arr);
    let mut buf = Vec::new();
    encode_value_to_bytes(&cv, &mut buf);

    let row = deserialize_row_from_bytes(3, &buf);
    assert!(
        row.field_names.is_empty(),
        "二进制反序列化的 field_names 应始终为空"
    );
}

/// 验证 deserialize_row_from_bytes 空数据产生空 values
#[test]
fn deserialize_row_from_bytes_empty_data() {
    let row = deserialize_row_from_bytes(0, &[]);
    assert_eq!(row.key, 0);
    assert!(row.values.is_empty(), "空数据应产生空 values");
}

// ── 综合场景 ────────────────────────────────────────────────────────────

/// 验证 row_to_json_bytes → deserialize_row_json 的完整 round-trip 含多种类型
#[test]
fn full_roundtrip_with_mixed_types() {
    let row = Row {
        key: 999,
        field_names: Arc::new(vec![
            "name".to_string(),
            "age".to_string(),
            "score".to_string(),
            "active".to_string(),
        ]),
        values: smallvec::smallvec![
            CompactValue::String("Bob".to_string()),
            CompactValue::I64(25),
            CompactValue::F64(95.5),
            CompactValue::Bool(true),
        ],
     system_values: std::collections::HashMap::new()};
    let bytes = row_to_json_bytes(&row);
    let decoded = deserialize_row_json(&bytes).expect("混合类型 round-trip 应成功");

    assert_eq!(decoded.key, 999);
    assert_eq!(decoded.values.len(), 4);
    // 验证每个值
    match &decoded.values[0] {
        CompactValue::SmallStr(s) => assert_eq!(s.as_str(), "Bob"),
        CompactValue::String(s) => assert_eq!(s.as_str(), "Bob"),
        other => panic!("name 应为字符串，实际: {:?}", other),
    }
    assert!(matches!(decoded.values[1], CompactValue::I64(25)));
    if let CompactValue::F64(f) = decoded.values[2] {
        assert!((f - 95.5).abs() < f64::EPSILON);
    }
    assert!(matches!(decoded.values[3], CompactValue::Bool(true)));
}
