#![allow(clippy::cognitive_complexity)]
//! handlers_helpers.rs 补充覆盖率测试
//!
//! 对标 src/dsqp/server/handlers_helpers.rs：
//! - resource_schema：含 entity 字段的表（覆盖 fields 迭代 + primary_key 提取分支）
//! - prompt_search_similar：缺 "table" 参数 → 走 unwrap_or("default") 默认
//! - prompt_insert_and_remember：缺 "table" 参数 → 走 unwrap_or("default") 默认
//! - prompt_search_similar：缺 "query" 参数 → 走 unwrap_or("") 默认
//!
//! 现有 mcp_handlers_coverage_tests.rs 只测试空数据库和带完整参数的 prompts，
//! 未覆盖 entity-with-fields 路径和参数缺失回退分支。

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::mcp::McpServer;
use pks_db::mcp::server::JsonRpcRequest;
use serde_json::{Value, json};

/// 构造 McpServer 实例
fn make_server() -> McpServer {
    let db = PksDb::open_memory().expect("open_memory 失败");
    McpServer::new(db)
}

/// 构造 JSON-RPC 请求
fn make_req(id: u64, method: &str, params: Value) -> JsonRpcRequest {
    JsonRpcRequest {
        id: Some(json!(id)),
        method: method.to_string(),
        params: Some(params),
    }
}

/// 构造测试 entity：users 表，包含主键 + 普通字段 + 索引字段 + 脱敏字段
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
                name: "age".into(),
                field_type: FieldType::I64,
                nullable: true,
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

// ═══════════════════════════════════════════════════════════════
// resource_schema — 含 entity 字段的表
// ═══════════════════════════════════════════════════════════════

/// pks://schema 在表含完整 entity 时应返回字段详情（含 primary_key）。
#[test]
fn schema_with_entity_returns_full_field_details() {
    let db = PksDb::open_memory().expect("open_memory 失败");
    db.create_table(make_users_entity())
        .expect("create_table 失败");
    let srv = McpServer::new(db);

    let req = make_req(1, "resources/read", json!({"uri": "pks://schema"}));
    let resp = srv.handle_resources_read(req);

    assert!(resp.error.is_none(), "期望成功，实际: {:?}", resp.error);
    let result = resp.result.expect("result 不应为 None");
    let text = result["contents"][0]["text"]
        .as_str()
        .expect("text 应为字符串");
    let parsed: Value = serde_json::from_str(text).expect("text 应为合法 JSON");

    let tables = parsed["tables"].as_array().expect("tables 应为数组");
    assert_eq!(tables.len(), 1, "应只有 1 张表");

    let users = &tables[0];
    assert_eq!(users["table"], "users");
    let fields = users["fields"].as_array().expect("fields 应为数组");
    assert_eq!(fields.len(), 4, "应有 4 个字段");

    // primary_key 字段被正确提取
    assert_eq!(users["primary_key"], "id", "主键应为 id");

    // 验证字段属性被序列化
    let id_field = &fields[0];
    assert_eq!(id_field["name"], "id");
    assert_eq!(id_field["primary_key"], true);
    assert_eq!(id_field["indexed"], true);
    assert_eq!(id_field["zone_map"], true);

    let email_field = &fields[1];
    assert_eq!(email_field["sensitive"], true, "email 应标记 sensitive");

    let pwd_field = &fields[3];
    assert_eq!(pwd_field["hidden"], true, "password 应标记 hidden");
}

/// pks://schema 在表存在但 entity 查询失败时走 no_schema 分支。
/// 由于 get_entity 是引擎内部状态，正常路径下 create_table 后必能查到；
/// 此测试用空数据库验证 list_tables 返回空数组时 schemas 也为空。
#[test]
fn schema_with_no_tables_returns_empty_array() {
    let srv = make_server();

    let req = make_req(1, "resources/read", json!({"uri": "pks://schema"}));
    let resp = srv.handle_resources_read(req);

    let result = resp.result.expect("result 不应为 None");
    let text = result["contents"][0]["text"]
        .as_str()
        .expect("text 应为字符串");
    let parsed: Value = serde_json::from_str(text).expect("text 应为合法 JSON");
    let tables = parsed["tables"].as_array().expect("tables 应为数组");
    assert!(tables.is_empty(), "空数据库应返回空 tables 数组");
}

// ═══════════════════════════════════════════════════════════════
// prompt_search_similar — 参数缺失回退
// ═══════════════════════════════════════════════════════════════

/// prompts/get search_similar 缺 table 参数时应回退到 "default"。
#[test]
fn prompt_search_similar_missing_table_falls_back_to_default() {
    let srv = make_server();

    let req = make_req(
        2,
        "prompts/get",
        json!({"name": "search_similar", "arguments": {"query": "hello"}}),
    );
    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_none(), "期望成功");
    let result = resp.result.expect("result 不应为 None");
    let text = result["messages"][0]["content"]["text"]
        .as_str()
        .expect("text 应为字符串");
    assert!(
        text.contains("表 default"),
        "缺 table 时应使用 default，实际: {}",
        text
    );
}

/// prompts/get search_similar 缺 query 参数时应回退到空字符串。
#[test]
fn prompt_search_similar_missing_query_falls_back_to_empty() {
    let srv = make_server();

    let req = make_req(
        3,
        "prompts/get",
        json!({"name": "search_similar", "arguments": {"table": "docs"}}),
    );
    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_none());
    let result = resp.result.expect("result 不应为 None");
    let text = result["messages"][0]["content"]["text"]
        .as_str()
        .expect("text 应为字符串");
    assert!(
        text.contains("表 docs"),
        "table 参数应被使用，实际: {}",
        text
    );
    // query 为空时格式化为 "\"\""
    assert!(
        text.contains("\"\""),
        "缺 query 时应回退为空字符串，实际: {}",
        text
    );
}

/// prompts/get search_similar 完全缺 arguments 时应全部回退。
#[test]
fn prompt_search_similar_no_arguments_uses_all_defaults() {
    let srv = make_server();

    let req = make_req(4, "prompts/get", json!({"name": "search_similar"}));
    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_none());
    let result = resp.result.expect("result 不应为 None");
    let messages = result["messages"].as_array().expect("messages 应为数组");
    assert_eq!(messages.len(), 1, "应只有 1 条消息");
    let text = messages[0]["content"]["text"]
        .as_str()
        .expect("text 应为字符串");
    assert!(text.contains("表 default"));
}

// ═══════════════════════════════════════════════════════════════
// prompt_insert_and_remember — 参数缺失回退
// ═══════════════════════════════════════════════════════════════

/// prompts/get insert_and_remember 缺 table 参数时应回退到 "default"。
#[test]
fn prompt_insert_and_remember_missing_table_falls_back_to_default() {
    let srv = make_server();

    let req = make_req(
        5,
        "prompts/get",
        json!({"name": "insert_and_remember", "arguments": {}}),
    );
    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_none());
    let result = resp.result.expect("result 不应为 None");
    let text = result["messages"][0]["content"]["text"]
        .as_str()
        .expect("text 应为字符串");
    assert!(
        text.contains("表 default"),
        "缺 table 时应使用 default，实际: {}",
        text
    );
}

/// prompts/get insert_and_remember 完全缺 arguments 时也应回退。
#[test]
fn prompt_insert_and_remember_no_arguments_uses_default() {
    let srv = make_server();

    let req = make_req(6, "prompts/get", json!({"name": "insert_and_remember"}));
    let resp = srv.handle_prompts_get(req);

    assert!(resp.error.is_none());
    let result = resp.result.expect("result 不应为 None");
    let messages = result["messages"].as_array().expect("messages 应为数组");
    assert_eq!(messages.len(), 1);
    let text = messages[0]["content"]["text"]
        .as_str()
        .expect("text 应为字符串");
    assert!(text.contains("表 default"));
}
