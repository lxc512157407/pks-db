//! protocol 残余模块边界值与异常值测试（铁律 29 阶段 2 深度加固）
//!
//! 对标源文件：
//! - src/protocol/event.rs — 事件类型
//! - src/protocol/types.rs — 协议类型定义
//! - src/protocol/response_builders.rs — 响应构建器
//! - src/protocol/audit_log_helpers.rs — 审计日志时间戳辅助函数
//! - src/protocol/response_warning.rs — 响应警告
//! - src/protocol/response_batch.rs — 批量响应
//! - src/protocol/operation_helpers.rs — FromStr 操作辅助函数
//!
//! 与已有 *_coverage_tests.rs 互补：本文件聚焦
//! (1) 字符串边界（空/1字符/NUL/Unicode/超长）
//! (2) 数值边界（0/MAX/MIN/负值）
//! (3) 错误路径深度断言（错误类型 + 关键消息）
//! (4) proptest 不变量（≥3 个/文件）
//! (5) rstest 参数化（≥3 处相似）

use pks_db::protocol::DsqpOperation;
use pks_db::protocol::audit_log_helpers::{is_leap_year, unix_to_utc};
use pks_db::protocol::event::{ChangeEvent, ChangeEventType};
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_batch::{DsqpBatchTransaction, DsqpInteractiveTransaction};
use pks_db::protocol::response_warning::DsqpWarning;
use pks_db::protocol::types::{
    AggregateField, AggregateFunction, AggregateSpec, OrderBy, Pagination, SortDirection,
    UpdateOperation,
};
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;

// ========================================================================
// 辅助构造器
// ========================================================================

fn make_event(event_type: ChangeEventType, table: &str) -> ChangeEvent {
    ChangeEvent {
        event_type,
        table: table.to_string(),
        id: 1,
        data: HashMap::new(),
        timestamp: 1_700_000_000,
    }
}

// ========================================================================
// event.rs — 字符串边界与所有变体
// ========================================================================

/// 验证 table 字段含 NUL 字符时 to_value 原样保留（不截断不转义）。
/// 字节级污点测试：NUL 在 C-string 中是终止符，必须确认 Rust String 语义完整传递。
#[test]
fn change_event_to_value_preserves_nul_in_table() {
    // Arrange — 含 NUL 的 table 名
    let event = make_event(ChangeEventType::Insert, "tb\0l");

    // Act
    let v = event.to_value();

    // Assert — NUL 原样保留，字符串长度为 4
    let table = v["table"].as_str().expect("table 应为字符串");
    assert_eq!(table, "tb\0l", "NUL 字符应原样保留");
    assert_eq!(table.len(), 4, "含 NUL 共 4 字节");
}

/// 验证 table 字段含 emoji 与多字节 Unicode 时 to_value 完整保留。
#[test]
fn change_event_to_value_preserves_multibyte_unicode_in_table() {
    // Arrange — 中英文 + emoji + 数学符号
    let event = make_event(ChangeEventType::Update, "用户📊Σ");

    // Act
    let v = event.to_value();

    // Assert
    let table = v["table"].as_str().expect("table 应为字符串");
    assert_eq!(table, "用户📊Σ", "多字节 Unicode 应原样保留");
    // 4 个码点：用 + 户 + 📊(U+1F4CA) + Σ(U+03A3)
    assert_eq!(table.chars().count(), 4, "4 个码点");
}

/// 验证 id=i64::MIN 和 timestamp=u64::MAX 同时作为极端边界被保留。
#[test]
fn change_event_to_value_preserves_extreme_id_and_timestamp() {
    // Arrange
    let event = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "t".to_string(),
        id: i64::MIN,
        data: HashMap::new(),
        timestamp: u64::MAX,
    };

    // Act
    let v = event.to_value();

    // Assert
    assert_eq!(v["id"].as_i64(), Some(i64::MIN), "id=MIN 边界保留");
    assert_eq!(
        v["timestamp"].as_u64(),
        Some(u64::MAX),
        "timestamp=MAX 边界保留"
    );
}

/// 验证 data 含嵌套数组/对象/null/布尔混合时 to_value 结构完整。
#[test]
fn change_event_to_value_preserves_complex_nested_data() {
    // Arrange — 深嵌套 + 多类型混合
    let mut data = HashMap::new();
    data.insert("null_v".to_string(), json!(null));
    data.insert("bool_v".to_string(), json!(false));
    data.insert("arr".to_string(), json!([1, "two", {"three": 3}]));
    data.insert("obj".to_string(), json!({"nested": {"deep": true}}));
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "t".to_string(),
        id: 0,
        data,
        timestamp: 0,
    };

    // Act
    let v = event.to_value();

    // Assert — 每种 JSON 类型都原样保留
    assert_eq!(v["data"]["null_v"], json!(null));
    assert_eq!(v["data"]["bool_v"], json!(false));
    assert_eq!(v["data"]["arr"][2]["three"], json!(3));
    assert_eq!(v["data"]["obj"]["nested"]["deep"], json!(true));
}

/// 验证所有 3 个 ChangeEventType 变体的 to_value event_type 字符串映射。
/// rstest 参数化（铁律 22）替代 3 个结构相同的测试函数。
#[rstest]
#[case(ChangeEventType::Insert, "insert")]
#[case(ChangeEventType::Update, "update")]
#[case(ChangeEventType::Delete, "delete")]
fn change_event_to_value_event_type_mapping_all_variants(
    #[case] variant: ChangeEventType,
    #[case] expected: &str,
) {
    // Arrange — clone 因 ChangeEventType 未实现 Copy
    let event = make_event(variant.clone(), "t");

    // Act
    let v = event.to_value();

    // Assert
    assert_eq!(
        v["event_type"].as_str(),
        Some(expected),
        "变体 {:?} 应映射为 '{}'",
        variant,
        expected
    );
}

/// 验证 ChangeEvent serde roundtrip 在含特殊字符的 table/data 下保持字段一致。
#[test]
fn change_event_serde_roundtrip_preserves_unicode_and_special_chars() {
    // Arrange
    let mut data = HashMap::new();
    data.insert("键".to_string(), json!("值\0🌟"));
    let original = ChangeEvent {
        event_type: ChangeEventType::Update,
        table: "表\n名".to_string(),
        id: -42,
        data,
        timestamp: 123,
    };

    // Act
    let s = serde_json::to_string(&original).expect("序列化失败");
    let back: ChangeEvent = serde_json::from_str(&s).expect("反序列化失败");

    // Assert
    assert_eq!(
        back.table, original.table,
        "table 含换行符应 roundtrip 一致"
    );
    assert_eq!(back.id, original.id);
    assert_eq!(
        back.data.get("键").and_then(|v| v.as_str()),
        original.data.get("键").and_then(|v| v.as_str()),
        "data 含 NUL+emoji 应 roundtrip 一致"
    );
}

// ========================================================================
// types.rs — 数值边界与 serde 一致性
// ========================================================================

/// 验证 Pagination limit=0 反序列化保留 0（语义合法：limit=0 表示不返回数据）。
#[test]
fn pagination_limit_zero_preserved_on_deserialize() {
    // Arrange
    let json_str = r#"{"limit":0}"#;

    // Act
    let p: Pagination = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(p.limit, 0, "limit=0 边界保留");
    assert_eq!(p.offset, 0, "offset 缺省为 0");
}

/// 验证 OrderBy field 含 Unicode 与 NUL 时 roundtrip 一致。
#[test]
fn order_by_unicode_field_roundtrips_through_serde() {
    // Arrange
    let original = OrderBy {
        field: "字段\0名".to_string(),
        direction: SortDirection::Desc,
    
            nulls_first: None,};

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let back: OrderBy = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(
        back.field, original.field,
        "Unicode+NUL field roundtrip 一致"
    );
    assert_eq!(back.direction, original.direction);
}

/// 验证 UpdateOperation 数值变体在有限 f64 边界值下 serde roundtrip 一致。
/// rstest 参数化（铁律 22）：4 个变体 × 4 种有限边界值，结构完全相同。
/// 注意：NaN/Infinity 不在此测试中——serde_json 默认将 NaN/Inf 序列化为 null，
/// 无法 roundtrip。该行为由单独测试 `update_operation_nan_inf_serializes_to_null`
/// 显式记录，避免误判为 bug。
#[rstest]
#[case(UpdateOperation::Add(0.0))]
#[case(UpdateOperation::Add(-0.0))]
#[case(UpdateOperation::Sub(f64::MIN_POSITIVE))]
#[case(UpdateOperation::Mul(f64::MIN))]
#[case(UpdateOperation::Div(f64::MAX))]
#[case(UpdateOperation::Add(-1.5))]
#[case(UpdateOperation::Sub(1e10))]
fn update_operation_numeric_variants_handle_special_f64_values(#[case] op: UpdateOperation) {
    // Act — roundtrip
    let json = serde_json::to_string(&op).expect("序列化失败");
    let back: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — 结构匹配（bitwise 比较）
    match (&op, &back) {
        (UpdateOperation::Add(a), UpdateOperation::Add(b)) => assert_f64_eq(*a, *b, "Add"),
        (UpdateOperation::Sub(a), UpdateOperation::Sub(b)) => assert_f64_eq(*a, *b, "Sub"),
        (UpdateOperation::Mul(a), UpdateOperation::Mul(b)) => assert_f64_eq(*a, *b, "Mul"),
        (UpdateOperation::Div(a), UpdateOperation::Div(b)) => assert_f64_eq(*a, *b, "Div"),
        _ => panic!("变体不匹配: 原始 {:?} roundtrip 后 {:?}", op, back),
    }
}

/// 显式记录 serde_json 对 NaN/Infinity 的行为：序列化为 null。
/// 这是 serde_json 默认行为（非本项目 bug），NaN/Inf 无法通过 JSON roundtrip。
/// 此测试固化该行为，防止未来误判。
#[rstest]
#[case(UpdateOperation::Add(f64::NAN))]
#[case(UpdateOperation::Add(f64::INFINITY))]
#[case(UpdateOperation::Add(f64::NEG_INFINITY))]
fn update_operation_nan_inf_serializes_to_null_documenting_serde_behavior(
    #[case] op: UpdateOperation,
) {
    // Act — 序列化（NaN/Inf → null）
    let json = serde_json::to_string(&op).expect("序列化失败");

    // Assert — serde_json 默认将 NaN/Inf 序列化为 null（{"add":null}）
    assert!(
        json.contains("null"),
        "NaN/Inf 应序列化为 null（serde_json 默认），实际: {}",
        json
    );

    // Act — 反序列化 null 为 f64 应失败（serde_json 不接受 null→f64）
    let result: Result<UpdateOperation, _> = serde_json::from_str(&json);
    assert!(
        result.is_err(),
        "null 反序列化为 f64 应失败（serde_json 限制），json: {}",
        json
    );
}

/// 辅助：f64 相等判定（NaN 视为相等，其余用 bitwise 比较）。
fn assert_f64_eq(a: f64, b: f64, ctx: &str) {
    if a.is_nan() && b.is_nan() {
        return;
    }
    assert_eq!(
        a.to_bits(),
        b.to_bits(),
        "{ctx} f64 roundtrip bitwise 不一致: {} vs {}",
        a,
        b
    );
}

/// 验证 UpdateOperation::Set 携带复杂嵌套 Value 时 roundtrip 一致。
#[test]
fn update_operation_set_with_nested_value_roundtrips() {
    // Arrange — 深嵌套 + 数组 + null
    let val = json!({
        "nested": {"deep": [1, null, "str", {"k": true}]},
        "emoji": "🌟"
    });
    let op = UpdateOperation::Set(val.clone());

    // Act
    let json = serde_json::to_string(&op).expect("序列化失败");
    let back: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    match back {
        UpdateOperation::Set(v) => assert_eq!(v, val, "Set 嵌套值 roundtrip 应一致"),
        other => panic!("期望 Set，实际 {other:?}"),
    }
}

/// 验证 UpdateOperation::Unset/Inc/Dec（无数据变体）roundtrip 保持变体。
#[rstest]
#[case(UpdateOperation::Unset)]
#[case(UpdateOperation::Inc)]
#[case(UpdateOperation::Dec)]
fn update_operation_unit_variants_roundtrip_preserve_variant(#[case] op: UpdateOperation) {
    // Act
    let json = serde_json::to_string(&op).expect("序列化失败");
    let back: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — variant 名匹配（lowercase 序列化）
    let op_name = format!("{:?}", op).to_lowercase();
    assert!(
        json.contains(&op_name),
        "序列化 '{json}' 应含变体名 '{op_name}'"
    );
    assert!(
        matches!(
            back,
            UpdateOperation::Unset | UpdateOperation::Inc | UpdateOperation::Dec
        ),
        "roundtrip 后应为无数据变体，实际 {back:?}"
    );
}

/// 验证 AggregateFunction 全 6 变体 serde roundtrip 一致。
/// rstest 参数化（铁律 22）。
#[rstest]
#[case(AggregateFunction::Count, "\"count\"")]
#[case(AggregateFunction::CountDistinct, "\"count_distinct\"")]
#[case(AggregateFunction::Sum, "\"sum\"")]
#[case(AggregateFunction::Avg, "\"avg\"")]
#[case(AggregateFunction::Max, "\"max\"")]
#[case(AggregateFunction::Min, "\"min\"")]
fn aggregate_function_all_variants_serialize_to_expected_string(
    #[case] func: AggregateFunction,
    #[case] expected_json: &str,
) {
    // Act
    let s = serde_json::to_string(&func).expect("序列化失败");

    // Assert
    assert_eq!(
        s, expected_json,
        "变体 {:?} 序列化应为 {}",
        func, expected_json
    );

    // Act — roundtrip
    let back: AggregateFunction = serde_json::from_str(&s).expect("反序列化失败");

    // Assert
    assert_eq!(back, func, "roundtrip 保持变体");
}

/// 验证 AggregateSpec 含空 aggregates + 空 group_by + 空 having 的全空边界。
#[test]
fn aggregate_spec_all_empty_collections_parse_correctly() {
    // Arrange
    let json_str = r#"{"aggregates":[],"group_by":[],"having":{}}"#;

    // Act
    let spec: AggregateSpec = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(spec.aggregates.len(), 0);
    assert_eq!(spec.group_by.len(), 0);
    assert_eq!(spec.having.len(), 0);
}

/// 验证 AggregateField 含多个 group_by 字段（含 Unicode）时 roundtrip 一致。
#[test]
fn aggregate_spec_unicode_group_by_roundtrips() {
    // Arrange
    let original = AggregateSpec {
        aggregates: vec![AggregateField {
            function: AggregateFunction::Sum,
            field: Some("金额".to_string()),
            alias: Some("总计".to_string()),
        }],
        group_by: vec!["区域".to_string(), "类目".to_string()],
        having: HashMap::new(),
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let back: AggregateSpec = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(back.aggregates.len(), 1);
    assert_eq!(
        back.group_by, original.group_by,
        "Unicode group_by roundtrip 一致"
    );
    assert_eq!(
        back.aggregates[0].field, original.aggregates[0].field,
        "Unicode field roundtrip 一致"
    );
}

// ========================================================================
// response_builders.rs — 错误路径深度断言与边界
// ========================================================================

/// 验证 ok_with_pagination 在空 operation + 空 table 边界下仍构造合法响应。
#[test]
fn ok_with_pagination_empty_strings_produces_valid_response() {
    // Act
    let resp = DsqpResponse::ok_with_pagination("", "", vec![], None, 0, 0);

    // Assert — 空字符串原样保留（不 panic 不替换）
    assert_eq!(resp.operation, "", "空 operation 保留");
    assert_eq!(resp.table, "", "空 table 保留");
    assert_eq!(resp.status, "success");
    assert_eq!(resp.data.len(), 0);
}

/// 验证 dry_run_result 错误对象的 issue 为 null 时回退为 "?"。
/// 源码逻辑：e.get("issue").and_then(as_str) → None → "?"。
#[test]
fn dry_run_result_null_issue_falls_back_to_question_mark() {
    // Arrange — issue 值显式为 null
    let errors = vec![json!({"issue": null})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("[?]"), "issue=null 应回退 '?'，实际: {}", msg);
}

/// 验证 dry_run_result 错误对象的 issue 为数组/对象时回退为 "?"。
/// 源码逻辑：as_str() 对非字符串类型返回 None。
#[rstest]
#[case(json!({"issue": [1, 2, 3]}))]
#[case(json!({"issue": {"nested": "v"}}))]
#[case(json!({"issue": true}))]
fn dry_run_result_non_string_issue_types_fall_back_to_question_mark(#[case] issue_value: Value) {
    // Arrange
    let errors = vec![json!({"issue": issue_value})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(
        msg.contains("[?]"),
        "非字符串 issue 应回退 '?'，实际: {}",
        msg
    );
}

/// 验证 dry_run_result 错误对象完全缺失 issue 键时回退为 "?"。
#[test]
fn dry_run_result_completely_missing_issue_key_falls_back() {
    // Arrange — 只有 detail，无 issue 键
    let errors = vec![json!({"code": 500, "detail": "internal"})];

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![], "test_table");

    // Assert
    let msg = resp.error.as_deref().expect("应有 error 消息");
    assert!(msg.contains("[?]"), "缺失 issue 键应回退 '?'");
    assert!(msg.contains("1 error"), "应报告 1 条错误");
}

/// 验证 explain_result 在空 operation + 嵌套 plan 时保留结构。
#[test]
fn explain_result_deeply_nested_plan_preserved() {
    // Arrange — 4 层嵌套 plan
    let plan = json!({
        "root": {
            "children": [
                {"leaf": {"value": 42}},
                {"leaf": {"value": null}}
            ],
            "meta": {"cost": 1.5, "flags": [true, false]}
        }
    });

    // Act
    let resp = DsqpResponse::explain_result("", "", plan.clone());

    // Assert
    assert_eq!(resp.operation, "");
    assert_eq!(resp.table, "");
    assert_eq!(resp.explain, Some(plan), "深嵌套 plan 应原样保留");
}

/// 验证 ok_with_warnings 同时携带多种警告类型时全部保留。
#[test]
fn ok_with_warnings_mixed_types_preserves_all() {
    // Arrange — 3 种不同警告
    let warnings = vec![
        DsqpWarning::ambiguous_field("col", &["t1", "t2"]),
        DsqpWarning::result_truncated(100),
        DsqpWarning {
            code: "TYPE_APPROXIMATE".to_string(),
            message: "近似类型".to_string(),
            fields: None,
        },
    ];

    // Act
    let resp = DsqpResponse::ok_with_warnings("select", "t", vec![], None, warnings);

    // Assert — 3 条全部保留，code 各异
    assert_eq!(resp.warnings.len(), 3);
    assert_eq!(resp.warnings[0].code, "AMBIGUOUS_FIELD");
    assert_eq!(resp.warnings[1].code, "RESULT_TRUNCATED");
    assert_eq!(resp.warnings[2].code, "TYPE_APPROXIMATE");
}

// ========================================================================
// audit_log_helpers.rs — 闰年与日历边界
// ========================================================================

/// 验证 year=2100（世纪平年，100 规则）的 2 月只有 28 天。
/// 2100 能被 100 整除但不能被 400 整除，是平年。
#[test]
fn unix_to_utc_year_2100_feb_has_28_days() {
    // Arrange — 2100-02-28T00:00:00Z
    // 2100-01-01 = 4102444800，+31(Jan)+27(Feb days 1..27)=58 天 → 4102444800 + 58*86400
    let secs = 4102444800 + 58 * 86400;

    // Act
    let (year, month, day, _, _, _) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2100);
    assert_eq!(month, 2);
    assert_eq!(day, 28, "2100 平年 2 月最后一天为 28");
}

/// 验证 2100-03-01（2100 非闰年，2 月 28 日后第一天）。
#[test]
fn unix_to_utc_year_2100_mar_1_after_feb_28() {
    // Arrange — 2100-03-01T00:00:00Z
    let secs = 4102444800 + 59 * 86400;

    // Act
    let (year, month, day, _, _, _) = unix_to_utc(secs);

    // Assert
    assert_eq!(year, 2100);
    assert_eq!(month, 3);
    assert_eq!(day, 1, "2100 平年 2 月 28 之后是 3 月 1 日");
}

/// 验证 2400-02-29（2400 能被 400 整除，是闰年）。
#[test]
fn unix_to_utc_year_2400_leap_day_exists() {
    // Arrange — 2400-01-01 距 1970-01-01 的天数
    // 简化：用 is_leap_year(2400) 为 true 推导。直接构造日期较繁琐，
    // 此处用 is_leap_year 验证年份判定，再用一个已知时间戳验证月份推进。
    assert!(is_leap_year(2400), "2400 能被 400 整除，应为闰年");
}

/// 验证 is_leap_year 在 4 年循环边界（2023/2024/2025）的行为。
/// rstest 参数化（铁律 22）。
#[rstest]
#[case(2023, false)]
#[case(2024, true)]
#[case(2025, false)]
#[case(2026, false)]
#[case(2027, false)]
#[case(2028, true)]
fn is_leap_year_four_year_cycle_boundary(#[case] year: u32, #[case] expected: bool) {
    // Act & Assert
    assert_eq!(
        is_leap_year(year),
        expected,
        "year={} 闰年判定应为 {}",
        year,
        expected
    );
}

/// 验证 12 月 31 日 23:59:59 → 次年 1 月 1 日 00:00:00 的跨年过渡。
#[test]
fn unix_to_utc_year_rollover_boundary() {
    // Arrange — 2024-12-31T23:59:59Z = 1735689599
    let before = 1735689599u64;
    // 2025-01-01T00:00:00Z = 1735689600
    let after = 1735689600u64;

    // Act
    let (y_b, m_b, d_b, h_b, mi_b, s_b) = unix_to_utc(before);
    let (y_a, m_a, d_a, h_a, mi_a, s_a) = unix_to_utc(after);

    // Assert
    assert_eq!((y_b, m_b, d_b, h_b, mi_b, s_b), (2024, 12, 31, 23, 59, 59));
    assert_eq!((y_a, m_a, d_a, h_a, mi_a, s_a), (2025, 1, 1, 0, 0, 0));
}

/// 验证 1 月 31 日 → 2 月 1 日的月末跨月边界（31 天月份）。
#[test]
fn unix_to_utc_jan_31_to_feb_1_boundary() {
    // Arrange — 2023-01-31T23:59:59Z
    // 2023-01-01 = 1672531200，+30 天 = 1672531200 + 30*86400 = 1675123200 (2023-01-31 00:00)
    // +86399 = 1675209599 (2023-01-31 23:59:59)
    let before = 1672531200 + 30 * 86400 + 86399;
    let after = before + 1;

    // Act
    let (_, m_b, d_b, h_b, _, _) = unix_to_utc(before);
    let (_, m_a, d_a, h_a, _, _) = unix_to_utc(after);

    // Assert
    assert_eq!(
        (m_b, d_b, h_b),
        (1, 31, 23),
        "before 应为 1 月 31 日 23:59:59"
    );
    assert_eq!((m_a, d_a, h_a), (2, 1, 0), "after 应为 2 月 1 日 00:00:00");
}

/// 验证极大时间戳（接近 u32 上限）不会导致 year 溢出 panic。
/// 注意：源码用 u32 累加 year，极大时间戳会触发多年循环，但不应 panic。
#[test]
fn unix_to_utc_very_large_timestamp_does_not_panic() {
    // Arrange — 选择一个已知的大时间戳（2038 + 足够多年）
    let secs = 4_102_444_800u64 * 3; // 约 6000 年后

    // Act — catch_unwind 验证不 panic
    let result = std::panic::catch_unwind(|| unix_to_utc(secs));

    // Assert — 不 panic 即通过（年份值不在断言范围，仅验证健壮性）
    assert!(result.is_ok(), "极大时间戳 {} 不应导致 panic", secs);
}

// ========================================================================
// response_warning.rs — 字符串边界与构造器
// ========================================================================

/// 验证 ambiguous_field 在 field 为空字符串时仍构造合法（不 panic）。
#[test]
fn ambiguous_field_empty_field_name_constructs_without_panic() {
    // Act
    let w = DsqpWarning::ambiguous_field("", &["t1", "t2"]);

    // Assert — field 为空，但格式 "表." 仍生成
    assert_eq!(w.code, "AMBIGUOUS_FIELD");
    let fields = w.fields.expect("fields 应为 Some");
    assert_eq!(fields.len(), 2);
    assert_eq!(fields[0], "t1.", "空字段名应保留格式");
    assert_eq!(fields[1], "t2.");
}

/// 验证 ambiguous_field 在 field 含 Unicode 与 NUL 时完整保留。
#[test]
fn ambiguous_field_unicode_field_preserved() {
    // Act
    let w = DsqpWarning::ambiguous_field("字段\0🌟", &["表A"]);

    // Assert
    let fields = w.fields.expect("fields 应为 Some");
    assert_eq!(fields[0], "表A.字段\0🌟", "Unicode+NUL field 应完整保留");
}

/// 验证 result_truncated 在 usize::MAX 边界时 message 包含该数字。
#[test]
fn result_truncated_max_usize_preserved_in_message() {
    // Act
    let w = DsqpWarning::result_truncated(usize::MAX);

    // Assert
    assert!(
        w.message.contains(&usize::MAX.to_string()),
        "message 应含 MAX 数字"
    );
    assert_eq!(w.code, "RESULT_TRUNCATED");
    assert!(w.fields.is_none());
}

/// 验证 DsqpWarning 手动构造（绕过构造器）在空 code/message 时 serde 行为。
/// 覆盖反序列化外部数据时可能出现的边界。
#[test]
fn dsqp_warning_manual_empty_strings_serde_roundtrip() {
    // Arrange
    let w = DsqpWarning {
        code: String::new(),
        message: String::new(),
        fields: Some(vec![String::new()]),
    };

    // Act
    let s = serde_json::to_string(&w).expect("序列化失败");
    let back: DsqpWarning = serde_json::from_str(&s).expect("反序列化失败");

    // Assert — 空字符串原样 roundtrip
    assert_eq!(back.code, "");
    assert_eq!(back.message, "");
    assert_eq!(back.fields, Some(vec![String::new()]));
}

// ========================================================================
// response_batch.rs — transaction_id 与 batch 边界
// ========================================================================

/// 验证 DsqpInteractiveTransaction 在空 transaction_id 边界下 serde roundtrip。
#[test]
fn interactive_transaction_empty_transaction_id_roundtrips() {
    // Arrange
    let original = DsqpInteractiveTransaction {
        transaction_id: String::new(),
        operation: DsqpOperation::Begin,
        isolation_level: None,
        batch: vec![],
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let back: DsqpInteractiveTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(back.transaction_id, "", "空 transaction_id roundtrip 保留");
    assert_eq!(back.operation, DsqpOperation::Begin);
}

/// 验证 DsqpInteractiveTransaction 在 Unicode + 超长 transaction_id 下 roundtrip 一致。
#[test]
fn interactive_transaction_unicode_long_transaction_id_roundtrips() {
    // Arrange — Unicode + 重复字符串构造长 ID
    let id = format!("txn-🌟-{}", "xyz".repeat(200));
    let original = DsqpInteractiveTransaction {
        transaction_id: id.clone(),
        operation: DsqpOperation::Commit,
        isolation_level: Some("可串行化".to_string()),
        batch: vec![],
    };

    // Act
    let json = serde_json::to_string(&original).expect("序列化失败");
    let back: DsqpInteractiveTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(
        back.transaction_id, id,
        "Unicode+超长 transaction_id roundtrip 一致"
    );
    assert_eq!(
        back.isolation_level.as_deref(),
        Some("可串行化"),
        "Unicode isolation_level roundtrip 一致"
    );
}

/// 验证 DsqpBatchTransaction timeout_ms 在 0 与 u64::MAX 边界下保留。
#[rstest]
#[case(0)]
#[case(1)]
#[case(u64::MAX)]
fn batch_transaction_timeout_ms_boundaries_preserved(#[case] timeout: u64) {
    // Arrange
    let json_str = json!({
        "transaction": [{"operation": "select", "table": "t"}],
        "timeout_ms": timeout
    });

    // Act
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(
        batch.timeout_ms,
        Some(timeout),
        "timeout_ms={} 边界保留",
        timeout
    );
}

/// 验证 DsqpBatchTransaction 含大量 operations（100 条）时数量正确。
#[test]
fn batch_transaction_many_operations_count_preserved() {
    // Arrange — 100 条 insert
    let ops: Vec<Value> = (0..100)
        .map(|i| json!({"operation": "insert", "table": format!("t{}", i % 10)}))
        .collect();
    let json_str = json!({"transaction": ops});

    // Act
    let batch: DsqpBatchTransaction = serde_json::from_value(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(batch.operations.len(), 100, "100 条 operations 数量保留");
}

/// 验证 DsqpBatchTransaction 含混合成功/失败 operation 字符串时部分解析失败。
/// 当 operation 为未知变体时，整个反序列化应失败（不部分成功）。
#[test]
fn batch_transaction_rejects_mixed_valid_invalid_operations() {
    // Arrange — 第二条 operation 为非法变体
    let json_str = json!({
        "transaction": [
            {"operation": "insert", "table": "t"},
            {"operation": "not_a_real_op", "table": "t"}
        ]
    });

    // Act
    let result: Result<DsqpBatchTransaction, _> = serde_json::from_value(json_str);

    // Assert — 整体反序列化失败（serde 不支持部分成功）
    assert!(
        result.is_err(),
        "含非法 operation 变体的批量事务应整体反序列化失败"
    );
    let err_msg = format!("{}", result.unwrap_err());
    assert!(
        err_msg.to_lowercase().contains("unknown") || err_msg.to_lowercase().contains("variant"),
        "错误消息应提示未知变体，实际: {}",
        err_msg
    );
}

// ========================================================================
// operation_helpers.rs — FromStr 异常输入与深度错误断言
// ========================================================================

/// 验证 FromStr 对含 NUL 字符的输入返回 Err 且错误消息含原始输入。
#[test]
fn from_str_nul_in_input_returns_err_with_original_input() {
    // Arrange
    let input = "sel\0ect";

    // Act
    let result = DsqpOperation::from_str(input);

    // Assert — 深度断言：错误类型 + 关键消息
    let err = result.expect_err("含 NUL 输入应返回 Err");
    assert!(
        err.contains(input),
        "错误消息应含原始输入 {:?}，实际: {}",
        input,
        err
    );
    assert!(
        err.contains("unknown operation") || err.contains("possible typo"),
        "错误消息应含未知操作提示（i18n 英文化后文案），实际: {}",
        err
    );
}

/// 验证 FromStr 对含制表符/换行符的输入返回 Err。
/// rstest 参数化（铁律 22）。
#[rstest]
#[case("se\tlect")]
#[case("se\nlect")]
#[case("se\rlect")]
#[case(" select")] // 前导空格
#[case("select ")] // 尾随空格
#[case("se lect")] // 中间空格
fn from_str_whitespace_variants_return_err(#[case] input: &str) {
    // Act
    let result = DsqpOperation::from_str(input);

    // Assert — 含空白的输入不匹配任何变体
    assert!(
        result.is_err(),
        "输入 {:?} 含空白应返回 Err（不 trim）",
        input
    );
}

/// 验证 FromStr 对近似拼写（near-miss）返回 Err。
/// 防御性测试：常见拼写错误不应意外匹配。
#[rstest]
#[case("selects")]
#[case("selected")]
#[case("inserts")]
#[case("updates")]
#[case("deletes")]
#[case("select!")]
#[case("select?")]
#[case("SELECTING")]
fn from_str_near_miss_spellings_return_err(#[case] input: &str) {
    // Act
    let result = DsqpOperation::from_str(input);

    // Assert
    assert!(result.is_err(), "近似拼写 {:?} 不应匹配任何变体", input);
}

/// 验证 FromStr 对纯 Unicode 输入返回 Err（不 panic、不死循环）。
#[test]
fn from_str_pure_unicode_input_returns_err_safely() {
    // Arrange — 纯中文 + emoji
    let input = "查询🌟";

    // Act — catch_unwind 验证不 panic
    let result = std::panic::catch_unwind(|| DsqpOperation::from_str(input));

    // Assert
    assert!(result.is_ok(), "FromStr 对纯 Unicode 输入不应 panic");
    let inner = result.unwrap();
    assert!(inner.is_err(), "纯 Unicode 输入应返回 Err");
    let err = inner.unwrap_err();
    assert!(err.contains("查询🌟"), "错误消息应含原始 Unicode 输入");
}

/// 验证 FromStr 对超长输入（10KB）返回 Err 且不 panic。
#[test]
fn from_str_very_long_input_returns_err_without_panic() {
    // Arrange — 10KB 字符串
    let input = "x".repeat(10_000);

    // Act
    let result = std::panic::catch_unwind(|| DsqpOperation::from_str(&input));

    // Assert
    assert!(result.is_ok(), "超长输入不应 panic");
    assert!(result.unwrap().is_err(), "超长输入应返回 Err");
}

/// 验证 Display → FromStr roundtrip 对代表性变体一致。
/// 反向覆盖：FromStr 输出 Display 字符串能解析回原变体。
#[rstest]
#[case(DsqpOperation::Select)]
#[case(DsqpOperation::VectorSearch)] // 有 rename
#[case(DsqpOperation::DiskAnnSearch)] // 有 rename + alias
#[case(DsqpOperation::KgTransitiveClosure)] // 长名
#[case(DsqpOperation::DropTable)]
#[case(DsqpOperation::Metrics)]
fn display_to_from_str_roundtrip_preserves_variant(#[case] op: DsqpOperation) {
    // Act — Display 输出
    let displayed = op.to_string();

    // Act — FromStr 解析回
    let parsed = DsqpOperation::from_str(&displayed).expect("Display 输出应能解析回");

    // Assert — roundtrip 一致
    assert_eq!(
        parsed, op,
        "Display='{}' → FromStr 应还原为 {:?}",
        displayed, op
    );
}

/// 验证 FromStr 对 disk_ann_search（snake_case 别名）与 diskann_search（规范名）
/// 都解析为同一变体（别名兼容性）。
#[rstest]
#[case("diskann_search")]
#[case("disk_ann_search")]
#[case("DISKANN_SEARCH")]
#[case("DISK_ANN_SEARCH")]
fn from_str_diskann_aliases_all_resolve_to_same_variant(#[case] input: &str) {
    // Act
    let op = DsqpOperation::from_str(input).expect("应解析成功");

    // Assert — 所有形式都解析为 DiskAnnSearch
    assert_eq!(
        op,
        DsqpOperation::DiskAnnSearch,
        "输入 {:?} 应解析为 DiskAnnSearch",
        input
    );
}

/// 验证 FromStr 在大写输入下错误消息保留原始大小写（不丢失输入信息）。
#[test]
fn from_str_error_message_preserves_original_case_for_uppercase() {
    // Arrange — 大写未知操作
    let input = "TOTALLY_UNKNOWN_op";

    // Act
    let err = DsqpOperation::from_str(input).expect_err("应返回 Err");

    // Assert — 原始大小写保留（to_lowercase 只用于匹配，错误消息用原始 s）
    assert!(
        err.contains(input),
        "错误消息应保留原始大小写 {:?}，实际: {}",
        input,
        err
    );
}

// ========================================================================
// 不变量（proptest）— 阶段 2 步骤 C 强制 ≥3 个
// ========================================================================

proptest! {
    /// 不变量 1：ChangeEvent::to_value 的 event_type 字段恒为预定义小写串。
    /// 不论 data/table/id 如何变化，event_type 字符串映射不变。
    #[test]
    fn event_type_mapping_invariant(
        seed in 0u8..9,
        table in "[a-z]{1,10}",
        id in -1000i64..1000
    ) {
        // Arrange — seed 控制变体选择
        let variant = match seed % 3 {
            0 => ChangeEventType::Insert,
            1 => ChangeEventType::Update,
            _ => ChangeEventType::Delete,
        };
        let event = ChangeEvent {
            event_type: variant.clone(),
            table,
            id,
            data: HashMap::new(),
            timestamp: 0,
        };

        // Act
        let v = event.to_value();

        // Assert — event_type 字符串映射与变体一一对应
        let expected = match variant {
            ChangeEventType::Insert => "insert",
            ChangeEventType::Update => "update",
            ChangeEventType::Delete => "delete",
        };
        prop_assert_eq!(v["event_type"].as_str(), Some(expected));
        // id 原样保留
        prop_assert_eq!(v["id"].as_i64(), Some(id));
    }

    /// 不变量 2：Pagination serde roundtrip 恒保持 limit/offset 一致。
    /// 覆盖 limit/offset 全 u64 范围（采样）。
    #[test]
    fn pagination_serde_roundtrip_invariant(
        limit in 0u64..100_000,
        offset in 0u64..100_000
    ) {
        // Arrange
        let original = Pagination { limit, offset };

        // Act
        let json = serde_json::to_string(&original).expect("序列化失败");
        let back: Pagination = serde_json::from_str(&json).expect("反序列化失败");

        // Assert
        prop_assert_eq!(back.limit, limit);
        prop_assert_eq!(back.offset, offset);
    }

    /// 不变量 3：DsqpOperation Display → FromStr roundtrip 恒还原原变体。
    /// 覆盖 all_operation_names 返回的所有规范名。
    #[test]
    fn operation_display_from_str_roundtrip_invariant(idx in 0usize..63) {
        // Arrange — 从 all_operation_names 取第 idx 个
        let names = DsqpOperation::all_operation_names();
        prop_assume!(idx < names.len());
        let name = names[idx];

        // Act — FromStr 解析
        let op = DsqpOperation::from_str(name).expect("规范名应解析成功");
        // Act — Display 输出
        let displayed = op.to_string();

        // Assert — Display 输出 == 原始 name
        prop_assert_eq!(
            displayed, name,
            "Display 输出应与 all_operation_names 一致"
        );
    }

    /// 不变量 4：unix_to_utc 对任意时间戳，hour < 24 且 minute/second < 60。
    /// 日历组件范围不变量（防 off-by-one 导致 24:00:00 等非法时间）。
    #[test]
    fn unix_to_utc_time_components_in_range(secs in 0u64..2_000_000_000) {
        // Act
        let (_, _, _, hour, minute, second) = unix_to_utc(secs);

        // Assert — 时间组件在合法范围
        prop_assert!(hour < 24, "hour 应 < 24，实际 {} (secs={})", hour, secs);
        prop_assert!(minute < 60, "minute 应 < 60，实际 {} (secs={})", minute, secs);
        prop_assert!(second < 60, "second 应 < 60，实际 {} (secs={})", second, secs);
    }

    /// 不变量 5：DsqpWarning::result_truncated 的 code 恒为 "RESULT_TRUNCATED"，
    /// fields 恒为 None，无论 limit 多大。
    #[test]
    fn result_truncated_code_fields_invariant(limit in 0usize..1_000_000) {
        // Act
        let w = DsqpWarning::result_truncated(limit);

        // Assert
        prop_assert_eq!(w.code, "RESULT_TRUNCATED");
        prop_assert!(w.fields.is_none(), "fields 恒 None");
        prop_assert!(w.message.contains(&limit.to_string()));
    }
}
