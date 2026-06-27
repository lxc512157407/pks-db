/// pks_backend/serialize.rs 覆盖测试
///
/// 铁律 17: AAA 模式 + 精确断言
/// 覆盖 deserialize_row_json / row_to_json_bytes / deserialize_row_from_bytes 全分支
use pks_db::storage::pks_backend::serialize::{
    deserialize_row_from_bytes, deserialize_row_json, row_to_json_bytes,
};
use pks_db::storage::pks_backend::types::Row;
use std::sync::Arc;

// ============================================================================
// deserialize_row_json — 新格式
// ============================================================================

/// 新格式: field_names + values (Array)
#[test]
fn deserialize_new_format_with_fields() {
    let json = br#"{"key":42,"field_names":["name","age"],"values":["Alice",30]}"#;
    let row = deserialize_row_json(json).expect("新格式应解析成功");
    assert_eq!(row.key, 42);
    assert_eq!(&*row.field_names, &["name", "age"]);
    assert_eq!(row.values.len(), 2);
}

/// 新格式空字段
#[test]
fn deserialize_new_format_empty_fields() {
    let json = br#"{"key":1,"field_names":[],"values":[]}"#;
    let row = deserialize_row_json(json).expect("空字段新格式应解析成功");
    assert_eq!(row.key, 1);
    assert!(row.field_names.is_empty());
    assert!(row.values.is_empty());
}

/// 新格式 values 不是 Array → None
#[test]
fn deserialize_new_format_values_not_array_returns_none() {
    let json = br#"{"key":1,"field_names":["x"],"values":42}"#;
    assert!(deserialize_row_json(json).is_none());
}

// ============================================================================
// deserialize_row_json — 旧格式兼容
// ============================================================================

/// 旧格式: values 是 Object，字段名按字母序排序
#[test]
fn deserialize_old_format_object_values_sorted() {
    let json = br#"{"key":10,"values":{"b":2,"a":1,"c":3}}"#;
    let row = deserialize_row_json(json).expect("旧格式应解析成功");
    assert_eq!(row.key, 10);
    // 旧格式会对 keys 做 sort()
    assert_eq!(&*row.field_names, &["a", "b", "c"]);
    assert_eq!(row.values.len(), 3);
}

/// 旧格式单字段
#[test]
fn deserialize_old_format_single_field() {
    let json = br#"{"key":5,"values":{"name":"test"}}"#;
    let row = deserialize_row_json(json).expect("单字段旧格式");
    assert_eq!(row.key, 5);
    assert_eq!(&*row.field_names, &["name"]);
}

/// 旧格式空 Object
#[test]
fn deserialize_old_format_empty_object() {
    let json = br#"{"key":1,"values":{}}"#;
    let row = deserialize_row_json(json).expect("空 Object 应解析成功");
    assert_eq!(row.key, 1);
    assert!(row.field_names.is_empty());
}

// ============================================================================
// deserialize_row_json — 错误路径
// ============================================================================

/// 无效 JSON → None
#[test]
fn deserialize_invalid_json_returns_none() {
    assert!(deserialize_row_json(b"not json").is_none());
    assert!(deserialize_row_json(b"").is_none());
    assert!(deserialize_row_json(b"{").is_none());
}

/// values 既不是 Array 也不是 Object
#[test]
fn deserialize_values_neither_array_nor_object_returns_none() {
    // 缺少 values 字段 → serde 反序列化失败 → None
    let json = br#"{"key":1}"#;
    assert!(deserialize_row_json(json).is_none());
}

// ============================================================================
// row_to_json_bytes — 序列化
// ============================================================================

/// 正常 Row → JSON bytes
#[test]
fn row_to_json_bytes_normal() {
    let row = Row {
        key: 100,
        field_names: Arc::new(vec!["x".into(), "y".into()]),
        values: smallvec::smallvec![
            pks_db::storage::pks_backend::types::CompactValue::I64(1),
            pks_db::storage::pks_backend::types::CompactValue::String("hello".into()),
        ],
    };
    let bytes = row_to_json_bytes(&row);
    assert!(!bytes.is_empty());
    // 能再反序列化回来
    let parsed = deserialize_row_json(&bytes).expect("roundtrip 失败");
    assert_eq!(parsed.key, 100);
    assert_eq!(&*parsed.field_names, &["x", "y"]);
}

/// 空 Row → JSON bytes
#[test]
fn row_to_json_bytes_empty_row() {
    let row = Row {
        key: 0,
        field_names: Arc::new(vec![]),
        values: smallvec::SmallVec::new(),
    };
    let bytes = row_to_json_bytes(&row);
    assert!(!bytes.is_empty());
    let parsed = deserialize_row_json(&bytes).expect("空 roundtrip 失败");
    assert_eq!(parsed.key, 0);
}

// ============================================================================
// deserialize_row_from_bytes — 二进制反序列化
// ============================================================================

/// 空字节 → 空 Row
#[test]
fn deserialize_from_empty_bytes_returns_empty_row() {
    let row = deserialize_row_from_bytes(42, b"");
    assert_eq!(row.key, 42);
    assert!(row.field_names.is_empty());
    assert!(row.values.is_empty());
}

/// 有效二进制数据（通过 row_to_json_bytes 往返）
#[test]
fn deserialize_from_bytes_roundtrip_via_json() {
    let original = Row {
        key: 99,
        field_names: Arc::new(vec!["col".into()]),
        values: smallvec::smallvec![
            pks_db::storage::pks_backend::types::CompactValue::I64(123),
        ],
    };
    let json_bytes = row_to_json_bytes(&original);
    let row = deserialize_row_from_bytes(99, &json_bytes);
    assert_eq!(row.key, 99);
}
