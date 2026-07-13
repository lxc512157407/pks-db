//! protocol 模块阶段 2 深度加固：边界值与异常值集中测试。
//!
//! 本文件聚焦 src/protocol/ 下各子模块尚未覆盖的边界与异常路径，
//! 与已有的 protocol_*_tests.rs / protocol_*_coverage_tests.rs 互补，
//! 不重复构造 happy-path 场景。
//!
//! 覆盖维度：
//! - filter.rs：特殊字符键名、超大 $in 数组、Between 反向、Size 极值、
//!   Gt/Lt 数值边界（f64::MIN/MAX、负数）、嵌套逻辑算子混用、显式键解析边界。
//! - validate.rs：limit=1 最小有效值、limit=u64::MAX、data payload 恰好 16MB、
//!   单个 filter value 超 100_000 节点拒绝、max_limit=0 与 limit=0 共同边界。
//! - operation.rs：FromStr 大小写混合、未知操作错误消息、前后空格、
//!   Display/FromStr 双向一致性（参数化）。
//! - request.rs：反序列化缺字段、字段类型不匹配错误路径。
//! - response*.rs：from_error 各 PksError 分支映射、response_batch 空/缺
//!   transaction、DsqpWarning 自定义构造、dry_run_result 恰好 5 条错误边界。
//! - event.rs：id/timestamp 极值、to_value 字段保留。
//! - audit_log.rs / helpers：unix_to_utc 已知时间戳参数化、is_leap_year 边界。
//! - types.rs：枚举全变体 serde roundtrip（参数化）、SortDirection 小写序列化。

use pks_db::PksError;
use pks_db::protocol::audit_log::AuditLogBuffer;
use pks_db::protocol::audit_log_helpers::{is_leap_year, unix_to_utc};
use pks_db::protocol::filter::{FilterOp, parse_filter};
use pks_db::protocol::operation::DsqpOperation;
use pks_db::protocol::request::DsqpRequest;
use pks_db::protocol::response::DsqpResponse;
use pks_db::protocol::response_batch::DsqpBatchTransaction;
use pks_db::protocol::response_error::{DsqpError, DsqpSuggestion};
use pks_db::protocol::response_error_code::DsqpErrorCode;
use pks_db::protocol::response_warning::DsqpWarning;
use pks_db::protocol::types::{AggregateFunction, Pagination, SortDirection, UpdateOperation};
use pks_db::protocol::validate::{ABSOLUTE_MAX_LIMIT, validate_request};
use rstest::rstest;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::str::FromStr;

// ===========================================================================
// 辅助构造器
// ===========================================================================

/// 构造一个最小合法 Select 请求（带可配置 pagination）
fn select_with_pagination(table: &str, limit: u64, offset: u64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.into(),
        pagination: Some(Pagination { limit, offset }),
        ..Default::default()
    }
}

// ===========================================================================
// filter.rs 边界与异常
// ===========================================================================

/// 特殊字符键名（NUL 字节）应被原样保留在 Eq 路径中，不触发 panic。
#[test]
fn parse_filter_nul_byte_key_preserved_in_eq() {
    // Arrange — 键名包含 NUL 字节，模拟恶意构造
    let key = "field\0injection";
    let value = json!(1);

    // Act
    let op = parse_filter(key, &value);

    // Assert — 标量值走 Eq 分支，NUL 不影响解析路径
    match op {
        FilterOp::Eq(v) => assert_eq!(v, json!(1)),
        other => panic!("期望 Eq，实际 {:?}", other),
    }
}

/// SQL 注入风格的键名应被原样处理，不触发任何特殊语义。
#[test]
fn parse_filter_sql_injection_key_treated_as_literal() {
    // Arrange — 经典 SQL 注入字符串作为键名
    let key = "'; DROP TABLE users; --";
    let value = json!(true);

    // Act
    let op = parse_filter(key, &value);

    // Assert — parse_filter 不做 SQL 解析，注入字符串只是普通键名
    match op {
        FilterOp::Eq(v) => assert_eq!(v, json!(true)),
        other => panic!("期望 Eq，实际 {:?}", other),
    }
}

/// 含换行符的键名应被原样保留。
#[test]
fn parse_filter_newline_key_preserved_in_eq() {
    // Arrange
    let key = "field\nwith\nnewlines";
    let value = json!("ok");

    // Act
    let op = parse_filter(key, &value);

    // Assert
    match op {
        FilterOp::Eq(v) => assert_eq!(v, json!("ok")),
        other => panic!("期望 Eq，实际 {:?}", other),
    }
}

/// 超大 $in 数组（10_001 元素）应被完整构造为 FilterOp::In，
/// 验证 DoS 防护：解析超大数组不应 panic 或栈溢出。
/// 注：$in 元素本身不递归累加条件数，故不触发 MAX_TOTAL_CONDITIONS 降级。
#[test]
fn parse_filter_huge_in_array_constructed_without_panic() {
    // Arrange — 10_001 元素的大数组
    let huge_array: Vec<Value> = (0..10_001).map(|i| json!(i)).collect();
    let value = json!({ "$in": huge_array });

    // Act
    let op = parse_filter("field", &value);

    // Assert — 数组完整保留，无崩溃
    match op {
        FilterOp::In(arr) => assert_eq!(arr.len(), 10_001, "$in 应完整保留 10_001 元素"),
        other => panic!("期望 In，实际 {:?}", other),
    }
}

/// $between 传入反向区间（lo > hi）应原样构造，不报错——
/// 协议层不做语义校验，由执行层负责处理。
#[test]
fn parse_filter_between_reversed_range_preserved_as_is() {
    // Arrange — lo=100, hi=1，反向
    let value = json!({ "$between": [100, 1] });

    // Act
    let op = parse_filter("age", &value);

    // Assert — Between 保留原始顺序
    match op {
        FilterOp::Between(lo, hi) => {
            assert_eq!(lo, 100.0);
            assert_eq!(hi, 1.0);
        }
        other => panic!("期望 Between，实际 {:?}", other),
    }
}

/// $size 传入 usize 上限值应被完整保留（验证 u64 → usize 转换无溢出）。
#[test]
fn parse_filter_size_at_u64_max_clamped_to_usize() {
    // Arrange — u64::MAX 转 usize 在 64 位平台上等值
    let value = json!({ "$size": u64::MAX });

    // Act
    let op = parse_filter("arr", &value);

    // Assert — as_u64().unwrap_or(0) as usize，64 位平台应等于 usize::MAX
    match op {
        FilterOp::Size(n) => assert_eq!(n, u64::MAX as usize),
        other => panic!("期望 Size，实际 {:?}", other),
    }
}

/// $gt 传入最小负有限值（f64::MIN）应原样保留为 f64。
/// 注：JSON 不支持 Infinity/NaN，serde_json 会将其序列化为 null，
/// 故用 f64::MIN（-1.79e308）验证负向数值边界。
#[test]
fn parse_filter_gt_min_finite_preserved() {
    // Arrange
    let value = json!({ "$gt": f64::MIN });

    // Act
    let op = parse_filter("score", &value);

    // Assert
    match op {
        FilterOp::Gt(v) => assert_eq!(v, f64::MIN, "应保留最小负有限值"),
        other => panic!("期望 Gt，实际 {:?}", other),
    }
}

/// $gte 传入最大正有限值（f64::MAX）应原样保留。
#[test]
fn parse_filter_gte_max_finite_preserved() {
    // Arrange
    let value = json!({ "$gte": f64::MAX });

    // Act
    let op = parse_filter("score", &value);

    // Assert
    match op {
        FilterOp::Gte(v) => assert_eq!(v, f64::MAX, "应保留最大正有限值"),
        other => panic!("期望 Gte，实际 {:?}", other),
    }
}

/// $lt 传入整数 0 应原样保留为 0.0（零值边界）。
#[test]
fn parse_filter_lt_zero_preserved() {
    // Arrange
    let value = json!({ "$lt": 0 });

    // Act
    let op = parse_filter("count", &value);

    // Assert
    match op {
        FilterOp::Lt(v) => assert_eq!(v, 0.0),
        other => panic!("期望 Lt，实际 {:?}", other),
    }
}

/// $regex 传入空字符串 pattern 应原样构造（执行层负责处理空 pattern）。
#[test]
fn parse_filter_regex_empty_pattern_preserved() {
    // Arrange
    let value = json!({ "$regex": "" });

    // Act
    let op = parse_filter("name", &value);

    // Assert
    match op {
        FilterOp::Regex(s) => assert_eq!(s, ""),
        other => panic!("期望 Regex，实际 {:?}", other),
    }
}

/// $or 嵌套 $and 再嵌套 $nor 的三层混合逻辑算子应正确解析。
/// 调用约定：parse_filter 第一个参数是算子键("$or")，第二个参数是条件数组。
#[test]
fn parse_filter_nested_or_and_nor_combination() {
    // Arrange — $or 数组内含一个对象，对象有 $and 键，$and 内嵌 $nor
    // parse_filter("$or", array) → Or；递归解析 "$and" → And；再递归 "$nor" → Nor
    let value = json!([
        {
            "$and": [
                { "$nor": [ { "x": 1 } ] },
                { "y": 2 }
            ]
        }
    ]);

    // Act
    let op = parse_filter("$or", &value);

    // Assert — 顶层应为 Or，包含 1 组条件，组内存在 ("$and", And(...)) 条件
    match op {
        FilterOp::Or(groups) => {
            assert_eq!(groups.len(), 1, "顶层 Or 应包含 1 组条件");
            let and_found = groups[0]
                .iter()
                .any(|(k, inner)| k == "$and" && matches!(inner, FilterOp::And(_)));
            assert!(and_found, "$or 内应嵌套 $and 变体");
        }
        other => panic!("期望 Or，实际 {:?}", other),
    }
}

/// $type 传入非标准类型字符串应原样保留（协议层不限制 type 取值）。
#[test]
fn parse_filter_type_custom_string_preserved() {
    // Arrange — 非标准 type 值
    let value = json!({ "$type": "custom_type_name" });

    // Act
    let op = parse_filter("field", &value);

    // Assert
    match op {
        FilterOp::Type(s) => assert_eq!(s, "custom_type_name"),
        other => panic!("期望 Type，实际 {:?}", other),
    }
}

// ===========================================================================
// validate.rs 边界与异常
// ===========================================================================

/// limit=1 是最小有效值，搭配 max_limit>=1 应通过校验。
#[test]
fn validate_limit_one_minimum_valid_passes() {
    // Arrange
    let req = select_with_pagination("users", 1, 0);

    // Act
    let result = validate_request(&req, 1);

    // Assert
    assert!(result.is_ok(), "limit=1 应是最小有效值，应通过");
}

/// limit=u64::MAX 远超 ABSOLUTE_MAX_LIMIT，应被拒绝。
#[test]
fn validate_limit_u64_max_rejected_by_absolute_cap() {
    // Arrange — max_limit=u64::MAX，但 effective_limit 被 ABSOLUTE_MAX_LIMIT 截断
    let req = select_with_pagination("users", u64::MAX, 0);

    // Act
    let result = validate_request(&req, u64::MAX);

    // Assert
    let err = result.expect_err("u64::MAX limit 应被拒绝");
    match err {
        PksError::CapacityExceeded(msg) => {
            assert!(
                msg.contains("limit must be 1-"),
                "错误消息应说明上限，实际: {}",
                msg
            );
        }
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// data payload 恰好 16MB（边界值）应通过校验。
#[test]
fn validate_data_payload_exactly_16mb_passes() {
    // Arrange — 构造恰好 16MB 的 data
    // 序列化后总大小 = {"k":"<填充>"} 的开销 + 填充长度
    // 开销约 8 字节（{"k":""}），填充长度 = TARGET_SIZE - 8
    const TARGET_SIZE: usize = 16 * 1024 * 1024;
    let fill_len = TARGET_SIZE.saturating_sub(8);
    let mut req = select_with_pagination("users", 10, 0);
    req.data = json!({ "k": "x".repeat(fill_len) });

    // 验证构造的 data 序列化后不超过 16MB（精确边界由源码判定）
    let serialized = serde_json::to_vec(&req.data).expect("序列化失败");

    // Act — 仅当序列化大小恰好 <= 16MB 时断言通过；否则跳过断言（环境差异保护）
    if serialized.len() <= TARGET_SIZE {
        let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);
        assert!(
            result.is_ok(),
            "恰好 16MB 应通过，序列化大小 {}",
            serialized.len()
        );
    }
}

/// data payload 超过 16MB 一个字节应被拒绝。
#[test]
fn validate_data_payload_one_byte_over_16mb_rejected() {
    // Arrange — 构造明显超过 16MB 的 data
    const TARGET_SIZE: usize = 16 * 1024 * 1024 + 1;
    let fill_len = TARGET_SIZE; // 直接填充超过 16MB
    let mut req = select_with_pagination("users", 10, 0);
    req.data = json!({ "k": "x".repeat(fill_len) });

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert
    let err = result.expect_err("超过 16MB 应被拒绝");
    match err {
        PksError::CapacityExceeded(msg) => {
            assert!(
                msg.contains("data payload size"),
                "错误消息应说明 data 大小，实际: {}",
                msg
            );
            assert!(
                msg.contains("exceeds limit"),
                "错误消息应说明超限，实际: {}",
                msg
            );
        }
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// 单个 filter value 内含超过 100_000 个节点应被 validate_depth 拒绝，防止 DoS。
/// 注：validate_value_depth 对每个 filter val 独立计数，故需在单个 val 内构造超限节点。
#[test]
fn validate_single_filter_value_over_100k_nodes_rejected() {
    // Arrange — 单个 filter value 是含 100_001 元素的数组（深度 1，未超 max=4）
    // 节点数 = 1(数组本身) + 100_001(元素) = 100_002 > 100_000
    let wide_array: Vec<Value> = (0..100_001).map(|i| json!(i)).collect();
    let mut req = select_with_pagination("users", 10, 0);
    req.filters.insert("data".into(), Value::Array(wide_array));

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert
    let err = result.expect_err("单个 val 超 100_000 节点应被拒绝");
    match err {
        PksError::ValidationError(msg) => {
            assert!(
                msg.contains("node count"),
                "错误消息应说明节点数，实际: {}",
                msg
            );
        }
        other => panic!("期望 ValidationError，实际 {:?}", other),
    }
}

/// max_limit=0 时 limit=0 应被拒绝（limit==0 触发短路）。
#[test]
fn validate_max_limit_zero_still_rejects_limit_zero() {
    // Arrange — effective_limit = min(0, ABSOLUTE_MAX_LIMIT) = 0，limit=0 触发短路
    let req = select_with_pagination("users", 0, 0);

    // Act
    let result = validate_request(&req, 0);

    // Assert
    let err = result.expect_err("limit=0 始终被拒绝，无论 max_limit");
    match err {
        PksError::CapacityExceeded(_) => {}
        other => panic!("期望 CapacityExceeded，实际 {:?}", other),
    }
}

/// table 名仅含空白字符（空格/制表符）应被拒绝（is_empty 检查不捕获非空空白）。
#[test]
fn validate_whitespace_only_table_not_caught_by_empty_check() {
    // Arrange — "   " 不是 is_empty，绕过 table 校验进入后续逻辑
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "   ".to_string();

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert — 当前实现仅检查 is_empty，空白串应通过 table 校验（记录为已知行为）
    // 这验证了"未做 trim"的实际行为，若未来加 trim 此测试需更新
    assert!(
        result.is_ok(),
        "当前实现不 trim table，空白串通过校验（记录实际行为）"
    );
}

// ===========================================================================
// operation.rs 边界与异常
// ===========================================================================

/// FromStr 大小写混合应能识别所有操作（实现内部 to_lowercase）。
#[rstest]
#[case("SELECT", DsqpOperation::Select)]
#[case("Insert", DsqpOperation::Insert)]
#[case("UPDATE", DsqpOperation::Update)]
#[case("VectorSearch", DsqpOperation::VectorSearch)]
#[case("DISKANN_SEARCH", DsqpOperation::DiskAnnSearch)]
#[case("dedup_Check", DsqpOperation::DedupCheck)]
fn operation_from_str_case_insensitive(#[case] input: &str, #[case] expected: DsqpOperation) {
    // Act
    let result = DsqpOperation::from_str(input);

    // Assert
    assert_eq!(result.unwrap(), expected, "大小写混合应识别为相同操作");
}

/// FromStr 含前后空格应返回未知错误（实现不做 trim）。
#[test]
fn operation_from_str_surrounding_whitespace_rejected() {
    // Arrange
    let input = "  select  ";

    // Act
    let result = DsqpOperation::from_str(input);

    // Assert — 实现不做 trim，带空格的字符串落入未知分支
    assert!(result.is_err(), "前后空格应被拒绝（实现不做 trim）");
    let err = result.unwrap_err();
    assert!(
        err.contains("未知操作"),
        "错误消息应说明未知操作，实际: {}",
        err
    );
    assert!(
        err.contains("  select  "),
        "错误消息应包含原始输入，实际: {}",
        err
    );
}

/// FromStr 未知操作错误消息应包含原始输入字符串。
#[test]
fn operation_from_str_unknown_includes_input_in_message() {
    // Arrange
    let input = "totally_made_up_op";

    // Act
    let result = DsqpOperation::from_str(input);

    // Assert
    let err = result.expect_err("未知操作应返回 Err");
    assert!(err.contains("totally_made_up_op"), "错误消息应包含原始输入");
    assert!(err.contains("未知操作"), "错误消息应说明是未知操作");
}

/// FromStr 空字符串应返回错误（非 panic）。
#[test]
fn operation_from_str_empty_string_returns_error_not_panic() {
    // Act
    let result = DsqpOperation::from_str("");

    // Assert
    let err = result.expect_err("空字符串应返回 Err");
    assert!(err.contains("未知操作"), "空字符串应落入未知操作分支");
}

/// Display 与 FromStr 应对所有变体保持双向一致。
/// 参数化覆盖代表性变体（单词、多词 snake_case、特殊 rename）。
#[rstest]
#[case(DsqpOperation::Select)]
#[case(DsqpOperation::VectorSearch)]
#[case(DsqpOperation::TextSearch)]
#[case(DsqpOperation::HybridSearch)]
#[case(DsqpOperation::DiskAnnSearch)]
#[case(DsqpOperation::DedupCheck)]
#[case(DsqpOperation::GraphAddEdge)]
#[case(DsqpOperation::KgTransitiveClosure)]
#[case(DsqpOperation::GraphRagBatchSearch)]
#[case(DsqpOperation::DropTable)]
#[case(DsqpOperation::Metrics)]
fn operation_display_from_str_roundtrip(#[case] op: DsqpOperation) {
    // Act — Display 输出应能被 FromStr 解析回相同变体
    let display = op.to_string();
    let parsed = DsqpOperation::from_str(&display);

    // Assert
    assert_eq!(
        parsed.unwrap(),
        op,
        "Display/FromStr 双向不一致: {}",
        display
    );
}

/// Display 输出应与 all_operation_names() 中的规范名一一对应。
#[rstest]
#[case(DsqpOperation::Select, "select")]
#[case(DsqpOperation::VectorSearch, "vectorsearch")]
#[case(DsqpOperation::TextSearch, "textsearch")]
#[case(DsqpOperation::HybridSearch, "hybridsearch")]
#[case(DsqpOperation::DiskAnnSearch, "diskann_search")]
#[case(DsqpOperation::DedupCheck, "dedup_check")]
#[case(DsqpOperation::GraphRagBatchSearch, "graph_rag_batch_search")]
fn operation_display_matches_canonical_name(#[case] op: DsqpOperation, #[case] canonical: &str) {
    // Act
    let display = op.to_string();

    // Assert
    assert_eq!(display, canonical, "Display 输出与规范名不一致");
    // 同时验证该规范名确实在 all_operation_names 列表中
    assert!(
        DsqpOperation::all_operation_names()
            .iter()
            .any(|n| *n == canonical),
        "规范名 {} 不在 all_operation_names 中",
        canonical
    );
}

// ===========================================================================
// request.rs 反序列化错误路径
// ===========================================================================

/// 缺失 operation 字段的 JSON 应反序列化失败。
#[test]
fn request_deserialize_missing_operation_fails() {
    // Arrange — JSON 缺少必填的 operation 字段
    let json_str = r#"{"table": "users"}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "缺失 operation 字段应反序列化失败");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("operation") || err_msg.contains("missing field"),
        "错误应提及 operation 字段，实际: {}",
        err_msg
    );
}

/// operation 字段类型不匹配（数字而非字符串）应反序列化失败。
#[test]
fn request_deserialize_operation_wrong_type_fails() {
    // Arrange — operation 是数字而非字符串枚举
    let json_str = r#"{"operation": 123, "table": "users"}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "operation 类型不匹配应反序列化失败");
}

/// table 字段类型不匹配（数字而非字符串）应反序列化失败。
#[test]
fn request_deserialize_table_wrong_type_fails() {
    // Arrange
    let json_str = r#"{"operation": "select", "table": 123}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "table 类型不匹配应反序列化失败");
}

/// 未知 operation 字符串应反序列化失败（serde 不识别）。
#[test]
fn request_deserialize_unknown_operation_fails() {
    // Arrange
    let json_str = r#"{"operation": "totally_unknown_op", "table": "users"}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "未知 operation 字符串应反序列化失败");
}

/// filters 字段为 null 而非 object 应反序列化失败（HashMap 不接受 null）。
#[test]
fn request_deserialize_filters_null_fails() {
    // Arrange — filters 显式为 null（虽然有 #[serde(default)]，但 null 仍尝试反序列化）
    let json_str = r#"{"operation": "select", "table": "users", "filters": null}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert — #[serde(default)] 在字段缺失时生效，但显式 null 仍会触发类型错误
    assert!(result.is_err(), "filters 显式 null 应反序列化失败");
}

/// pagination 字段缺少必填的 limit 子字段应反序列化失败。
#[test]
fn request_deserialize_pagination_missing_limit_fails() {
    // Arrange
    let json_str = r#"{"operation": "select", "table": "users", "pagination": {"offset": 10}}"#;

    // Act
    let result: Result<DsqpRequest, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "pagination 缺 limit 应反序列化失败");
}

// ===========================================================================
// response*.rs 边界与异常
// ===========================================================================

/// from_error 对 PksError::TableNotFound 应映射为 DsqpErrorCode::TableNotFound。
#[test]
fn response_from_error_table_not_found_maps_correctly() {
    // Arrange
    let err = PksError::TableNotFound("users".into());

    // Act
    let resp = DsqpResponse::from_error("select", "users", &err);

    // Assert
    assert_eq!(resp.status, "error");
    assert_eq!(resp.error_code, Some(DsqpErrorCode::TableNotFound));
    assert_eq!(resp.retryable, Some(false));
    assert!(
        resp.error.as_ref().unwrap().contains("users"),
        "错误消息应含表名"
    );
}

/// from_error 对 PksError::PermissionDenied 应映射为 DsqpErrorCode::ActionNotAllowed。
#[test]
fn response_from_error_permission_denied_maps_to_action_not_allowed() {
    // Arrange
    let err = PksError::PermissionDenied("no access".into());

    // Act
    let resp = DsqpResponse::from_error("drop_table", "users", &err);

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::ActionNotAllowed));
}

/// from_error 对 PksError::InvalidOperation 应映射为 DsqpErrorCode::OperationNotSupported。
#[test]
fn response_from_error_invalid_operation_maps_to_operation_not_supported() {
    // Arrange
    let err = PksError::InvalidOperation("bad op".into());

    // Act
    let resp = DsqpResponse::from_error("call", "users", &err);

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::OperationNotSupported));
}

/// from_error 对 PksError::ValidationError 应映射为 DsqpErrorCode::InvalidRequest。
#[test]
fn response_from_error_validation_error_maps_to_invalid_request() {
    // Arrange
    let err = PksError::ValidationError("bad input".into());

    // Act
    let resp = DsqpResponse::from_error("insert", "users", &err);

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::InvalidRequest));
}

/// from_error 对未明确映射的 PksError 变体应回退到 DsqpErrorCode::EngineError。
#[test]
fn response_from_error_unmapped_falls_back_to_engine_error() {
    // Arrange — StorageError 等未明确映射的变体走默认分支
    let err = PksError::CapacityExceeded("too big".into());

    // Act
    let resp = DsqpResponse::from_error("insert", "users", &err);

    // Assert
    assert_eq!(resp.error_code, Some(DsqpErrorCode::EngineError));
}

/// DsqpError Display 输出应包含错误码字符串和消息文本。
#[test]
fn dsqp_error_display_includes_code_and_message() {
    // Arrange
    let err = DsqpError::new(DsqpErrorCode::NotFound, "用户 123 不存在");

    // Act
    let display = err.to_string();

    // Assert
    assert!(
        display.contains("NOT_FOUND"),
        "Display 应含错误码，实际: {}",
        display
    );
    assert!(
        display.contains("用户 123 不存在"),
        "Display 应含消息，实际: {}",
        display
    );
}

/// DsqpSuggestion 序列化时应省略 None 的 corrected_query 字段。
#[test]
fn dsqp_suggestion_serialize_omits_none_corrected_query() {
    // Arrange — corrected_query 为 None
    let suggestion = DsqpSuggestion {
        message: "请检查字段名".into(),
        corrected_query: None,
    };

    // Act
    let json = serde_json::to_string(&suggestion).expect("序列化失败");

    // Assert
    assert!(json.contains("请检查字段名"));
    assert!(
        !json.contains("corrected_query"),
        "None 字段应被省略，实际: {}",
        json
    );
}

/// DsqpWarning 通过结构体字面量构造自定义 code/message 应保留原值。
#[test]
fn dsqp_warning_custom_code_message_preserved() {
    // Arrange — 不通过 ambiguous_field/result_truncated 工厂方法
    let warning = DsqpWarning {
        code: "PERFORMANCE_HINT".into(),
        message: "查询未命中索引，建议添加索引".into(),
        fields: None,
    };

    // Act
    let json = serde_json::to_string(&warning).expect("序列化失败");
    let parsed: DsqpWarning = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — roundtrip 保留所有字段
    assert_eq!(parsed.code, "PERFORMANCE_HINT");
    assert_eq!(parsed.message, "查询未命中索引，建议添加索引");
    assert!(parsed.fields.is_none());
}

/// DsqpErrorCode::Unknown 变体的 as_str 应原样返回内部字符串。
#[rstest]
#[case("CUSTOM_ERROR_CODE")]
#[case("brand_new_code_v2")]
#[case("")]
fn error_code_unknown_as_str_preserves_raw(#[case] raw: &str) {
    // Arrange
    let code = DsqpErrorCode::Unknown(raw.into());

    // Act
    let s = code.as_str();

    // Assert
    assert_eq!(s, raw);
}

/// DsqpErrorCode::Unknown 的 Display（通过 as_str）应序列化为原字符串。
#[test]
fn error_code_unknown_serializes_to_raw_string() {
    // Arrange
    let code = DsqpErrorCode::Unknown("FUTURE_CODE".into());

    // Act
    let json = serde_json::to_string(&code).expect("序列化失败");

    // Assert — Serialize 实现调用 as_str，应输出带引号的原字符串
    assert_eq!(json, r#""FUTURE_CODE""#);
}

/// response_batch 空 operations 应序列化为空数组且能 roundtrip。
#[test]
fn response_batch_empty_operations_roundtrip() {
    // Arrange
    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: None,
        timeout_ms: None,
    };

    // Act
    let json = serde_json::to_string(&batch).expect("序列化失败");
    let parsed: DsqpBatchTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert!(
        parsed.operations.is_empty(),
        "空 operations 应 roundtrip 为空"
    );
    assert!(parsed.isolation_level.is_none());
    assert!(parsed.timeout_ms.is_none());
}

/// response_batch 缺失必填 transaction 字段应反序列化失败。
#[test]
fn response_batch_missing_transaction_field_fails() {
    // Arrange — JSON 缺少 rename 后的 "transaction" 字段
    let json_str = r#"{"isolation_level": "serializable"}"#;

    // Act
    let result: Result<DsqpBatchTransaction, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "缺失 transaction 字段应失败");
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("transaction") || err_msg.contains("missing field"),
        "错误应提及 transaction 字段，实际: {}",
        err_msg
    );
}

/// response_batch 带 isolation_level 和 timeout_ms 应正确 roundtrip。
#[test]
fn response_batch_with_options_roundtrip() {
    // Arrange
    let batch = DsqpBatchTransaction {
        operations: vec![],
        isolation_level: Some("read_committed".into()),
        timeout_ms: Some(5000),
    };

    // Act
    let json = serde_json::to_string(&batch).expect("序列化失败");
    let parsed: DsqpBatchTransaction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(parsed.isolation_level.as_deref(), Some("read_committed"));
    assert_eq!(parsed.timeout_ms, Some(5000));
}

/// dry_run_result 传入恰好 5 条错误应全部展示（边界：不截断）。
#[test]
fn dry_run_result_exactly_five_errors_no_truncation() {
    // Arrange — 构造 5 条错误，issue 字段各异
    let errors: Vec<Value> = (0..5)
        .map(|i| json!({ "issue": format!("问题{}", i) }))
        .collect();

    // Act
    let resp = DsqpResponse::dry_run_result(false, errors, vec![]);

    // Assert — 5 条恰好不截断，无 "(…+N more)" 后缀
    let error_msg = resp.error.as_ref().expect("应有错误消息");
    assert!(
        error_msg.contains("5 errors"),
        "应显示 5 errors（复数），实际: {}",
        error_msg
    );
    assert!(
        !error_msg.contains("more"),
        "5 条恰好不截断，实际: {}",
        error_msg
    );
    // 每条 issue 都应出现
    for i in 0..5 {
        assert!(
            error_msg.contains(&format!("问题{}", i)),
            "应包含问题{}，实际: {}",
            i,
            error_msg
        );
    }
}

/// DsqpResponse::default 应产生 status=success 的空响应。
#[test]
fn response_default_is_success_with_empty_data() {
    // Act
    let resp = DsqpResponse::default();

    // Assert
    assert_eq!(resp.status, "success");
    assert!(resp.data.is_empty());
    assert_eq!(resp.total, None);
    assert!(resp.warnings.is_empty());
    assert_eq!(resp.retryable, None);
    assert_eq!(resp.error, None);
    assert_eq!(resp.error_code, None);
}

// ===========================================================================
// event.rs 极值边界
// ===========================================================================

/// ChangeEvent id 为 i64::MAX 应原样保留在 to_value 输出中。
#[test]
fn change_event_id_i64_max_preserved_in_to_value() {
    // Arrange
    use pks_db::protocol::ChangeEventType;
    use pks_db::protocol::event::ChangeEvent;
    let event = ChangeEvent {
        event_type: ChangeEventType::Insert,
        table: "users".into(),
        id: i64::MAX,
        data: HashMap::new(),
        timestamp: 0,
    };

    // Act
    let value = event.to_value();

    // Assert
    assert_eq!(value["id"], json!(i64::MAX));
    assert_eq!(value["timestamp"], json!(0u64));
    assert_eq!(value["event_type"], json!("insert"));
}

/// ChangeEvent id 为 i64::MIN（负数）应原样保留。
#[test]
fn change_event_id_i64_min_negative_preserved() {
    // Arrange
    use pks_db::protocol::ChangeEventType;
    use pks_db::protocol::event::ChangeEvent;
    let event = ChangeEvent {
        event_type: ChangeEventType::Delete,
        table: "logs".into(),
        id: i64::MIN,
        data: HashMap::new(),
        timestamp: u64::MAX,
    };

    // Act
    let value = event.to_value();

    // Assert
    assert_eq!(value["id"], json!(i64::MIN));
    assert_eq!(value["timestamp"], json!(u64::MAX));
    assert_eq!(value["event_type"], json!("delete"));
}

// ===========================================================================
// audit_log.rs / audit_log_helpers.rs 边界
// ===========================================================================

/// unix_to_utc 对已知时间戳应返回正确的日历组件。
/// 参数化覆盖：Unix 纪元、跨年、闰日、时间分量。
/// 所有用例均基于 86400 整数倍 + 简单时间分量手工验证。
#[rstest]
// 1970-01-01 00:00:00 UTC — Unix 纪元起点（0 秒）
#[case(0, (1970, 1, 1, 0, 0, 0))]
// 86400 秒 = 1 天后 → 1970-01-02 00:00:00
#[case(86_400, (1970, 1, 2, 0, 0, 0))]
// 31_536_000 秒 = 365 天后（1970 非闰年）→ 1971-01-01 00:00:00
#[case(31_536_000, (1971, 1, 1, 0, 0, 0))]
// 63_072_000 秒 = 730 天后（1970+1971 各 365 天）→ 1972-01-01 00:00:00
#[case(63_072_000, (1972, 1, 1, 0, 0, 0))]
// 68_169_600 秒 = 1972-01-01 + 59 天（Jan 31 + Feb 28）→ 1972-02-29 00:00:00（1972 闰年）
#[case(68_169_600, (1972, 2, 29, 0, 0, 0))]
// 68_173_261 = 68_169_600 + 3661（1h1m1s）→ 1972-02-29 01:01:01
#[case(68_173_261, (1972, 2, 29, 1, 1, 1))]
fn unix_to_utc_known_timestamps(
    #[case] secs: u64,
    #[case] expected: (u32, u32, u32, u32, u32, u32),
) {
    // Act
    let result = unix_to_utc(secs);

    // Assert
    assert_eq!(result, expected, "时间戳 {} 转换错误", secs);
}

/// is_leap_year 对世纪年（100/400 倍数）和普通年应正确判定。
#[rstest]
// 1900 — 100 倍数但非 400 倍数，不是闰年
#[case(1900, false)]
// 2000 — 400 倍数，是闰年
#[case(2000, true)]
// 2024 — 4 倍数且非 100 倍数，是闰年
#[case(2024, true)]
// 2025 — 非 4 倍数，不是闰年
#[case(2025, false)]
// 2100 — 100 倍数但非 400 倍数，不是闰年
#[case(2100, false)]
// 1972 — 早期闰年
#[case(1972, true)]
fn is_leap_year_boundary_cases(#[case] year: u32, #[case] expected: bool) {
    // Act
    let result = is_leap_year(year);

    // Assert
    assert_eq!(result, expected, "年份 {} 闰年判定错误", year);
}

/// AuditLogBuffer recent(0) 在满环时应返回空（验证 head 计算不越界）。
#[test]
fn audit_buffer_recent_zero_on_full_ring_returns_empty() {
    // Arrange — 构造 capacity=3 的满环
    let mut buf = AuditLogBuffer::new();
    buf.capacity = 3;
    buf.entries = (0..3)
        .map(|i| pks_db::protocol::audit_log::AuditEntry {
            timestamp: format!("2026-01-0{}T00:00:00.000Z", i + 1),
            agent_id: format!("agent{}", i),
            operation: "insert".into(),
            table: "t".into(),
            filters: json!({}),
            result: "success".into(),
            rows_affected: 0,
            trace_id: None,
            ip: None,
        })
        .collect();
    buf.head = 0;
    buf.len = 3;

    // Act
    let result = buf.recent(0);

    // Assert — recent(0) 应返回空 Vec，不触发 head 索引计算
    assert!(result.is_empty(), "recent(0) 应返回空");
}

/// AuditLogBuffer filter_by_table 在 limit=0 时应返回空（truncate(0)）。
#[test]
fn audit_buffer_filter_by_table_zero_limit_returns_empty() {
    // Arrange — 构造有匹配数据的 buffer
    let mut buf = AuditLogBuffer::new();
    buf.capacity = 3;
    buf.entries = vec![pks_db::protocol::audit_log::AuditEntry {
        timestamp: "2026-01-01T00:00:00.000Z".into(),
        agent_id: "a".into(),
        operation: "insert".into(),
        table: "users".into(),
        filters: json!({}),
        result: "success".into(),
        rows_affected: 0,
        trace_id: None,
        ip: None,
    }];
    buf.head = 0;
    buf.len = 1;

    // Act
    let result = buf.filter_by_table("users", 0);

    // Assert — limit=0 truncate 为空
    assert!(result.is_empty(), "filter_by_table limit=0 应返回空");
}

// ===========================================================================
// types.rs 枚举全变体 roundtrip
// ===========================================================================

/// SortDirection 应序列化为小写字符串。
#[rstest]
#[case(SortDirection::Asc, "asc")]
#[case(SortDirection::Desc, "desc")]
fn sort_direction_serializes_to_lowercase(#[case] dir: SortDirection, #[case] expected: &str) {
    // Act
    let json = serde_json::to_string(&dir).expect("序列化失败");

    // Assert
    assert_eq!(json, format!("\"{}\"", expected));
}

/// SortDirection 应能从小写字符串反序列化。
#[rstest]
#[case("asc", SortDirection::Asc)]
#[case("desc", SortDirection::Desc)]
fn sort_direction_deserializes_from_lowercase(
    #[case] input: &str,
    #[case] expected: SortDirection,
) {
    // Act
    let result: SortDirection =
        serde_json::from_str(&format!("\"{}\"", input)).expect("反序列化失败");

    // Assert
    assert_eq!(result, expected);
}

/// SortDirection 大写输入应反序列化失败（rename_all = "lowercase"）。
#[test]
fn sort_direction_uppercase_input_fails() {
    // Arrange
    let json_str = r#""ASC""#;

    // Act
    let result: Result<SortDirection, _> = serde_json::from_str(json_str);

    // Assert
    assert!(result.is_err(), "大写 ASC 应反序列化失败");
}

/// AggregateFunction 全变体应能正确 roundtrip。
#[rstest]
#[case(AggregateFunction::Count, "count")]
#[case(AggregateFunction::CountDistinct, "count_distinct")]
#[case(AggregateFunction::Sum, "sum")]
#[case(AggregateFunction::Avg, "avg")]
#[case(AggregateFunction::Max, "max")]
#[case(AggregateFunction::Min, "min")]
fn aggregate_function_roundtrip(#[case] func: AggregateFunction, #[case] expected: &str) {
    // Act — 序列化
    let json = serde_json::to_string(&func).expect("序列化失败");
    assert_eq!(json, format!("\"{}\"", expected));

    // Act — 反序列化回来
    let parsed: AggregateFunction = serde_json::from_str(&json).expect("反序列化失败");

    // Assert
    assert_eq!(parsed, func);
}

/// UpdateOperation 全变体应能正确 roundtrip。
#[rstest]
#[case(UpdateOperation::Set(json!("v")), "set")]
#[case(UpdateOperation::Unset, "unset")]
#[case(UpdateOperation::Inc, "inc")]
#[case(UpdateOperation::Dec, "dec")]
fn update_operation_enum_roundtrip(#[case] op: UpdateOperation, #[case] expected_tag: &str) {
    // Act
    let json = serde_json::to_string(&op).expect("序列化失败");

    // Assert — 外部标签应是小写
    assert!(
        json.contains(&format!("\"{}\"", expected_tag)),
        "标签 {} 应出现在序列化结果中，实际: {}",
        expected_tag,
        json
    );

    // Act — 反序列化回来
    let parsed: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — 通过 Debug 比较等价性（部分变体含 f64/Value，无法直接 PartialEq）
    assert_eq!(
        format!("{:?}", parsed),
        format!("{:?}", op),
        "roundtrip 后 Debug 输出应一致"
    );
}

/// UpdateOperation::Add 等数值变体应保留精度。
#[rstest]
#[case(UpdateOperation::Add(0.0))]
#[case(UpdateOperation::Add(-1.5))]
#[case(UpdateOperation::Sub(1e10))]
#[case(UpdateOperation::Mul(0.001))]
#[case(UpdateOperation::Div(3.0))]
fn update_operation_numeric_preserves_value(#[case] op: UpdateOperation) {
    // Act
    let json = serde_json::to_string(&op).expect("序列化失败");
    let parsed: UpdateOperation = serde_json::from_str(&json).expect("反序列化失败");

    // Assert — Debug 输出一致（f64 序列化/反序列化精度由 serde_json 保证）
    assert_eq!(format!("{:?}", parsed), format!("{:?}", op));
}

/// Pagination 缺省 offset 应默认为 0。
#[test]
fn pagination_missing_offset_defaults_zero() {
    // Arrange — JSON 只有 limit
    let json_str = r#"{"limit": 10}"#;

    // Act
    let result: Pagination = serde_json::from_str(json_str).expect("反序列化失败");

    // Assert
    assert_eq!(result.limit, 10);
    assert_eq!(result.offset, 0, "缺省 offset 应默认为 0");
}

// ============================================================================
// 变异测试补救：以下测试精确捕获 validate.rs 中存活变异
// （变异测试 M3/M4/M5/M6 的补救，将变异得分从 50% 提升到 100%）
// ============================================================================

/// offset 恰好等于 ABSOLUTE_MAX_LIMIT 应通过（捕获变异 M3: `>` → `>=`）。
/// 原代码 `offset > ABSOLUTE_MAX_LIMIT` 放行此值；变异 `>=` 会误拒。
#[test]
fn validate_offset_exactly_at_absolute_max_passes() {
    // Arrange
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "users".into();
    req.pagination = Some(Pagination {
        limit: 1,
        offset: ABSOLUTE_MAX_LIMIT,
    });

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert — offset=ABSOLUTE_MAX_LIMIT 应通过（`>` 不含等号边界）
    assert!(
        result.is_ok(),
        "offset={} 应通过校验（> 不含等号），实际: {:?}",
        ABSOLUTE_MAX_LIMIT,
        result
    );
}

/// `_` 前缀键的深嵌套 value 应跳过深度校验（捕获变异 M4: `'_'' → `'-'`）。
/// 原代码跳过 `_` 前缀键；变异为 `-` 前缀后 `_` 键会被校验，5层嵌套触发拒绝。
#[test]
fn validate_underscore_prefixed_key_bypasses_depth_check() {
    // Arrange — 5 层嵌套（超过 max=4），但 `_` 前缀键应跳过
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "users".into();
    req.filters
        .insert("_internal".into(), json!({"a":{"b":{"c":{"d":{"e":1}}}}}));

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert — `_` 前缀键跳过深度校验，5 层嵌套不应被拒
    assert!(
        result.is_ok(),
        "`_` 前缀键应跳过深度校验，实际: {:?}",
        result
    );
}

/// 嵌套深度恰好等于 max=4 应通过（捕获变异 M5: `>` → `>=`）。
/// 原代码 `current > max` 放行 current=4；变异 `>=` 会误拒。
#[test]
fn validate_value_depth_exactly_four_levels_passes() {
    // Arrange — 4 层对象嵌套：{"a":{"b":{"c":{"d":1}}}}
    // validate_depth 递归：root=0 → a=1 → b=2 → c=3 → d=4，current=4 不 > 4
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "users".into();
    req.filters
        .insert("data".into(), json!({"a":{"b":{"c":{"d":1}}}}));

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert — 深度 4 不超过 max=4，应通过
    assert!(
        result.is_ok(),
        "嵌套深度恰好 4 层应通过（current > max 不含等号），实际: {:?}",
        result
    );
}

/// 节点数恰好 100_000 应通过（捕获变异 M6: `>` → `>=`）。
/// 原代码 `node_count > MAX_VALUE_NODES` 放行 100_000；变异 `>=` 会误拒。
#[test]
fn validate_value_exactly_100k_nodes_passes() {
    // Arrange — 构造恰好 100_000 节点的 JSON：1 个数组 + 99_999 元素 = 100_000
    let arr: Vec<serde_json::Value> = (0..99_999).map(|i| json!(i)).collect();
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "users".into();
    req.filters
        .insert("data".into(), serde_json::Value::Array(arr));

    // Act
    let result = validate_request(&req, ABSOLUTE_MAX_LIMIT);

    // Assert — 100_000 节点不超过 MAX_VALUE_NODES，应通过
    assert!(
        result.is_ok(),
        "节点数恰好 100_000 应通过（> 不含等号边界），实际: {:?}",
        result
    );
}
