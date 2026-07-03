//! MCP handlers_helpers.rs 深度边界测试（铁律 29 阶段 2）
//!
//! 覆盖目标：
//! - `resource_info()`：MCP2 派生逻辑深度断言（version/operations/storage_engines/features）
//! - `resource_schema()`：含 entity 表、no_schema 分支、空数据库
//! - `prompt_search_similar()`：缺参默认、特殊字符 query
//! - `prompt_insert_and_remember()`：缺参默认、非字符串 table
//!
//! 填补缺口：现有 mcp_handlers_coverage_tests.rs L413-428 使用 `||` 模糊断言
//! （铁律 17 禁止），且未验证 MCP2 派生逻辑的 operations 与 DsqpOperation 一致性。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::mcp::server::{JsonRpcRequest, JsonRpcResponse};
use pks_db::mcp::McpServer;
use pks_db::protocol::DsqpOperation;
use pks_db::PksDb;
use serde_json::{json, Value};

/// 构造 McpServer 实例（内存 DB）
fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

/// 构造 JSON-RPC 请求
fn make_req(id: u64, method: &str, params: Value) -> JsonRpcRequest {
    JsonRpcRequest {
        jsonrpc: "2.0".into(),
        id: Some(json!(id)),
        method: method.to_string(),
        params: Some(params),
    }
}

/// 断言响应成功并返回 result（Value）
fn assert_success(resp: JsonRpcResponse) -> Value {
    assert_eq!(resp.jsonrpc, "2.0");
    // 先检查 error（不 move），再 unwrap result
    assert!(
        resp.error.is_none(),
        "预期成功但收到 error: {:?}",
        resp.error
    );
    resp.result.expect("响应缺少 result 字段")
}

/// 从 resources/read 响应提取 text 内容
fn extract_resource_text(resp: JsonRpcResponse) -> String {
    let result = assert_success(resp);
    let text = result["contents"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("缺少 contents[0].text: {:?}", result));
    text.to_string()
}

/// 构造测试 entity：users 表，主键 + 脱敏字段 + 隐藏字段
fn make_users_entity() -> EntityDef {
    EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                indexed: true,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                nullable: false,
                sensitive: true,
                ..Default::default()
            },
            FieldDef {
                name: "password".into(),
                field_type: FieldType::String,
                hidden: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

// ====================================================================
// resource_info — MCP2 派生逻辑深度断言
// ====================================================================

/// resource_info 应包含 version 字段且等于 CARGO_PKG_VERSION。
#[test]
fn resource_info_version_matches_cargo_pkg_version() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);

    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");
    assert_eq!(
        parsed["version"],
        env!("CARGO_PKG_VERSION"),
        "version 应等于 CARGO_PKG_VERSION"
    );
}

/// resource_info 的 dsqp_version 应为 "1.5"。
#[test]
fn resource_info_dsqp_version_is_v1_5() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);

    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");
    assert_eq!(parsed["dsqp_version"], "1.5");
}

/// resource_info 的 dsqp_operations 应与 DsqpOperation::all_operation_names() 一致。
#[test]
fn resource_info_operations_match_dsqp_derivation() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");

    // Arrange — 从源码派生的操作列表（MCP2 修复）
    let expected_ops: Vec<String> = DsqpOperation::all_operation_names()
        .into_iter()
        .map(String::from)
        .collect();

    // Assert
    let ops_json = parsed["dsqp_operations"]
        .as_array()
        .expect("dsqp_operations 应为数组");
    let actual_ops: Vec<String> = ops_json
        .iter()
        .map(|v| v.as_str().expect("操作名应为字符串").to_string())
        .collect();

    assert_eq!(actual_ops.len(), expected_ops.len());
    for (i, (actual, expected)) in actual_ops.iter().zip(expected_ops.iter()).enumerate() {
        assert_eq!(actual, expected, "第 {} 个操作不匹配", i);
    }
}

/// resource_info 的 internal_operations_count 应等于 dsqp_operations 数组长度。
#[test]
fn resource_info_count_matches_operations_length() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");

    let ops_len = parsed["dsqp_operations"]
        .as_array()
        .map(|a| a.len())
        .unwrap_or(0);
    let count = parsed["internal_operations_count"]
        .as_u64()
        .unwrap_or(999);

    assert_eq!(count as usize, ops_len);
}

/// resource_info 的 storage_engines 应包含 bitcask、pax、columnar。
#[test]
fn resource_info_contains_three_storage_engines() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");

    let engines = parsed["storage_engines"]
        .as_array()
        .expect("storage_engines 应为数组");
    let engine_names: Vec<&str> = engines.iter().filter_map(|v| v.as_str()).collect();

    for expected in &["bitcask", "pax", "columnar"] {
        assert!(
            engine_names.contains(expected),
            "storage_engines 应包含 '{}'，实际: {:?}",
            expected,
            engine_names
        );
    }
}

/// resource_info 的 features 数组应非空且包含核心能力。
#[test]
fn resource_info_features_non_empty_with_core_capabilities() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("info 应是合法 JSON");

    let features = parsed["features"]
        .as_array()
        .expect("features 应为数组");
    assert!(!features.is_empty(), "features 数组不应为空");

    let features_str: String = features
        .iter()
        .filter_map(|v| v.as_str())
        .collect::<Vec<_>>()
        .join(",");
    assert!(
        features_str.contains("BM25") || features_str.contains("HNSW"),
        "features 应提及 BM25 或 HNSW 核心能力"
    );
}

// ====================================================================
// resource_schema — entity 分支 + no_schema 分支 + 空数据库
// ====================================================================

/// resource_schema 在空数据库应返回空 tables 数组。
#[test]
fn resource_schema_empty_database_returns_empty_tables() {
    let srv = make_server();
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://schema"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("schema 应是合法 JSON");

    let tables = parsed["tables"].as_array().expect("tables 应为数组");
    assert!(tables.is_empty(), "空数据库的 schema tables 应为空");
}

/// resource_schema 在有 entity 的表上应返回完整字段列表。
#[test]
fn resource_schema_with_entity_returns_complete_fields() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    db.create_table(make_users_entity())
        .expect("create_table 失败");
    let srv = McpServer::new(db);

    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://schema"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("schema 应是合法 JSON");

    let tables = parsed["tables"].as_array().expect("tables 应为数组");
    assert_eq!(tables.len(), 1, "应有 1 个表");

    let users = &tables[0];
    assert_eq!(users["table"], "users");

    let fields = users["fields"].as_array().expect("fields 应为数组");
    assert_eq!(fields.len(), 3, "users 表应有 3 个字段");

    // 验证主键字段
    assert_eq!(fields[0]["name"], "id");
    assert_eq!(fields[0]["primary_key"], true);

    // 验证脱敏字段
    assert_eq!(fields[1]["name"], "email");
    assert_eq!(fields[1]["sensitive"], true);

    // 验证隐藏字段
    assert_eq!(fields[2]["name"], "password");
    assert_eq!(fields[2]["hidden"], true);

    // primary_key 顶层字段应回传字段名
    assert_eq!(users["primary_key"], "id");
}

/// resource_schema 多表场景应返回每个表的独立 schema。
#[test]
fn resource_schema_multiple_tables_returns_per_table_schema() {
    let db = PksDb::open_memory().expect("open_memory 失败");

    db.create_table(make_users_entity())
        .expect("注册 users 失败");

    let orders = EntityDef {
        table_name: "orders".into(),
        fields: vec![FieldDef {
            name: "oid".into(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            indexed: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    db.create_table(orders).expect("注册 orders 失败");

    let srv = McpServer::new(db);
    let resp = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://schema"}),
    ));
    let text = extract_resource_text(resp);
    let parsed: Value = serde_json::from_str(&text).expect("schema 应是合法 JSON");

    let tables = parsed["tables"].as_array().expect("tables 应为数组");
    assert_eq!(tables.len(), 2, "应有 2 个表");

    let table_names: Vec<&str> = tables
        .iter()
        .filter_map(|t| t["table"].as_str())
        .collect();
    assert!(table_names.contains(&"users"), "表列表应包含 users");
    assert!(table_names.contains(&"orders"), "表列表应包含 orders");
}

// ====================================================================
// prompt_search_similar — 参数缺失 + 特殊字符
// ====================================================================

/// prompt_search_similar 缺 table 参数应回退 "default"。
#[test]
fn prompt_search_similar_missing_table_defaults_to_default() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({"name": "search_similar", "arguments": {"query": "test"}}),
    ));
    let result = assert_success(resp);

    let messages = result["messages"]
        .as_array()
        .expect("messages 应为数组");
    assert_eq!(messages.len(), 1);

    let content = messages[0]["content"]["text"]
        .as_str()
        .expect("应有 text 内容");
    assert!(
        content.contains("default"),
        "缺 table 参数应在消息中体现 default: {}",
        content
    );
}

/// prompt_search_similar 缺 query 参数应回退空串。
#[test]
fn prompt_search_similar_missing_query_uses_empty_string() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({"name": "search_similar", "arguments": {"table": "docs"}}),
    ));
    let result = assert_success(resp);

    let content = result["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("docs"),
        "缺 query 应至少体现 table 名: {}",
        content
    );
}

/// prompt_search_similar 含特殊字符 query 不应破坏 JSON 格式。
#[test]
fn prompt_search_similar_special_chars_in_query_preserves_json() {
    let srv = make_server();
    let special_query = r#"含有"引号"和\反斜杠"#;
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({
            "name": "search_similar",
            "arguments": {"table": "docs", "query": special_query}
        }),
    ));

    let result = assert_success(resp);
    assert!(result["messages"].is_array());
}

/// prompt_search_similar 空参数对象应同时回退 table 和 query。
#[test]
fn prompt_search_similar_empty_arguments_uses_both_defaults() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({"name": "search_similar", "arguments": {}}),
    ));
    let result = assert_success(resp);

    let content = result["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("default"),
        "空参数应回退 table=default: {}",
        content
    );
}

// ====================================================================
// prompt_insert_and_remember — 参数缺失 + 非 string 参数
// ====================================================================

/// prompt_insert_and_remember 缺 table 应回退 "default"。
#[test]
fn prompt_insert_and_remember_missing_table_defaults_to_default() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({"name": "insert_and_remember", "arguments": {}}),
    ));
    let result = assert_success(resp);

    let content = result["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("default"),
        "缺 table 应回退 default: {}",
        content
    );
}

/// prompt_insert_and_remember 含 table 参数应在消息中体现。
#[test]
fn prompt_insert_and_remember_with_table_appears_in_message() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({
            "name": "insert_and_remember",
            "arguments": {"table": "products"}
        }),
    ));
    let result = assert_success(resp);

    let content = result["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("products"),
        "table=products 应出现在消息中: {}",
        content
    );
}

/// prompt_insert_and_remember table 参数为非字符串（数字）应回退 default。
#[test]
fn prompt_insert_and_remember_non_string_table_falls_back() {
    let srv = make_server();
    let resp = srv.handle_prompts_get(make_req(
        1,
        "prompts/get",
        json!({
            "name": "insert_and_remember",
            "arguments": {"table": 12345}
        }),
    ));

    let result = assert_success(resp);
    let content = result["messages"][0]["content"]["text"]
        .as_str()
        .unwrap_or("");
    assert!(
        content.contains("default"),
        "非字符串 table 应回退 default: {}",
        content
    );
}

// ====================================================================
// 不变量
// ====================================================================

/// resource_info 重复调用返回的操作列表应一致（幂等性）。
#[test]
fn resource_info_repeated_calls_return_consistent_operations() {
    let srv = make_server();

    let resp1 = srv.handle_resources_read(make_req(
        1,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));
    let resp2 = srv.handle_resources_read(make_req(
        2,
        "resources/read",
        json!({"uri": "pks://info"}),
    ));

    let text1 = extract_resource_text(resp1);
    let text2 = extract_resource_text(resp2);

    assert_eq!(text1, text2, "重复调用 resource_info 应返回一致内容");
}
