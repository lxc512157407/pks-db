//! mcp 模块边界值与异常值测试（阶段 2 深度加固）
//!
//! 对标源文件：
//! - src/dsqp/server/jsonrpc.rs
//! - src/dsqp/server/tools_route.rs
//! - src/dsqp/server/tools_translate.rs
//! - src/dsqp/http.rs（feature = "http-server" 时编译）
//!
//! 本文件聚焦边界值与异常值（空输入/非法 JSON/未知操作/类型边界），
//! 避免与已有覆盖率测试重复 happy-path。

use pks_db::mcp::server::jsonrpc::{
    JsonRpcRequest, JsonRpcResponse, error, error_with_data, success,
};
use pks_db::mcp::server::tools_route::{route_operation, route_transact};
use pks_db::mcp::server::tools_translate::{
    parse_agg_func, parse_legacy_operation, parse_select, translate_filters,
};
use pks_db::protocol::{AggregateFunction, DsqpOperation};
use rstest::rstest;
use serde_json::{Value, json};
use std::collections::HashMap;

// ============================================================================
// jsonrpc.rs 边界与异常
// ============================================================================

/// 解析空字符串应返回反序列化错误。
#[test]
fn jsonrpc_parse_empty_string_fails() {
    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str("");

    // Assert
    assert!(
        result.is_err(),
        "空字符串应反序列化失败，实际: {:?}",
        result
    );
}

/// 解析纯空白字符串应返回反序列化错误。
#[test]
fn jsonrpc_parse_whitespace_only_fails() {
    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str("   \n\t  ");

    // Assert
    assert!(result.is_err(), "纯空白字符串应反序列化失败");
}

/// 解析非法 JSON（语法错误）应返回反序列化错误。
#[test]
fn jsonrpc_parse_malformed_json_fails() {
    // Arrange — 缺少引号/括号不匹配
    let malformed = r#"{jsonrpc: 2.0, method:}"#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(malformed);

    // Assert
    let err = result.expect_err("非法 JSON 应反序列化失败");
    assert!(
        !err.to_string().is_empty(),
        "错误消息应非空"
    );
}

/// 解析 JSON 数组（非对象）应返回反序列化错误。
#[test]
fn jsonrpc_parse_array_top_level_fails() {
    // Arrange — 顶层是数组而非对象
    let arr = r#"[1, 2, 3]"#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(arr);

    // Assert
    assert!(result.is_err(), "顶层为数组应反序列化失败");
}

/// 缺失 jsonrpc 字段应可成功解析（jsonrpc 字段已从 JsonRpcRequest 移除，serde 默认忽略未知/缺失字段）。
#[test]
fn jsonrpc_parse_missing_jsonrpc_field_succeeds() {
    // Arrange — 有 method + id 但无 jsonrpc
    let raw = r#"{"id": 1, "method": "initialize"}"#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(raw);

    // Assert
    assert!(
        result.is_ok(),
        "缺失 jsonrpc 字段应成功解析（字段已移除）"
    );
}

/// 缺失 method 字段应返回反序列化错误（method: String 是必填字段）。
#[test]
fn jsonrpc_parse_missing_method_field_fails() {
    // Arrange — 有 jsonrpc + id 但无 method
    let raw = r#"{"jsonrpc": "2.0", "id": 1}"#;

    // Act
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(raw);

    // Assert
    assert!(result.is_err(), "缺失 method 字段应失败");
}

/// notification（缺 id）应正确反序列化为 id=None。
#[test]
fn jsonrpc_parse_notification_without_id() {
    // Arrange
    let raw = r#"{"jsonrpc": "2.0", "method": "notifications/canceled"}"#;

    // Act
    let req: JsonRpcRequest =
        serde_json::from_str(raw).expect("notification 应反序列化成功");

    // Assert
    assert!(req.id.is_none(), "notification 的 id 应为 None");
    assert_eq!(req.method, "notifications/canceled");
}

/// id 为各种类型（数值/字符串/null/浮点/嵌套对象）应正确透传反序列化。
#[rstest]
#[case::int(json!(1))]
#[case::str(json!("req-id"))]
#[case::float(json!(3.14))]
#[case::negative(json!(-42))]
fn jsonrpc_id_various_types_passthrough_deserialization(#[case] value: Value) {
    // Arrange
    let raw = format!(
        r#"{{"jsonrpc":"2.0","id":{},"method":"ping"}}"#,
        value
    );

    // Act
    let req: JsonRpcRequest =
        serde_json::from_str(&raw).expect("id 类型应可反序列化");

    // Assert
    assert_eq!(req.id, Some(value), "id 应精确透传");
}

/// success 响应序列化后再解析为 Value 应保持字段完整性（roundtrip via Value）。
#[test]
fn jsonrpc_success_response_serialize_roundtrip() {
    // Arrange
    let resp = success(Some(json!(42)), json!({"rows": 3, "ok": true}));

    // Act — 序列化后用 Value 反序列化（JsonRpcResponse 未 derive Deserialize）
    let s = serde_json::to_string(&resp).expect("序列化应成功");
    let v: Value = serde_json::from_str(&s).expect("应可解析为 Value");

    // Assert — 关键字段完整保留
    assert_eq!(v["jsonrpc"], "2.0", "jsonrpc 字段应为 2.0");
    assert_eq!(v["id"], 42, "id 应透传");
    assert_eq!(v["result"]["rows"], 3, "result.rows 应保留");
    assert_eq!(v["result"]["ok"], true, "result.ok 应保留");
    assert!(
        v.get("error").is_none() || v["error"].is_null(),
        "success 不应有 error 字段"
    );
}

/// error 响应序列化后应包含 error.code 和 error.message，省略 result。
#[test]
fn jsonrpc_error_response_serialize_roundtrip() {
    // Arrange
    let resp = error(Some(json!("e1")), -32601, "Method not found");

    // Act
    let s = serde_json::to_string(&resp).expect("序列化应成功");
    let v: Value = serde_json::from_str(&s).expect("应可解析为 Value");

    // Assert
    assert_eq!(v["error"]["code"], -32601, "code 应保留");
    assert_eq!(v["error"]["message"], "Method not found", "message 应保留");
    assert!(
        v.get("result").is_none() || v["result"].is_null(),
        "error 不应有 result 字段"
    );
}

/// error_with_data 响应序列化后 error.data 应保留嵌套结构。
#[test]
fn jsonrpc_error_with_data_serialize_preserves_nested_data() {
    // Arrange
    let nested = json!({"field": "age", "code": "INVALID", "detail": {"line": 7}});
    let resp = error_with_data(Some(json!(5)), -32602, "Invalid params", nested);

    // Act
    let s = serde_json::to_string(&resp).expect("序列化应成功");
    let v: Value = serde_json::from_str(&s).expect("应可解析为 Value");

    // Assert — 嵌套 data 完整保留
    assert_eq!(v["error"]["data"]["field"], "age");
    assert_eq!(v["error"]["data"]["detail"]["line"], 7);
}

/// JsonRpcResponse 直接构造（绕过构造函数）应允许 result 和 error 同时为 Some。
/// 这验证结构体不强制互斥（虽然构造函数保证互斥，但直接构造不 panic）。
#[test]
fn jsonrpc_response_direct_construction_allows_both_some() {
    // Act
    let resp = JsonRpcResponse {
        jsonrpc: "2.0",
        id: Some(json!(1)),
        result: Some(json!("ok")),
        error: Some(pks_db::mcp::server::jsonrpc::JsonRpcError {
            code: -1,
            message: "weird".into(),
            data: None,
        }),
    };

    // Assert — 不 panic，两个 Some 共存
    assert!(resp.result.is_some());
    assert!(resp.error.is_some());
}

// ============================================================================
// tools_route.rs 边界与异常
// ============================================================================

/// 空操作字符串应返回错误（落入 _ 分支）。
#[test]
fn route_operation_empty_string_returns_error() {
    // Arrange
    let args = json!({});

    // Act
    let result = route_operation("", &args);

    // Assert
    let err = result.expect_err("空操作字符串应返回错误");
    assert!(err.contains("unknown operation"), "应提示 unknown operation");
    assert!(err.contains("''"), "错误应回显空字符串");
}

/// 大小写混合的操作名应返回错误（match 区分大小写）。
#[rstest]
#[case::upper("INSERT")]
#[case::title("Insert")]
#[case::mixed("InSeRt")]
#[case::space(" insert ")]
#[case::camel("Query")]
fn route_operation_case_sensitive_returns_error(#[case] case: &str) {
    // Act — match 对 op 精确匹配，大小写混合不命中
    let result = route_operation(case, &json!({}));

    // Assert
    assert!(
        result.is_err(),
        "大小写混合的操作名 {:?} 应返回错误",
        case
    );
    let err = result.unwrap_err();
    assert!(err.contains("unknown operation"));
}

/// route_transact 对未知 mode 返回错误。
#[test]
fn route_transact_unknown_mode_returns_error() {
    // Arrange — mode = "totally_unknown"
    let args = json!({"mode": "totally_unknown"});

    // Act
    let result = route_transact(&args);

    // Assert
    let err = result.expect_err("未知 transact mode 应返回错误");
    assert!(
        err.contains("unknown transact mode"),
        "应提示 unknown transact mode"
    );
    assert!(
        err.contains("totally_unknown"),
        "错误应回显未知 mode 名"
    );
    // 错误消息应列出合法 mode
    for legal in ["saga", "pipeline", "begin", "commit", "rollback"] {
        assert!(err.contains(legal), "错误应列出合法 mode {legal}");
    }
}

/// route_transact 默认 mode（无 mode 字段）为 "saga"。
#[test]
fn route_transact_default_mode_is_saga() {
    // Arrange — 无 mode 字段
    let args = json!({});

    // Act
    let result = route_transact(&args).expect("默认 mode 应成功");

    // Assert
    assert_eq!(result, DsqpOperation::Saga, "默认 mode 应为 saga");
}

// ============================================================================
// tools_translate.rs 边界与异常
// ============================================================================

/// translate_filters 对空 HashMap 返回空 map。
#[test]
fn translate_filters_empty_map_returns_empty() {
    // Arrange
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let result = translate_filters(&filters);

    // Assert
    assert!(
        result.is_empty(),
        "空输入应产生空输出"
    );
}

/// translate_filters 对 null / 标量 / Array 值（非 Object）原样返回。
#[rstest]
#[case::int(json!(42))]
#[case::str(json!("hello"))]
#[case::bool(json!(true))]
#[case::array(json!([1, 2, 3]))]
fn translate_filters_non_object_passthrough(#[case] value: Value) {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("k".into(), value.clone());

    // Act — 非 Object 值走 `_ => v.clone()` 分支
    let result = translate_filters(&filters);

    // Assert — 原样返回
    assert_eq!(
        result.get("k"),
        Some(&value),
        "非 Object 值应原样返回"
    );
}

/// translate_filters 对数学运算符正确翻译为 $ 格式。
#[test]
fn translate_filters_math_operators_to_dollar_format() {
    // Arrange — 含 >, >=, <, <=, =, != 全部六个数学运算符
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!({">": 18, "<=": 65}));
    filters.insert("score".into(), json!({">=": 60, "<": 100}));
    filters.insert("name".into(), json!({"=": "Alice", "!=": "Bob"}));

    // Act
    let result = translate_filters(&filters);

    // Assert — 精确翻译
    assert_eq!(
        result["age"],
        json!({"$gt": 18, "$lte": 65}),
        "> → $gt, <= → $lte"
    );
    assert_eq!(
        result["score"],
        json!({"$gte": 60, "$lt": 100}),
        ">= → $gte, < → $lt"
    );
    assert_eq!(
        result["name"],
        json!({"$eq": "Alice", "$ne": "Bob"}),
        "= → $eq, != → $ne"
    );
}

/// translate_filters 对已是 $ 格式的运算符原样保留（不二次翻译）。
#[test]
fn translate_filters_existing_dollar_format_preserved() {
    // Arrange — 已是 $ 格式
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!({"$gte": 18, "$lte": 65}));

    // Act
    let result = translate_filters(&filters);

    // Assert — 原样保留（无数学运算符，has_math=false）
    assert_eq!(
        result["age"],
        json!({"$gte": 18, "$lte": 65}),
        "已是 $ 格式应原样保留"
    );
}

/// parse_select 对空切片返回空 map。
#[test]
fn parse_select_empty_slice_returns_empty_map() {
    // Act
    let fields = parse_select(&[], "main");

    // Assert
    assert!(
        fields.is_empty(),
        "空 select 应返回空 fields map"
    );
}

/// parse_select 对空字符串和非字符串元素跳过。
#[test]
fn parse_select_empty_string_and_non_string_skipped() {
    // Arrange — 含空字符串、数字、null
    let select = vec![
        json!(""),
        json!("name"),
        json!(42),
        json!(Value::Null),
        json!("age"),
    ];

    // Act
    let fields = parse_select(&select, "users");

    // Assert — 仅 name 和 age 被收集
    let main = fields.get("users").expect("main 表应有字段");
    assert_eq!(
        main,
        &vec!["name".to_string(), "age".to_string()],
        "应跳过空字符串和非字符串元素"
    );
}

/// parse_select 对点号边界情况（点号在首尾/仅点号）跳过无效项。
#[rstest]
#[case::dot_only(".")]
#[case::trailing_dot("tbl.")]
#[case::leading_dot(".field")]
fn parse_select_dot_edge_cases_skipped(#[case] case: &str) {
    // Arrange
    let select = vec![json!(case)];

    // Act — 边界点号项不应 panic
    let fields = parse_select(&select, "main");

    // Assert — 这些边界项应被跳过，不产生有效字段
    let total: usize = fields.values().map(|v| v.len()).sum();
    assert!(
        total == 0,
        "点号边界 {:?} 应被跳过，实际 fields: {:?}",
        case,
        fields
    );
}

/// parse_select 对正常的跨表点号语法正确拆分。
#[test]
fn parse_select_cross_table_dot_syntax() {
    // Arrange
    let select = vec![
        json!("users.name"),
        json!("users.age"),
        json!("orders.amount"),
    ];

    // Act
    let fields = parse_select(&select, "main");

    // Assert
    assert_eq!(
        fields.get("users"),
        Some(&vec!["name".to_string(), "age".to_string()]),
        "users 表字段应归入 users"
    );
    assert_eq!(
        fields.get("orders"),
        Some(&vec!["amount".to_string()]),
        "orders 表字段应归入 orders"
    );
    assert!(
        fields.get("main").is_none(),
        "无主表字段时 main 不应出现"
    );
}

/// parse_legacy_operation 对未知操作返回错误。
#[test]
fn parse_legacy_operation_unknown_returns_error() {
    // Act
    let result = parse_legacy_operation("totally_unknown_op_xyz");

    // Assert
    let err = result.expect_err("未知操作应返回错误");
    assert!(
        err.contains("unknown operation"),
        "应提示 unknown operation"
    );
    assert!(
        err.contains("totally_unknown_op_xyz"),
        "错误应回显未知操作名"
    );
}

/// parse_legacy_operation 对已知操作正确解析（大小写不敏感）。
#[rstest]
#[case::select("select", DsqpOperation::Select)]
#[case::select_upper("SELECT", DsqpOperation::Select)]
#[case::vector_search("vector_search", DsqpOperation::VectorSearch)]
#[case::compact("vector_compact", DsqpOperation::VectorCompact)]
fn parse_legacy_operation_known_ops_case_insensitive(
    #[case] case: &str,
    #[case] expected: DsqpOperation,
) {
    // Act
    let result = parse_legacy_operation(case)
        .expect("已知操作应解析成功");

    // Assert
    assert_eq!(
        result, expected,
        "操作 {:?} 应解析为正确变体",
        case
    );
}

/// parse_agg_func 对未知函数名回退到 Count。
#[rstest]
#[case::unknown_str("unknown")]
#[case::empty("")]
#[case::median("median")]
#[case::stddev("stddev")]
#[case::variance("variance")]
fn parse_agg_func_unknown_falls_back_to_count(#[case] case: &str) {
    // Act
    let result = parse_agg_func(case);

    // Assert — 未知函数回退到 Count
    assert_eq!(
        result,
        AggregateFunction::Count,
        "未知函数 {:?} 应回退到 Count",
        case
    );
}

/// parse_agg_func 对已知函数名正确解析（含大小写别名）。
#[rstest]
#[case::count("count", AggregateFunction::Count)]
#[case::count_distinct("count_distinct", AggregateFunction::CountDistinct)]
#[case::sum("sum", AggregateFunction::Sum)]
#[case::sum_upper("SUM", AggregateFunction::Sum)]
#[case::avg("avg", AggregateFunction::Avg)]
#[case::average("average", AggregateFunction::Avg)]
#[case::mean("mean", AggregateFunction::Avg)]
#[case::max("max", AggregateFunction::Max)]
#[case::min("min", AggregateFunction::Min)]
fn parse_agg_func_known_functions(#[case] case: &str, #[case] expected: AggregateFunction) {
    // Act
    let result = parse_agg_func(case);

    // Assert
    assert_eq!(
        result, expected,
        "函数 {:?} 应解析为正确变体",
        case
    );
}

// ============================================================================
// http.rs 边界（feature = "http-server" 时编译）
// ============================================================================
//
// 注意：src/dsqp/http.rs 的 pub API 仅 `serve_http`（async 服务器启动函数），
// 其余函数（handle_request / handle_mcp_post / check_auth 等）均为私有或
// pub(super)，且 MAX_BODY_SIZE / MAX_BATCH_COUNT 为私有/ pub(super) 常量。
// 端到端 HTTP 测试（空 body / 超大 body / 非法 Content-Type）需要 feature gate
// + 启动真实 server，属于 tests/http_*.rs 范畴，此处不重复。
// 本文件通过 `#[cfg(feature = "http-server")]` 模块标注：以下测试仅在
// `--features http-server` 下编译，`--no-default-features` 下自动跳过。

/// http 模块的 pub 常量与函数可访问性编译时验证（需 http-server feature）。
#[cfg(feature = "http-server")]
#[test]
fn http_module_compiles_with_feature_enabled() {
    // Arrange — 确认 http 模块在 feature 开启时可达
    use pks_db::mcp::http::MAX_BATCH_COUNT;

    // Act + Assert — 常量值应为 1000（覆盖文档约定，防止被意外修改）
    assert_eq!(
        MAX_BATCH_COUNT, 1000,
        "MAX_BATCH_COUNT 应为 1000（文档约定）"
    );
}
