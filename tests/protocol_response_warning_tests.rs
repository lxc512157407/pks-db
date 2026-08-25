//! protocol/response_warning.rs 覆盖率驱动测试
//!
//! 对标源文件：src/protocol/response_warning.rs（DsqpWarning）。
//! 覆盖目标：100%（2 个构造函数 + serde skip_serializing_if + 结构体序列化）。
//!
//! 关键点：
//! - ambiguous_field / result_truncated 两个构造函数全覆盖。
//! - fields 字段 #[serde(skip_serializing_if = "Option::is_none")]：
//!   有值时序列化包含 fields，None 时序列化不含 fields 字段（精确验证）。
//! - roundtrip 一致性（proptest 不变量）。

use pks_db::protocol::response_warning::DsqpWarning;
use proptest::prelude::*;

// ====================================================================
// ambiguous_field 构造函数
// ====================================================================

/// ambiguous_field：code/message/fields 全字段精确断言。
#[test]
fn ambiguous_field_populates_all_fields() {
    // Arrange
    let tables = ["users", "orders"];

    // Act
    let w = DsqpWarning::ambiguous_field("name", &tables);

    // Assert
    assert_eq!(w.code, "AMBIGUOUS_FIELD");
    assert_eq!(w.message, "field 'name' exists in multiple tables; all returned");
    let fields = w.fields.expect("fields 应为 Some");
    assert_eq!(fields, vec!["users.name", "orders.name"]);
}

/// ambiguous_field：单表也合法（fields 长度 1）。
#[test]
fn ambiguous_field_single_table_yields_one_field() {
    // Arrange
    let tables = ["t1"];

    // Act
    let w = DsqpWarning::ambiguous_field("col", &tables);

    // Assert
    let fields = w.fields.as_ref().expect("fields 应为 Some");
    assert_eq!(fields.len(), 1);
    assert_eq!(fields[0], "t1.col");
}

/// ambiguous_field：空 tables 切片产出空 fields Vec（但仍为 Some）。
#[test]
fn ambiguous_field_empty_tables_yields_empty_fields() {
    // Arrange
    let tables: [&str; 0] = [];

    // Act
    let w = DsqpWarning::ambiguous_field("f", &tables);

    // Assert
    let fields = w.fields.as_ref().expect("空表仍应为 Some(Vec)");
    assert_eq!(fields.len(), 0);
}

// ====================================================================
// result_truncated 构造函数
// ====================================================================

/// result_truncated：code/message 精确，fields 必为 None。
#[test]
fn result_truncated_sets_code_and_message_fields_none() {
    // Arrange — limit=100
    // Act
    let w = DsqpWarning::result_truncated(100);

    // Assert
    assert_eq!(w.code, "RESULT_TRUNCATED");
    assert_eq!(w.message, "result truncated to 100 rows due to limit");
    assert!(w.fields.is_none(), "result_truncated 的 fields 必须为 None");
}

/// result_truncated：limit=0 边界。
#[test]
fn result_truncated_zero_limit_preserved() {
    // Act
    let w = DsqpWarning::result_truncated(0);

    // Assert
    assert_eq!(w.message, "result truncated to 0 rows due to limit");
    assert!(w.fields.is_none());
}

// ====================================================================
// serde — skip_serializing_if 验证
// ====================================================================

/// fields=Some 时 JSON 包含 fields 数组。
#[test]
fn serde_with_fields_serializes_array() {
    // Arrange
    let w = DsqpWarning::ambiguous_field("x", &["a", "b"]);

    // Act
    let s = serde_json::to_string(&w).expect("序列化失败");
    let v: serde_json::Value = serde_json::from_str(&s).expect("解析失败");

    // Assert — fields 存在且是数组
    assert!(v.get("fields").is_some(), "fields=Some 时应序列化该字段");
    assert_eq!(v["fields"], serde_json::json!(["a.x", "b.x"]));
    assert_eq!(v["code"], "AMBIGUOUS_FIELD");
}

/// fields=None 时 JSON 不包含 fields 键（skip_serializing_if 生效）。
#[test]
fn serde_without_fields_omits_key() {
    // Arrange
    let w = DsqpWarning::result_truncated(5);

    // Act
    let s = serde_json::to_string(&w).expect("序列化失败");
    let v: serde_json::Value = serde_json::from_str(&s).expect("解析失败");

    // Assert — fields 键不存在
    assert!(
        v.get("fields").is_none(),
        "fields=None 时应跳过该字段（skip_serializing_if 生效）"
    );
    assert_eq!(v["code"], "RESULT_TRUNCATED");
}

/// serde roundtrip 保持字段一致。
#[test]
fn serde_roundtrip_preserves_fields() {
    // Arrange
    let original = DsqpWarning::ambiguous_field("k", &["t1", "t2"]);

    // Act
    let s = serde_json::to_string(&original).expect("序列化失败");
    let back: DsqpWarning = serde_json::from_str(&s).expect("反序列化失败");

    // Assert
    assert_eq!(back.code, original.code);
    assert_eq!(back.message, original.message);
    assert_eq!(back.fields, original.fields);
}

/// serde roundtrip：None 反序列化回来仍是 None（无 fields 键 → 默认 None?）。
///
/// 注意：Deserialize derive 不会把缺失键当作 None，除非字段类型是 Option 且
/// serde 默认对 Option 字段缺失键返回 None（实际 derive 行为：缺失键 → None）。
#[test]
fn serde_roundtrip_none_fields_stays_none() {
    // Arrange
    let original = DsqpWarning::result_truncated(10);

    // Act
    let s = serde_json::to_string(&original).expect("序列化失败");
    let back: DsqpWarning = serde_json::from_str(&s).expect("反序列化失败");

    // Assert
    assert!(back.fields.is_none(), "None roundtrip 应保持 None");
}

// ====================================================================
// 不变量（proptest）
// ====================================================================

proptest! {
    /// result_truncated 的 message 恒含 limit 数字，fields 恒 None。
    #[test]
    fn result_truncated_invariants(limit in 0usize..100_000) {
        let w = DsqpWarning::result_truncated(limit);

        prop_assert_eq!(w.code, "RESULT_TRUNCATED");
        prop_assert!(w.message.contains(&limit.to_string()), "message 应含 limit");
        prop_assert!(w.fields.is_none(), "fields 恒 None");
    }

    /// ambiguous_field 的 fields 长度恒等于 tables 长度，且每项含 field 名。
    #[test]
    fn ambiguous_field_fields_count_matches(n in 1usize..10) {
        let tables: Vec<String> = (0..n).map(|i| format!("t{}", i)).collect();
        let table_refs: Vec<&str> = tables.iter().map(|s| s.as_str()).collect();

        let w = DsqpWarning::ambiguous_field("myfield", &table_refs);
        let fields = w.fields.expect("应 Some");

        prop_assert_eq!(fields.len(), n);
        for f in &fields {
            prop_assert!(f.contains("myfield"), "每项应含字段名");
        }
    }
}
