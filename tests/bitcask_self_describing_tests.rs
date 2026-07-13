//! bitcask_backend::serialize::types 自描述行编解码集成测试（铁律 16/17/29）。
//!
//! 覆盖 4 个 pub 纯函数（经 #[doc(hidden)] pub 暴露，与 row_codec/fast_scan 同模式）：
//! - `encode_self_describing_payload` / `decode_self_describing_payload`：往返一致性
//! - `match_field_in_self_describing`：原始 payload 字段匹配（op_code 0=Eq）
//! - `project_fields_from_self_describing`：原始 payload 字段投影
//!
//! CompactValue 未实现 PartialEq，断言经 Row::into_hashmap() 转 serde_json::Value 比较。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：空/截断 payload）/ G（错误路径 None）。

use pks_db::storage::bitcask_backend::serialize::types::{
    decode_self_describing_payload, encode_self_describing_payload,
    match_field_in_self_describing, project_fields_from_self_describing,
};
use pks_db::storage::pks_backend::Row;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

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

// ===== encode / decode 往返 =====

/// 单字段行编解码往返一致（shared_fn 匹配）。
#[test]
fn self_describing_roundtrip_preserves_single_field() {
    // Arrange
    let row = row_from(42, &[("name", json!("alice"))]);
    let shared_fn = Arc::new(vec!["name".to_string()]);

    // Act
    let payload = encode_self_describing_payload(&row);
    let decoded = decode_self_describing_payload(42, &payload, &shared_fn).expect("decode 失败");

    // Assert — CompactValue 无 PartialEq，经 into_hashmap 转 Value 比较
    assert_eq!(decoded.key, 42, "key 应往返一致");
    let map = decoded.into_hashmap();
    assert_eq!(map.get("name"), Some(&json!("alice")), "name 往返应保持一致");
}

/// 多字段混合类型（字符串/整数/浮点/null）往返一致。
#[test]
fn self_describing_roundtrip_preserves_mixed_types() {
    // Arrange
    let row = row_from(
        7,
        &[
            ("name", json!("bob")),
            ("age", json!(30)),
            ("score", json!(95.5)),
            ("flag", json!(null)),
        ],
    );
    let shared_fn = Arc::new(vec![
        "name".to_string(),
        "age".to_string(),
        "score".to_string(),
        "flag".to_string(),
    ]);

    // Act
    let payload = encode_self_describing_payload(&row);
    let decoded =
        decode_self_describing_payload(7, &payload, &shared_fn).expect("decode 失败");

    // Assert
    let map = decoded.into_hashmap();
    assert_eq!(map.get("name"), Some(&json!("bob")));
    assert_eq!(map.get("age"), Some(&json!(30)));
    assert_eq!(map.get("score"), Some(&json!(95.5)));
    assert_eq!(map.get("flag"), Some(&Value::Null));
}

/// shared_fn 长度不匹配时回退到内嵌字段名解码。
#[test]
fn self_describing_decode_falls_back_to_embedded_names() {
    // Arrange
    let row = row_from(1, &[("a", json!(1)), ("b", json!(2))]);
    let payload = encode_self_describing_payload(&row);
    // 故意用长度不匹配的 shared_fn（触发内嵌字段名分支）
    let wrong_shared = Arc::new(vec!["x".to_string()]);

    // Act
    let decoded =
        decode_self_describing_payload(1, &payload, &wrong_shared).expect("decode 失败");

    // Assert — 字段名从 payload 内嵌恢复
    let map = decoded.into_hashmap();
    assert_eq!(map.get("a"), Some(&json!(1)), "应从内嵌字段名恢复 a");
    assert_eq!(map.get("b"), Some(&json!(2)), "应从内嵌字段名恢复 b");
}

// ===== decode 错误路径 =====

/// 空数据返回 None。
#[test]
fn self_describing_decode_empty_returns_none() {
    // Arrange
    let shared_fn = Arc::new(vec!["a".to_string()]);

    // Act
    let result = decode_self_describing_payload(0, &[], &shared_fn);

    // Assert
    assert!(result.is_none(), "空 data（<4B）应返回 None");
}

/// 不足 4 字节返回 None。
#[test]
fn self_describing_decode_short_header_returns_none() {
    // Arrange — 仅 3 字节，无法读 u32 num_fields
    let short = [0u8, 1, 2];
    let shared_fn = Arc::new(vec!["a".to_string()]);

    // Act
    let result = decode_self_describing_payload(0, &short, &shared_fn);

    // Assert
    assert!(result.is_none(), "header < 4B 应返回 None");
}

/// 截断的 payload（声明字段但数据不足）返回 None。
#[test]
fn self_describing_decode_truncated_payload_returns_none() {
    // Arrange — 声明 1 个字段但 name_len 后无数据
    let mut truncated = vec![];
    truncated.extend_from_slice(&1u32.to_le_bytes()); // num_fields = 1
    truncated.extend_from_slice(&10u16.to_le_bytes()); // name_len = 10，但无 name 字节
    let shared_fn = Arc::new(vec!["a".to_string()]);

    // Act
    let result = decode_self_describing_payload(0, &truncated, &shared_fn);

    // Assert
    assert!(result.is_none(), "截断 payload 应返回 None");
}

// ===== match_field_in_self_describing =====

/// 匹配字段且 op_code=0(Eq) 命中。
#[test]
fn match_field_eq_returns_true_on_hit() {
    // Arrange
    let row = row_from(1, &[("age", json!(30)), ("name", json!("alice"))]);
    let payload = encode_self_describing_payload(&row);
    let filter_cv = pks_db::storage::pks_backend::CompactValue::I64(30);

    // Act
    let matched = match_field_in_self_describing(&payload, "age", &filter_cv, 0);

    // Assert
    assert!(matched, "age=30 与 filter 30 的 Eq 应匹配");
}

/// 字段不存在时返回 false。
#[test]
fn match_field_returns_false_for_missing_field() {
    // Arrange
    let row = row_from(1, &[("age", json!(30))]);
    let payload = encode_self_describing_payload(&row);
    let filter_cv = pks_db::storage::pks_backend::CompactValue::I64(30);

    // Act
    let matched = match_field_in_self_describing(&payload, "missing", &filter_cv, 0);

    // Assert
    assert!(!matched, "字段不存在应返回 false");
}

/// 过短 data（<4B）返回 false。
#[test]
fn match_field_returns_false_for_short_data() {
    // Arrange
    let filter_cv = pks_db::storage::pks_backend::CompactValue::I64(1);

    // Act
    let matched = match_field_in_self_describing(&[0u8, 1, 2], "f", &filter_cv, 0);

    // Assert
    assert!(!matched, "过短 data 应返回 false");
}

// ===== project_fields_from_self_describing =====

/// 投影单字段返回仅该字段。
#[test]
fn project_fields_returns_single_projected_field() {
    // Arrange
    let row = row_from(
        9,
        &[("a", json!(1)), ("b", json!(2)), ("c", json!(3))],
    );
    let payload = encode_self_describing_payload(&row);
    let projected_fn = Arc::new(vec!["b".to_string()]);

    // Act
    let decoded = project_fields_from_self_describing(9, &payload, &[1], &projected_fn)
        .expect("project 失败");

    // Assert
    let map = decoded.into_hashmap();
    assert_eq!(map.len(), 1, "应仅投影 1 个字段");
    assert_eq!(map.get("b"), Some(&json!(2)));
}

/// 投影多字段跳过未请求的字段。
#[test]
fn project_fields_multiple_skips_unrequested() {
    // Arrange
    let row = row_from(
        9,
        &[("a", json!(1)), ("b", json!(2)), ("c", json!(3))],
    );
    let payload = encode_self_describing_payload(&row);
    let projected_fn = Arc::new(vec!["a".to_string(), "c".to_string()]);

    // Act — 投影索引 0 和 2（a, c），跳过 b
    let decoded = project_fields_from_self_describing(9, &payload, &[0, 2], &projected_fn)
        .expect("project 失败");

    // Assert
    let map = decoded.into_hashmap();
    assert_eq!(map.len(), 2, "应投影 2 个字段");
    assert_eq!(map.get("a"), Some(&json!(1)));
    assert_eq!(map.get("c"), Some(&json!(3)));
}

/// 过短 data 返回 None。
#[test]
fn project_fields_short_data_returns_none() {
    // Arrange
    let projected_fn = Arc::new(vec!["a".to_string()]);

    // Act
    let result = project_fields_from_self_describing(0, &[0u8, 1, 2], &[0], &projected_fn);

    // Assert
    assert!(result.is_none(), "过短 data 应返回 None");
}
