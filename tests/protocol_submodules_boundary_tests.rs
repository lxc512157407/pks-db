//! protocol 子模块（audit_log / audit_log_helpers / event / operation_helpers /
//! response_batch / response_builders / response_warning）边界 + 异常测试。
//!
//! 铁律 29 阶段 2 深度加固（步骤 B 边界 + G 错误路径）。
//!
//! 本文件仅补充以下既有测试文件未覆盖的边界/异常盲区：
//! - tests/protocol_boundary_tests.rs
//! - tests/protocol_boundary_exception_tests.rs
//! - tests/protocol_*_coverage_tests.rs（happy-path）
//! 不重复上述文件已验证的场景。

use std::collections::HashMap;
use std::str::FromStr;

use pretty_assertions::assert_eq;
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};

use pks_db::protocol::audit_log::{AuditEntry, AuditLogBuffer};
use pks_db::protocol::audit_log_helpers::{is_leap_year, unix_to_utc};
use pks_db::protocol::event::{ChangeEvent, ChangeEventType};
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_batch::{DsqpBatchTransaction, DsqpInteractiveTransaction};
use pks_db::protocol::response_warning::DsqpWarning;

// ===========================================================================
// audit_log.rs — AuditEntry / AuditLogBuffer 边界
// ===========================================================================

/// AuditEntry 的 rows_affected 取 u64::MAX 时应通过 serde 往返完整保留。
#[test]
fn audit_entry_preserves_max_rows_affected_through_serde() {
    // Arrange — rows_affected 取上界，Optional 字段填 Some
    let entry = AuditEntry {
        timestamp: "2026-07-01T00:00:00.000Z".into(),
        agent_id: "agent-1".into(),
        operation: "insert".into(),
        table: "t".into(),
        filters: json!({"k": 1}),
        result: "success".into(),
        rows_affected: u64::MAX,
        trace_id: Some("trace-1".into()),
        ip: Some("10.0.0.1".into()),
    };

    // Act
    let json_str = serde_json::to_string(&entry).expect("序列化不应失败");
    let parsed: AuditEntry = serde_json::from_str(&json_str).expect("反序列化不应失败");

    // Assert
    assert_eq!(
        parsed.rows_affected,
        u64::MAX,
        "rows_affected 上界应原样保留"
    );
    assert_eq!(parsed.trace_id.as_deref(), Some("trace-1"));
}

/// AuditEntry 全部字符串字段为空 + Optional 字段为 None 时应正确往返。
#[test]
fn audit_entry_preserves_empty_string_and_none_fields_through_serde() {
    // Arrange — 零长度字符串与 None 边界
    let entry = AuditEntry {
        timestamp: String::new(),
        agent_id: String::new(),
        operation: String::new(),
        table: String::new(),
        filters: Value::Null,
        result: String::new(),
        rows_affected: 0,
        trace_id: None,
        ip: None,
    };

    // Act
    let json_str = serde_json::to_string(&entry).expect("序列化不应失败");
    let parsed: AuditEntry = serde_json::from_str(&json_str).expect("反序列化不应失败");

    // Assert — 空串不应被丢弃，None 字段 JSON 中为 null
    assert_eq!(parsed.timestamp, "");
    assert_eq!(parsed.agent_id, "");
    assert_eq!(parsed.operation, "");
    assert_eq!(parsed.rows_affected, 0);
    assert!(parsed.trace_id.is_none(), "trace_id 应保持 None");
    assert!(parsed.ip.is_none(), "ip 应保持 None");
    assert_eq!(parsed.filters, Value::Null);
}

/// AuditEntry 的 Clone 副本修改后不应影响原始实例（独立性）。
#[test]
fn audit_entry_clone_is_independent_from_original() {
    // Arrange
    let original = AuditEntry {
        timestamp: "t".into(),
        agent_id: "a".into(),
        operation: "o".into(),
        table: "tb".into(),
        filters: json!({"x": 1}),
        result: "success".into(),
        rows_affected: 5,
        trace_id: None,
        ip: None,
    };

    // Act — 克隆后修改副本的字符串与数字字段
    let mut copy = original.clone();
    copy.agent_id = "changed".into();
    copy.rows_affected = 999;

    // Assert — 原始实例不受影响
    assert_eq!(original.agent_id, "a", "原始 agent_id 不应被副本修改影响");
    assert_eq!(
        original.rows_affected, 5,
        "原始 rows_affected 不应被副本修改影响"
    );
    assert_eq!(copy.agent_id, "changed");
}

/// AuditEntry 的 Debug 输出应包含关键字段名（便于排障）。
#[test]
fn audit_entry_debug_output_contains_key_fields() {
    // Arrange
    let entry = AuditEntry {
        timestamp: "2026-01-01T00:00:00.000Z".into(),
        agent_id: "agent-debug".into(),
        operation: "delete".into(),
        table: "orders".into(),
        filters: json!({}),
        result: "error".into(),
        rows_affected: 0,
        trace_id: None,
        ip: None,
    };

    // Act
    let debug_str = format!("{:?}", entry);

    // Assert — Debug 应暴露结构体字段名
    assert!(
        debug_str.contains("agent_id"),
        "Debug 应含 agent_id 字段，实际: {debug_str}"
    );
    assert!(debug_err_contains_both(&debug_str, "agent-debug", "delete"));
}

/// AuditEntry 应保留含 Unicode/控制字符/引号的字符串字段（反序列化安全）。
#[test]
fn audit_entry_preserves_unicode_and_control_chars_in_strings() {
    // Arrange — 含中文、引号、换行、emoji
    let raw = "中文\"引号\"\n换行\t制表\x01emoji😀";
    let entry = AuditEntry {
        timestamp: raw.into(),
        agent_id: raw.into(),
        operation: raw.into(),
        table: raw.into(),
        filters: json!({"k": raw}),
        result: raw.into(),
        rows_affected: 0,
        trace_id: Some(raw.into()),
        ip: None,
    };

    // Act
    let json_str = serde_json::to_string(&entry).expect("序列化不应失败");
    let parsed: AuditEntry = serde_json::from_str(&json_str).expect("反序列化不应失败");

    // Assert — 特殊字符原样往返
    assert_eq!(parsed.agent_id, raw, "Unicode/控制字符应原样保留");
    assert_eq!(parsed.trace_id.as_deref(), Some(raw));
}

/// AuditLogBuffer::new() 默认容量应为 10000 且初始状态为空。
#[test]
fn audit_log_buffer_new_defaults_to_capacity_10000_and_empty() {
    // Act
    let buf = AuditLogBuffer::new();

    // Assert
    assert_eq!(buf.capacity, 10000, "默认容量应为 10000");
    assert_eq!(buf.len(), 0, "新缓冲区长度应为 0");
    assert!(buf.is_empty(), "新缓冲区应为空");
    assert!(buf.recent(10).is_empty(), "空缓冲区 recent 应返回空");
}

/// AuditLogBuffer::filter_by_table 用空串过滤时应匹配 table 为空的条目。
#[test]
fn audit_log_buffer_filter_by_table_empty_string_matches_empty_table_entries() {
    // Arrange — 一条 table 为空、一条 table 非空
    let mut buf = AuditLogBuffer::new();
    buf.push(make_audit_entry("t1", "real_table"));
    buf.push(make_audit_entry("t2", ""));

    // Act — 用空串过滤
    let result = buf.filter_by_table("", 100);

    // Assert — 仅匹配 table 为空的条目
    assert_eq!(result.len(), 1, "空串应只匹配 table 为空的条目");
    assert_eq!(result[0].agent_id, "t2");
}

/// AuditLogBuffer::recent(1) 应只返回最新一条。
#[test]
fn audit_log_buffer_recent_limit_one_returns_latest_only() {
    // Arrange
    let mut buf = AuditLogBuffer::new();
    buf.push(make_audit_entry("first", "t"));
    buf.push(make_audit_entry("second", "t"));
    buf.push(make_audit_entry("third", "t"));

    // Act
    let result = buf.recent(1);

    // Assert — 倒序，limit=1 取最新（最后写入的 third）
    assert_eq!(result.len(), 1);
    assert_eq!(
        result[0].agent_id, "third",
        "recent(1) 应返回最新写入的条目"
    );
}

// ===========================================================================
// audit_log_helpers.rs — unix_to_utc / is_leap_year 边界
// ===========================================================================

/// unix_to_utc 接收 u64::MAX（理论上限）不应 panic（验证 u32 截断后的健壮性）。
#[test]
fn unix_to_utc_max_u64_does_not_panic() {
    // Act — u64::MAX 远超 u32 表示范围，days_left 会截断，但不应 panic
    let result = unix_to_utc(u64::MAX);

    // Assert — 仅验证不 panic 且时间分量落在合法区间
    assert!(result.0 >= 1970, "year 不应早于 1970，实际: {}", result.0);
    assert_valid_calendar_components(result, "unix_to_utc(u64::MAX)");
}

/// unix_to_utc 在一天最后一秒（23:59:59）应正确解析时间分量。
#[test]
fn unix_to_utc_last_second_of_day_has_max_time_components() {
    // Arrange — 86399 = 23:59:59（基于 1970-01-01）
    // Act
    let (year, month, day, hour, minute, second) = unix_to_utc(86_399);

    // Assert
    assert_eq!((year, month, day), (1970, 1, 1));
    assert_eq!(
        (hour, minute, second),
        (23, 59, 59),
        "一天最后一秒应为 23:59:59"
    );
}

/// is_leap_year 对 0 与 u32::MAX 应给出确定的布尔判定（边界不 panic）。
#[rstest]
#[case(0, true)] // 0 是 4 的倍数且非 100 倍数 → 闰年
#[case(u32::MAX, false)] // 4294967295 非 4 倍数 → 非闰年
fn is_leap_year_extreme_year_values(#[case] year: u32, #[case] expected: bool) {
    // Act
    let result = is_leap_year(year);

    // Assert
    assert_eq!(result, expected, "year={year} 闰年判定错误");
}

// unix_to_utc 对任意 u64 输入应始终返回合法的日历分量（never-panic 不变量）。
proptest! {
    #[test]
    fn unix_to_utc_always_returns_valid_calendar_components(secs in any::<u64>()) {
        // Act
        let (year, month, day, hour, minute, second) = unix_to_utc(secs);

        // Assert — 不论输入如何，输出必须落在合法区间
        prop_assert!(year >= 1970, "year 必须 >= 1970, secs={}, year={}", secs, year);
        prop_assert!((1..=12).contains(&month), "month 必须在 1..=12, secs={}, month={}", secs, month);
        prop_assert!((1..=31).contains(&day), "day 必须在 1..=31, secs={}, day={}", secs, day);
        prop_assert!(hour < 24, "hour 必须 < 24, secs={}, hour={}", secs, hour);
        prop_assert!(minute < 60, "minute 必须 < 60, secs={}, minute={}", secs, minute);
        prop_assert!(second < 60, "second 必须 < 60, secs={}, second={}", secs, second);
    }
}

// ===========================================================================
// event.rs — ChangeEvent / ChangeEventType 边界
// ===========================================================================

/// ChangeEvent id 为 0（最小非负值）应原样保留在 to_value 输出中。
#[test]
fn change_event_id_zero_preserved_in_to_value() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "t".into(),
        id: 0,
        data: HashMap::new(),
        timestamp: 1,
    };

    // Act
    let value = event.to_value();

    // Assert
    assert_eq!(value["id"], json!(0), "id=0 应原样保留");
    assert_eq!(value["event_type"], json!("update"));
}

/// ChangeEvent::to_value 应完整保留 data 中嵌套/多类型条目。
#[test]
fn change_event_to_value_preserves_nested_data_entries() {
    // Arrange — 含数字、字符串、嵌套对象、数组、null
    let mut data = HashMap::new();
    data.insert("count".into(), json!(42));
    data.insert("name".into(), json!("张三"));
    data.insert("nested".into(), json!({"inner": [1, 2, 3]}));
    data.insert("nil".into(), Value::Null);
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "users".into(),
        id: 7,
        data,
        timestamp: 100,
    };

    // Act
    let value = event.to_value();

    // Assert
    assert_eq!(value["data"]["count"], json!(42));
    assert_eq!(value["data"]["name"], json!("张三"));
    assert_eq!(value["data"]["nested"]["inner"], json!([1, 2, 3]));
    assert_eq!(value["data"]["nil"], Value::Null);
}

/// ChangeEvent 反序列化未知 event_type 字符串应失败（错误路径）。
#[test]
fn change_event_deserialize_unknown_event_type_fails() {
    // Arrange — 未知变体字符串
    let json_str = r#"{"event_type":"Truncate","table":"t","id":1,"data":{},"timestamp":0}"#;

    // Act
    let result: Result<ChangeEvent, _> = serde_json::from_str(json_str);

    // Assert
    let err = result.expect_err("未知 event_type 应反序列化失败");
    let msg = err.to_string();
    assert!(
        msg.contains("Truncate") || msg.contains("unknown") || msg.contains("variant"),
        "错误应提及未知变体，实际: {msg}"
    );
}

/// ChangeEventType 各变体的 PartialEq 应区分不同变体（rstest 参数化）。
#[rstest]
#[case(ChangeEventType::Insert, ChangeEventType::Insert, true)]
#[case(ChangeEventType::Update, ChangeEventType::Update, true)]
#[case(ChangeEventType::Delete, ChangeEventType::Delete, true)]
#[case(ChangeEventType::Insert, ChangeEventType::Delete, false)]
#[case(ChangeEventType::Update, ChangeEventType::Insert, false)]
fn change_event_type_equality_distinguishes_variants(
    #[case] a: ChangeEventType,
    #[case] b: ChangeEventType,
    #[case] expected_equal: bool,
) {
    // Act-Assert
    assert_eq!(
        a == b,
        expected_equal,
        "{a:?} == {b:?} 应为 {expected_equal}"
    );
}

// ===========================================================================
// operation_helpers.rs — DsqpOperation::from_str 边界（通过公共 trait 测试）
// ===========================================================================

/// DsqpOperation::from_str 接收 snake_case 别名形式应解析到正确变体（别名兼容）。
#[rstest]
#[case("vector_search", DsqpOperation::VectorSearch)]
#[case("text_search", DsqpOperation::TextSearch)]
#[case("hybrid_search", DsqpOperation::HybridSearch)]
#[case("disk_ann_search", DsqpOperation::DiskAnnSearch)]
fn operation_from_str_snake_case_alias_parses_correctly(
    #[case] input: &str,
    #[case] expected: DsqpOperation,
) {
    // Act
    let result = DsqpOperation::from_str(input).expect("别名应解析成功");

    // Assert
    assert_eq!(result, expected, "别名 '{input}' 应解析到 {expected:?}");
}

/// DsqpOperation::from_str 接收含制表符/内部空白的字符串应返回错误（拒绝非纯净输入）。
#[rstest]
#[case("select\t")]
#[case("se lect")]
#[case("\tselect")]
fn operation_from_str_internal_whitespace_rejected(#[case] input: &str) {
    // Act
    let result = DsqpOperation::from_str(input);

    // Assert
    let err = result.expect_err("含空白/制表符的输入应被拒绝");
    assert!(err.contains("未知操作"), "错误应说明未知操作，实际: {err}");
}

/// DsqpOperation::from_str 接收超长未知字符串应返回错误且不 panic。
#[test]
fn operation_from_str_very_long_unknown_string_returns_error() {
    // Arrange — 构造远超常规长度的未知字符串
    let input = "x".repeat(10_000);

    // Act
    let result = DsqpOperation::from_str(&input);

    // Assert
    let err = result.expect_err("超长未知字符串应返回错误");
    assert!(err.contains("未知操作"), "错误应说明未知操作，实际: {err}");
}

// ===========================================================================
// response_batch.rs — DsqpBatchTransaction / DsqpInteractiveTransaction 边界
// ===========================================================================

/// DsqpBatchTransaction 的 timeout_ms 取 0 与 u64::MAX 应通过 serde 往返保留。
#[rstest]
#[case(0)]
#[case(u64::MAX)]
fn batch_transaction_preserves_timeout_extremes_through_serde(#[case] timeout: u64) {
    // Arrange
    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: None,
        timeout_ms: Some(timeout),
    };

    // Act
    let json_str = serde_json::to_string(&batch).expect("序列化失败");
    let parsed: DsqpBatchTransaction = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(
        parsed.timeout_ms,
        Some(timeout),
        "timeout_ms={timeout} 应原样保留"
    );
}

/// DsqpBatchTransaction 的 isolation_level 为空串时应原样保留（不当作缺失）。
#[test]
fn batch_transaction_preserves_empty_isolation_level_string() {
    // Arrange — 空串与 None 语义不同，Some("") 应保留
    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: Some(String::new()),
        timeout_ms: None,
    };

    // Act
    let json_str = serde_json::to_string(&batch).expect("序列化失败");
    let parsed: DsqpBatchTransaction = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(
        parsed.isolation_level.as_deref(),
        Some(""),
        "空串 isolation_level 应保留为 Some(\"\")"
    );
}

/// DsqpInteractiveTransaction 的 timeout 字段在缺省时应为 None，batch 为空时应保留为空。
#[test]
fn interactive_transaction_optional_fields_default_when_omitted_in_json() {
    // Arrange — JSON 仅含必填字段，batch 用默认空数组
    let json_str = r#"{"transaction_id":"tx-1","operation":"begin"}"#;

    // Act
    let parsed: DsqpInteractiveTransaction = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(parsed.transaction_id, "tx-1");
    assert_eq!(parsed.operation, DsqpOperation::Begin);
    assert_eq!(
        parsed.isolation_level, None,
        "isolation_level 缺省应为 None"
    );
    assert!(parsed.batch.is_empty(), "batch 缺省应为空数组");
}

// ===========================================================================
// response_builders.rs — ok_with_pagination / dry_run_result / explain_result 边界
// ===========================================================================

/// ok_with_pagination 的 page=0、page_size=0 应原样保留（零值边界）。
#[test]
fn ok_with_pagination_zero_page_and_page_size_preserved() {
    // Arrange
    let data = vec![HashMap::new()];

    // Act
    let resp = DsqpResponse::ok_with_pagination("select", "t", data, Some(1), 0, 0);

    // Assert
    assert_eq!(resp.page, Some(0), "page=0 应原样保留");
    assert_eq!(resp.page_size, Some(0), "page_size=0 应原样保留");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.total, Some(1));
}

/// ok_with_pagination 的 total=Some(0) 应原样保留（与 None 区分）。
#[test]
fn ok_with_pagination_total_zero_preserved_distinct_from_none() {
    // Act
    let resp = DsqpResponse::ok_with_pagination("select", "t", vec![], Some(0), 1, 10);

    // Assert — Some(0) 语义为"明确零条"，应区别于 None
    assert_eq!(resp.total, Some(0), "total=Some(0) 应保留，不可降级为 None");
}

/// dry_run_result 当 valid=true 但 errors 非空时，应以 valid 为准，error 为 None。
#[test]
fn dry_run_result_valid_true_ignores_non_empty_errors() {
    // Arrange — valid=true 但传入了 errors（矛盾输入）
    let errors = vec![json!({"issue": "不应被处理"})];

    // Act
    let resp = DsqpResponse::dry_run_result(true, errors, vec![], "test_table");

    // Assert — valid=true 时 errors 应被忽略，无错误消息
    assert_eq!(resp.status, "success");
    assert_eq!(resp.valid, Some(true));
    assert!(
        resp.error.is_none(),
        "valid=true 时即使 errors 非空也不应生成 error"
    );
    assert!(resp.error_code.is_none());
}

/// dry_run_result 当 valid=false 且 errors 为空时应使用兜底通用消息。
#[test]
fn dry_run_result_invalid_empty_errors_uses_generic_fallback_message() {
    // Act
    let resp = DsqpResponse::dry_run_result(false, vec![], vec![]), "test_table");

    // Assert
    let error_msg = resp.error.as_ref().expect("应有兜底错误消息");
    assert_eq!(
        error_msg, "Validation failed",
        "errors 为空时应使用通用兜底消息，实际: {error_msg}"
    );
    assert_eq!(
        resp.error_code,
        Some(pks_db::protocol::DsqpErrorCode::InvalidRequest)
    );
}

/// explain_result 传入空对象 plan `{}` 应原样保留并标记 success。
#[test]
fn explain_result_empty_object_plan_preserved() {
    // Arrange — 空对象（最小合法 JSON 对象）
    let plan = json!({});

    // Act
    let resp = DsqpResponse::explain_result("select", "t", plan.clone());

    // Assert
    assert_eq!(resp.status, "success");
    assert_eq!(resp.operation, "select");
    assert_eq!(resp.explain, Some(plan), "空对象 plan 应原样保留");
    assert!(resp.error.is_none());
}

// ===========================================================================
// response_warning.rs — DsqpWarning 边界
// ===========================================================================

/// ambiguous_field 用空字段名调用时，消息与 fields 应一致构造（不 panic）。
#[test]
fn ambiguous_field_empty_field_name_preserved_in_message_and_fields() {
    // Act
    let warning = DsqpWarning::ambiguous_field("", &["a", "b"]);

    // Assert
    assert_eq!(warning.code, "AMBIGUOUS_FIELD");
    assert!(
        warning.message.contains("''"),
        "消息应包含空字段名，实际: {}",
        warning.message
    );
    let fields = warning.fields.expect("fields 应为 Some");
    assert_eq!(fields, vec!["a.".to_string(), "b.".to_string()]);
}

/// result_truncated 用 usize::MAX 调用时，limit 应原样写入消息（不截断/溢出）。
#[test]
fn result_truncated_usize_max_preserved_in_message() {
    // Act
    let warning = DsqpWarning::result_truncated(usize::MAX);

    // Assert
    assert_eq!(warning.code, "RESULT_TRUNCATED");
    assert!(
        warning.message.contains(&usize::MAX.to_string()),
        "消息应含 usize::MAX 原值，实际: {}",
        warning.message
    );
    assert!(
        warning.fields.is_none(),
        "result_truncated 的 fields 应为 None"
    );
}

/// DsqpWarning 空 code 与空 message 应通过 serde 往返保留。
#[test]
fn dsqp_warning_empty_code_and_message_roundtrip() {
    // Arrange
    let warning = DsqpWarning {
        code: String::new(),
        message: String::new(),
        fields: None,
    };

    // Act
    let json_str = serde_json::to_string(&warning).expect("序列化失败");
    let parsed: DsqpWarning = serde_json::from_str(&json_str).expect("反序列化失败");

    // Assert
    assert_eq!(parsed.code, "");
    assert_eq!(parsed.message, "");
    assert!(parsed.fields.is_none());
}

/// DsqpWarning 的 fields 为 Some(vec![])（空数组）时应序列化为空数组（非省略）。
/// 验证 skip_serializing_if = Option::is_none 仅对 None 省略，Some([]) 保留。
#[test]
fn dsqp_warning_some_empty_fields_vec_serializes_as_empty_array() {
    // Arrange — Some(vec![]) 与 None 语义不同
    let warning = DsqpWarning {
        code: "AMBIGUOUS_FIELD".into(),
        message: "m".into(),
        fields: Some(vec![]),
    };

    // Act
    let json_str = serde_json::to_string(&warning).expect("序列化失败");

    // Assert — Some([]) 应输出 "fields":[]，而非被省略
    assert!(
        json_str.contains("\"fields\":[]"),
        "Some(vec![]) 应序列化为空数组，实际: {json_str}"
    );
    assert!(
        !json_str.contains("\"fields\":null"),
        "Some(vec![]) 不应序列化为 null，实际: {json_str}"
    );
}

// DsqpWarning 往返不变量：任意合法字段组合序列化-反序列化应保持一致（proptest）。
proptest! {
    #[test]
    fn dsqp_warning_serde_roundtrip_preserves_all_fields(
        code in "[a-zA-Z_]{0,20}",
        message in "[\\x20-\\x7e]{0,50}",
        has_fields in any::<bool>(),
        field_count in 0usize..5
    ) {
        // Arrange
        let fields = if has_fields {
            Some((0..field_count).map(|i| format!("f{i}")).collect::<Vec<_>>())
        } else {
            None
        };
        let warning = DsqpWarning {
            code: code.clone(),
            message: message.clone(),
            fields: fields.clone(),
        };

        // Act
        let json_str = serde_json::to_string(&warning).expect("序列化失败");
        let parsed: DsqpWarning = serde_json::from_str(&json_str).expect("反序列化失败");

        // Assert
        prop_assert_eq!(parsed.code, code);
        prop_assert_eq!(parsed.message, message);
        prop_assert_eq!(parsed.fields, fields);
    }
}

// ===========================================================================
// 辅助函数
// ===========================================================================

/// 构造一条 AuditEntry 测试夹具。
fn make_audit_entry(agent_id: &str, table: &str) -> AuditEntry {
    AuditEntry {
        timestamp: "2026-07-01T00:00:00.000Z".into(),
        agent_id: agent_id.into(),
        operation: "insert".into(),
        table: table.into(),
        filters: json!({}),
        result: "success".into(),
        rows_affected: 1,
        trace_id: None,
        ip: None,
    }
}

/// 断言字符串同时包含两个子串（用于 Debug 输出的宽松匹配）。
fn debug_err_contains_both(s: &str, a: &str, b: &str) -> bool {
    s.contains(a) && s.contains(b)
}

/// 验证 unix_to_utc 返回的日历分量均落在合法区间。
fn assert_valid_calendar_components(
    (year, month, day, hour, minute, second): (u32, u32, u32, u32, u32, u32),
    ctx: &str,
) {
    assert!((1..=12).contains(&month), "{ctx}: month 非法: {month}");
    assert!((1..=31).contains(&day), "{ctx}: day 非法: {day}");
    assert!(hour < 24, "{ctx}: hour 非法: {hour}");
    assert!(minute < 60, "{ctx}: minute 非法: {minute}");
    assert!(second < 60, "{ctx}: second 非法: {second}");
    // year 已在上层断言
    let _ = year;
}
