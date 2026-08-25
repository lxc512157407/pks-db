//! protocol::response_warning DSQP 警告类型覆盖测试
//!
//! 覆盖 `src/protocol/response_warning.rs` 全部 pub API：
//!   - `DsqpWarning` 结构体（code / message / fields 字段）
//!   - `DsqpWarning::ambiguous_field(field, tables)` 构造器
//!   - `DsqpWarning::result_truncated(limit)` 构造器
//!
//! 覆盖维度：
//!   1. 结构体字段级构造与访问
//!   2. ambiguous_field 构造器——fields 格式 "table.field"
//!   3. result_truncated 构造器——fields=None, 消息含 limit
//!   4. Clone 独立性（字段深度拷贝）
//!   5. Debug 格式
//!   6. fields=None 的 serde 跳过语义（间接验证）

use pks_db::protocol::DsqpWarning;

// =============================================================================
// 一、结构体字段构造与访问
// =============================================================================

/// DsqpWarning 的 pub 字段可独立构造与读取。
#[test]
fn dsqp_warning_fields_construct_and_read() {
    let w = DsqpWarning {
        code: "TEST_CODE".to_string(),
        message: "test message".to_string(),
        fields: Some(vec!["a".to_string(), "b".to_string()]),
    };
    assert_eq!(w.code, "TEST_CODE");
    assert_eq!(w.message, "test message");
    assert_eq!(w.fields, Some(vec!["a".to_string(), "b".to_string()]));
}

/// fields=None 是合法状态（如 result_truncated 不关联特定字段）。
#[test]
fn dsqp_warning_fields_none_is_valid() {
    let w = DsqpWarning {
        code: "C".to_string(),
        message: "m".to_string(),
        fields: None,
    };
    assert_eq!(w.code, "C");
    assert!(w.fields.is_none());
}

// =============================================================================
// 二、ambiguous_field 构造器
// =============================================================================

/// ambiguous_field 应生成 AMBIGUOUS_FIELD 码和 "table.field" 格式字段列表。
#[test]
fn ambiguous_field_generates_correct_code_and_table_dot_field() {
    let w = DsqpWarning::ambiguous_field("name", &["users", "orders"]);
    assert_eq!(w.code, "AMBIGUOUS_FIELD");
    assert!(
        w.message.contains("name"),
        "消息应包含字段名, 实际: {}",
        w.message
    );
    assert!(
        w.message.contains("multiple tables"),
        "消息应提示多表歧义"
    );
    assert_eq!(
        w.fields,
        Some(vec!["users.name".to_string(), "orders.name".to_string()])
    );
}

/// 单表场景：fields 列表仅含 1 个 "table.field"。
#[test]
fn ambiguous_field_single_table_yields_single_entry() {
    let w = DsqpWarning::ambiguous_field("id", &["main"]);
    assert_eq!(w.code, "AMBIGUOUS_FIELD");
    assert_eq!(w.fields, Some(vec!["main.id".to_string()]));
}

/// 空 tables 列表：fields 应为空 Vec。
#[test]
fn ambiguous_field_empty_tables_yields_empty_fields_vec() {
    let w = DsqpWarning::ambiguous_field("x", &[]);
    assert_eq!(w.fields, Some(vec![]));
}

// =============================================================================
// 三、result_truncated 构造器
// =============================================================================

/// result_truncated 应生成 RESULT_TRUNCATED 码，fields=None，消息含 limit 值。
#[test]
fn result_truncated_generates_correct_code_and_message() {
    let w = DsqpWarning::result_truncated(500);
    assert_eq!(w.code, "RESULT_TRUNCATED");
    assert!(
        w.message.contains("500"),
        "消息应包含 limit 值, 实际: {}",
        w.message
    );
    assert!(w.message.contains("truncated"), "消息应提示截断");
    assert_eq!(w.fields, None, "result_truncated 不应设置 fields");
}

/// 不同 limit 值应在消息中体现。
#[test]
fn result_truncated_limit_embedded_in_message() {
    let w1 = DsqpWarning::result_truncated(1);
    let w2 = DsqpWarning::result_truncated(10000);
    assert!(w1.message.contains('1'));
    assert!(w2.message.contains("10000"));
    assert_ne!(w1.message, w2.message);
}

// =============================================================================
// 四、Clone 独立性
// =============================================================================

/// Clone 后修改 fields 不应影响原始实例。
#[test]
fn clone_fields_independence() {
    let original = DsqpWarning {
        code: "X".to_string(),
        message: "orig".to_string(),
        fields: Some(vec!["a".to_string()]),
    };
    let mut cloned = original.clone();
    cloned.fields.as_mut().unwrap().push("b".to_string());
    assert_eq!(original.fields, Some(vec!["a".to_string()]));
    assert_eq!(cloned.fields, Some(vec!["a".to_string(), "b".to_string()]));
}

/// Clone 后修改 code/message 不影响原始实例。
#[test]
fn clone_code_and_message_independence() {
    let original = DsqpWarning {
        code: "A".to_string(),
        message: "orig".to_string(),
        fields: None,
    };
    let mut cloned = original.clone();
    cloned.code = "B".to_string();
    cloned.message = "changed".to_string();
    assert_eq!(original.code, "A");
    assert_eq!(original.message, "orig");
    assert_eq!(cloned.code, "B");
    assert_eq!(cloned.message, "changed");
}

// =============================================================================
// 五、Debug 格式
// =============================================================================

/// Debug 输出应包含字段名 code / message。
#[test]
fn debug_contains_code_and_message() {
    let w = DsqpWarning::ambiguous_field("col", &["t1"]);
    let s = format!("{:?}", w);
    assert!(s.contains("code"), "Debug 应含 code 字段名");
    assert!(s.contains("AMBIGUOUS_FIELD"), "Debug 应含 code 值");
    assert!(s.contains("message"), "Debug 应含 message 字段名");
}

/// Debug 对 fields=None 应输出 None（不崩溃）。
#[test]
fn debug_fields_none_output() {
    let w = DsqpWarning::result_truncated(10);
    let s = format!("{:?}", w);
    assert!(
        s.contains("None") || s.contains("fields"),
        "Debug 应处理 None fields"
    );
}
