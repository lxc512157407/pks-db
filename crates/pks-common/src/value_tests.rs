use super::{CompactValue, Row, SmallStr};
use serde_json::Value;
use serde_json::json;
use smallvec::smallvec;
use std::sync::Arc;

// ==================== SmallStr 测试 ====================

#[test]
fn test_smallstr_new_normal() {
    let s = SmallStr::new("hello").unwrap();
    assert_eq!(s.as_str(), "hello");
    assert_eq!(s.as_bytes(), b"hello");
    assert_eq!(s.len, 5);
}

#[test]
fn test_smallstr_new_empty() {
    let s = SmallStr::new("").unwrap();
    assert_eq!(s.as_str(), "");
    assert_eq!(s.len, 0);
}

#[test]
fn test_smallstr_new_max_length() {
    let long = "a".repeat(22);
    let s = SmallStr::new(&long).unwrap();
    assert_eq!(s.as_str(), long);
}

#[test]
fn test_smallstr_new_too_long() {
    let long = "a".repeat(23);
    assert!(SmallStr::new(&long).is_none());
}

#[test]
fn test_smallstr_from_bytes_valid() {
    let s = SmallStr::from_bytes(b"world").unwrap();
    assert_eq!(s.as_str(), "world");
}

#[test]
fn test_smallstr_from_bytes_invalid_utf8() {
    assert!(SmallStr::from_bytes(&[0xFF, 0xFE]).is_none());
}

#[test]
fn test_smallstr_from_bytes_too_long() {
    let bytes = vec![b'a'; 23];
    assert!(SmallStr::from_bytes(&bytes).is_none());
}

#[test]
fn test_smallstr_equality() {
    let s1 = SmallStr::new("test").unwrap();
    let s2 = SmallStr::new("test").unwrap();
    let s3 = SmallStr::new("other").unwrap();
    assert_eq!(s1, s2);
    assert_ne!(s1, s3);
}

#[test]
fn test_smallstr_display() {
    let s = SmallStr::new("display").unwrap();
    assert_eq!(format!("{}", s), "display");
}

#[test]
fn test_smallstr_clone() {
    let s1 = SmallStr::new("clone").unwrap();
    let s2 = s1.clone();
    assert_eq!(s1, s2);
}

// ==================== CompactValue 测试 ====================

#[test]
fn test_compact_value_null() {
    let v = CompactValue::Null;
    assert!(v.is_null());
    assert!(v.as_f64().is_none());
    assert!(v.as_str().is_none());
    assert!(v.as_i64().is_none());
    assert!(v.as_bool().is_none());
}

#[test]
fn test_compact_value_bool() {
    let v = CompactValue::Bool(true);
    assert!(!v.is_null());
    assert_eq!(v.as_bool(), Some(true));
    assert!(v.as_f64().is_none());
}

#[test]
fn test_compact_value_i64() {
    let v = CompactValue::I64(-42);
    assert_eq!(v.as_i64(), Some(-42));
    assert_eq!(v.as_f64(), Some(-42.0));
    assert!(v.as_bool().is_none());
}

#[test]
fn test_compact_value_u64() {
    let v = CompactValue::U64(100);
    assert_eq!(v.as_i64(), Some(100));
    assert_eq!(v.as_f64(), Some(100.0));
}

#[test]
fn test_compact_value_f64() {
    let v = CompactValue::F64(2.5);
    assert_eq!(v.as_f64(), Some(2.5));
    assert!(v.as_i64().is_none());
}

#[test]
fn test_compact_value_smallstr() {
    let s = SmallStr::new("test").unwrap();
    let v = CompactValue::SmallStr(s);
    assert_eq!(v.as_str(), Some("test"));
    assert!(v.as_f64().is_none());
}

#[test]
fn test_compact_value_string() {
    let v = CompactValue::String("long string".to_string());
    assert_eq!(v.as_str(), Some("long string"));
}

#[test]
fn test_compact_value_to_json() {
    assert_eq!(CompactValue::Null.to_json_value(), Value::Null);
    assert_eq!(CompactValue::Bool(true).to_json_value(), Value::Bool(true));
    assert_eq!(CompactValue::I64(42).to_json_value(), json!(42));
    assert_eq!(CompactValue::U64(42).to_json_value(), json!(42));
}

#[test]
fn test_compact_value_from_json() {
    assert!(CompactValue::from_json_value(Value::Null).is_null());
    assert_eq!(
        CompactValue::from_json_value(json!(true)).as_bool(),
        Some(true)
    );
    assert_eq!(CompactValue::from_json_value(json!(42)).as_i64(), Some(42));
    assert_eq!(
        CompactValue::from_json_value(json!("hello")).as_str(),
        Some("hello")
    );
}

#[test]
fn test_compact_value_eq_json() {
    assert!(CompactValue::Null.eq_json(&Value::Null));
    assert!(CompactValue::I64(42).eq_json(&json!(42)));
    assert!(CompactValue::Bool(true).eq_json(&json!(true)));
    assert!(!CompactValue::I64(42).eq_json(&json!(43)));
}

// ==================== Row 测试 ====================

#[test]
fn test_row_creation() {
    let fields = Arc::new(vec!["name".to_string(), "age".to_string()]);
    let values = smallvec![
        CompactValue::String("Alice".to_string()),
        CompactValue::I64(30),
    ];
    let row = Row {
        key: 1,
        field_names: fields,
        values,
        system_values: std::collections::HashMap::new(),
    };
    assert_eq!(row.key, 1);
    assert_eq!(row.values.len(), 2);
}

#[test]
fn test_row_shared_field_names() {
    let fields = Arc::new(vec!["col1".to_string()]);
    let row1 = Row {
        key: 1,
        field_names: fields.clone(),
        values: smallvec![CompactValue::I64(1)],
     system_values: std::collections::HashMap::new()};
    let row2 = Row {
        key: 2,
        field_names: fields.clone(),
        values: smallvec![CompactValue::I64(2)],
     system_values: std::collections::HashMap::new()};
    assert!(Arc::ptr_eq(&row1.field_names, &row2.field_names));
}
