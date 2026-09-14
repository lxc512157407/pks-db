//! bitcask_backend::serialize::field_match 原始字节字段匹配集成测试（铁律 16/17/29）。
//!
//! 覆盖 3 个 pub 函数（经 #[doc(hidden)] pub 暴露）：
//! - `raw_field_matches_binary_opt`：三分支调度（FORMAT_V2 / FORMAT_BINCODE / JSON 回退）
//! - `raw_field_matches_binary`：兼容包装（None → false）
//! - `raw_field_matches_json`：经 opt 的 else 分支间接覆盖
//!
//! 测试字节由 `row_codec::serialize_row`（V2 格式）/ `serialize_row_safe(false)`（BINCODE
//! 自描述格式）生成，手工 JSON 字节覆盖回退分支。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：空字节/未知字段/null 位）/ G（None 路径）。

use pks_db::entity::FieldType;
use pks_db::protocol::FilterOp;
use pks_db::storage::bitcask_backend::serialize::field_match::{
    raw_field_matches_binary, raw_field_matches_binary_opt,
};
use pks_db::storage::bitcask_backend::serialize::row_codec::{serialize_row, serialize_row_safe};
use pks_db::storage::pks_backend::{CompactValue, Row};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 由 (字段名, JSON 值) 对构造 Row。
fn row_from(key: i64, pairs: &[(&str, Value)]) -> Row {
    let mut map = HashMap::new();
    let mut names = Vec::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
        names.push((*k).to_string());
    }
    Row::from_hashmap(key, map, &names)
}

/// 与 row 字段顺序一致的 shared_fn。
fn shared_of(pairs: &[(&str, Value)]) -> Vec<String> {
    pairs.iter().map(|(k, _)| k.to_string()).collect()
}

/// 与 shared_of 同序的字段类型表（V3 无 tag 跳转依赖）。
/// 测试数据的运行时类型映射：i64/u64→I64/I64、f64→F64、bool→Bool、其余→String。
fn types_of(pairs: &[(&str, Value)]) -> Vec<FieldType> {
    use FieldType as FT;
    pairs
        .iter()
        .map(|(_, v)| match v {
            Value::Number(n) if n.is_i64() || n.is_u64() => FT::I64,
            Value::Number(n) if n.is_f64() => FT::F64,
            Value::Bool(_) => FT::Bool,
            _ => FT::String,
        })
        .collect()
}

// ===== FORMAT_V2 分支 =====

/// V2 格式等值匹配命中。
#[test]
fn v2_format_eq_match_hit() {
    // Arrange
    let row = row_from(1, &[("age", json!(30)), ("name", json!("alice"))]);
    let bytes = serialize_row(&row, "t"); // schema_available=true → V2 格式
    let cv = CompactValue::I64(30);
    let op = FilterOp::Eq(json!(30));
    let shared = shared_of(&[("age", json!(30)), ("name", json!("alice"))]);
    let ftypes = types_of(&[("age", json!(30)), ("name", json!("alice"))]);

    // Act
    let matched = raw_field_matches_binary(&bytes, "age", &cv, &op, &shared, &ftypes);

    // Assert
    assert!(matched, "V2 格式 age=30 与 filter 30 应匹配");
}

/// V2 格式等值不匹配。
#[test]
fn v2_format_eq_match_miss() {
    // Arrange
    let row = row_from(1, &[("age", json!(30))]);
    let bytes = serialize_row(&row, "t");
    let cv = CompactValue::I64(999);
    let op = FilterOp::Eq(json!(999));
    let shared = shared_of(&[("age", json!(30))]);
    let ftypes = types_of(&[("age", json!(30))]);

    // Act
    let matched = raw_field_matches_binary(&bytes, "age", &cv, &op, &shared, &ftypes);

    // Assert
    assert!(!matched, "V2 格式 age=30 vs filter 999 应不匹配");
}

// ===== FORMAT_BINCODE 分支 =====

/// BINCODE 自描述格式等值匹配命中（经 match_field_in_self_describing）。
#[test]
fn bincode_format_eq_match_hit() {
    // Arrange
    let row = row_from(1, &[("age", json!(30)), ("name", json!("alice"))]);
    let bytes = serialize_row_safe(&row, false); // 强制自描述格式
    assert_eq!(
        bytes[0],
        pks_db::storage::bitcask::format::FORMAT_BINCODE,
        "应生成 BINCODE 格式"
    );
    let cv = CompactValue::I64(30);
    let op = FilterOp::Eq(json!(30));
    let shared = shared_of(&[("age", json!(30)), ("name", json!("alice"))]);
    let ftypes = types_of(&[("age", json!(30)), ("name", json!("alice"))]);

    // Act
    let matched = raw_field_matches_binary(&bytes, "age", &cv, &op, &shared, &ftypes);

    // Assert
    assert!(matched, "BINCODE 格式 age=30 与 filter 30 应匹配");
}

// ===== JSON 回退分支 =====

/// JSON 字节走回退分支匹配命中。
#[test]
fn json_fallback_eq_match_hit() {
    // Arrange — bytes[0]='{'=0x7B，非 FORMAT_V2(0x02)/FORMAT_BINCODE(0x01)，走 JSON 回退
    let bytes = br#"{"age":30,"key":1}"#;
    let cv = CompactValue::I64(30);
    let op = FilterOp::Eq(json!(30));
    let shared = vec!["age".to_string()];
    let ftypes: Vec<FieldType> = vec![];

    // Act
    let matched = raw_field_matches_binary(bytes, "age", &cv, &op, &shared, &ftypes);

    // Assert
    assert!(matched, "JSON 字节 age=30 与 filter 30 应经回退分支匹配");
}

// ===== 边界 / 错误路径 =====

/// 空字节返回 Some(false)（明确不匹配）。
#[test]
fn opt_empty_bytes_returns_some_false() {
    // Arrange
    let cv = CompactValue::I64(1);
    let op = FilterOp::Eq(json!(1));
    let shared = vec!["a".to_string()];
    let ftypes: Vec<FieldType> = vec![];

    // Act
    let result = raw_field_matches_binary_opt(&[], "a", &cv, &op, &shared, &ftypes);

    // Assert
    assert_eq!(result, Some(false), "空字节应返回 Some(false)");
}

/// V2 格式中字段不在 shared_fn 返回 Some(false)。
#[test]
fn opt_v2_unknown_field_returns_some_false() {
    // Arrange
    let row = row_from(1, &[("age", json!(30))]);
    let bytes = serialize_row(&row, "t");
    let cv = CompactValue::I64(30);
    let op = FilterOp::Eq(json!(30));
    let shared = vec!["age".to_string()];
    let ftypes: Vec<FieldType> = vec![]; // 不含 "unknown"

    // Act
    let result = raw_field_matches_binary_opt(&bytes, "unknown", &cv, &op, &shared, &ftypes);

    // Assert
    assert_eq!(result, Some(false), "字段不在 shared_fn 应返回 Some(false)");
}

/// V2 格式不支持的算子（Like）返回 None（调用方应回退到反序列化匹配）。
#[test]
fn opt_v2_unsupported_op_returns_none() {
    // Arrange
    let row = row_from(1, &[("name", json!("alice"))]);
    let bytes = serialize_row(&row, "t");
    let cv = CompactValue::I64(0);
    let op = FilterOp::Like("ali".into()); // Like 不在 V2 的 op_code 映射
    let shared = vec!["name".to_string()];
    let ftypes: Vec<FieldType> = vec![];

    // Act
    let result = raw_field_matches_binary_opt(&bytes, "name", &cv, &op, &shared, &ftypes);

    // Assert
    assert_eq!(
        result, None,
        "Like 算子 V2 分支应返回 None（不支持二进制匹配）"
    );
}

/// V2 格式 null 字段 + IsNull(true) 返回 Some(true)。
#[test]
fn opt_v2_null_field_isnull_true_returns_some_true() {
    // Arrange — nick 为 null，bitmap 对应位为 0
    let row = row_from(1, &[("age", json!(30)), ("nick", json!(null))]);
    let bytes = serialize_row(&row, "t");
    let cv = CompactValue::I64(0);
    let op = FilterOp::IsNull(true);
    let shared = vec!["age".to_string(), "nick".to_string()];
    let ftypes: Vec<FieldType> = vec![];

    // Act
    let result = raw_field_matches_binary_opt(&bytes, "nick", &cv, &op, &shared, &ftypes);

    // Assert — bitmap 位为 0 时特判 IsNull(true)
    assert_eq!(
        result,
        Some(true),
        "null 字段 + IsNull(true) 应返回 Some(true)"
    );
}

/// V2 格式 null 字段 + Eq 返回 Some(false)（非 IsNull 算子遇 null 位）。
#[test]
fn opt_v2_null_field_eq_returns_some_false() {
    // Arrange
    let row = row_from(1, &[("age", json!(30)), ("nick", json!(null))]);
    let bytes = serialize_row(&row, "t");
    let cv = CompactValue::I64(0);
    let op = FilterOp::Eq(json!(0));
    let shared = vec!["age".to_string(), "nick".to_string()];
    let ftypes: Vec<FieldType> = vec![];

    // Act
    let result = raw_field_matches_binary_opt(&bytes, "nick", &cv, &op, &shared, &ftypes);

    // Assert — bitmap 位 0 且非 IsNull(true) → Some(false)
    assert_eq!(result, Some(false), "null 字段 + Eq 应返回 Some(false)");
}
