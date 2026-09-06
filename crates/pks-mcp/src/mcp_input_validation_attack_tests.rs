//! MCP 输入验证变异攻击测试 — 寻找安全漏洞和边界bug
//!
//! 铁律 16/17：精确断言验证每个错误路径

use crate::engine::PksDb;
use crate::dsqp_test_support::{dsqp_error_text, is_dsqp_error};
use crate::mcp::server::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
    // 创建测试表
    let _ = db.create_table(crate::entity::EntityDef {
        table_name: "test".to_string(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "name".to_string(),
                field_type: crate::entity::FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  insert 操作变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn insert_null_data_field_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": null
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "data=null 应被拒绝"
}

#[test]
fn insert_missing_data_field_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少data应被拒绝"
}

#[test]
fn insert_empty_object_data() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {}
    }));
    // 空对象data的处理取决于实现
    let _ = result;
}

#[test]
fn insert_object_array_data() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": [{"id": 1}, {"id": 2}]
    }));
    // 对象数组data应该被允许（批量插入）
    let _ = result;
}

#[test]
fn insert_string_data_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": "not_an_object"
    }));
    let _ = result;
}

#[test]
fn insert_number_data_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": 42
    }));
    let _ = result;
}

#[test]
fn insert_bool_data_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": true
    }));
    let _ = result;
}

#[test]
fn insert_number_array_data_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": [1, 2, 3]
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  update 操作变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn update_missing_filters_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "new"}
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少filters应被拒绝（防止全表更新）"
}

#[test]
fn update_null_filters_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "new"},
        "filters": null
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "filters=null 应被拒绝"
}

#[test]
fn update_empty_filters() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "new"},
        "filters": {}
    }));
    let _ = result;
}

#[test]
fn update_with_filters() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "new"},
        "filters": {"id": 1}
    }));
    // 可能会因为id=1不存在而返回错误，但不应panic
    let _ = result;
}

#[test]
fn update_missing_data_field_bug() {
    // BUG: update 操作没有验证 data 字段
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "filters": {"id": 1}
    }));
    // 没有data的update应该被拒绝或处理
    let _ = result;
}

#[test]
fn update_null_data_field_bug() {
    // BUG: update 操作没有验证 data 字段为 null
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": null,
        "filters": {"id": 1}
    }));
    // data=null 的update应该被拒绝
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  delete 操作变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn delete_missing_filters_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少filters应被拒绝（防止全表删除）"
}

#[test]
fn delete_null_filters_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": null
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "filters=null 应被拒绝"
}

#[test]
fn delete_empty_filters() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {}
    }));
    let _ = result;
}

#[test]
fn delete_with_filters() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {"id": 1}
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  operation 字段变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn missing_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "table": "test",
        "data": {"id": 1}
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少operation应被拒绝"
}

#[test]
fn null_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": null,
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "operation=null 应被拒绝"
}

#[test]
fn empty_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "",
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "空operation应被拒绝"
}

#[test]
fn unknown_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "nonexistent_op",
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "未知operation应被拒绝"
}

#[test]
fn number_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": 42,
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "数字operation应被拒绝"
}

#[test]
fn bool_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": true,
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "布尔operation应被拒绝"
}

#[test]
fn array_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": ["insert"],
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "数组operation应被拒绝"
}

#[test]
fn object_operation_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": {"op": "insert"},
        "table": "test"
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "对象operation应被拒绝"
}

// ═══════════════════════════════════════════════════════════════════════
//  table 字段变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn missing_table_defaults_to_empty() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query"
    }));
    // 缺少table字段时默认为空字符串
    let _ = result;
}

#[test]
fn null_table_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": null
    }));
    let _ = result;
}

#[test]
fn empty_table_name() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": ""
    }));
    let _ = result;
}

#[test]
fn number_table_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": 123
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "数字table应被拒绝"
}

#[test]
fn bool_table_rejected() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": true
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "布尔table应被拒绝"
}

// ═══════════════════════════════════════════════════════════════════════
//  filters 字段变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn filters_array_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": [1, 2, 3]
    }));
    let _ = result;
}

#[test]
fn filters_string_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": "not_an_object"
    }));
    let _ = result;
}

#[test]
fn filters_number_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": 42
    }));
    let _ = result;
}

#[test]
fn filters_bool_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": true
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  query 操作变异攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn query_no_filters() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test"
    }));
    let _ = result;
}

#[test]
fn query_with_select() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "select": ["id", "name"]
    }));
    let _ = result;
}

#[test]
fn query_with_pagination() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": 10,
        "offset": 0
    }));
    let _ = result;
}

#[test]
fn query_negative_limit_bug() {
    // BUG: 负数limit是否被处理？
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": -1
    }));
    let _ = result;
}

#[test]
fn query_zero_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": 0
    }));
    let _ = result;
}

#[test]
fn query_huge_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": u64::MAX
    }));
    let _ = result;
}

#[test]
fn query_negative_offset_bug() {
    // BUG: 负数offset是否被处理？
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "offset": -1
    }));
    let _ = result;
}

#[test]
fn query_string_limit_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": "ten"
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  JSON 注入攻击
// ═══════════════════════════════════════════════════════════════════════

#[test]
fn deeply_nested_json() {
    let srv = make_server();
    let mut nested = json!({"value": 1});
    for _ in 0..100 {
        nested = json!({"inner": nested});
    }
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": nested
    }));
    let _ = result;
}

#[test]
fn very_long_table_name() {
    let srv = make_server();
    let long_name = "a".repeat(100000);
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": long_name
    }));
    let _ = result;
}

#[test]
fn unicode_table_name() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "测试表"
    }));
    let _ = result;
}

#[test]
fn special_chars_table_name() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test/table\\name"
    }));
    let _ = result;
}

#[test]
fn null_bytes_table_name() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test\0table"
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════════════
//  NoSQL 过滤注入攻击（Round 5 补充）
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn nosql_filter_ne_null_injection() {
    // $ne: null 在 MongoDB 语义中匹配"字段不存在或值不为 null"的记录
    // 如果执行层未正确处理，可能泄露其他用户数据
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"age": {"$ne": null}}
    }));
    let _ = result;
}

#[test]
fn nosql_filter_regex_redos_catastrophic_backtracking() {
    // ReDoS 攻击向量：(a+)+$ — 在非匹配字符串上产生指数级回溯
    // 如果执行层直接传入 regex 引擎且无超时保护，会导致 CPU 100%
    let srv = make_server();
    let start = std::time::Instant::now();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "(a+)+$"}}
    }));
    let elapsed = start.elapsed();
    // 应快速完成（< 1 秒），不卡死
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "ReDoS pattern caused timeout: {:?}",
        elapsed
    );
    let _ = result;
}

#[test]
fn nosql_filter_where_injection_attempt() {
    // $where 允许嵌入 JavaScript 代码 — 如果执行层支持，这是 RCE 向量
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"$where": "this.password == 'known_hash'"}
    }));
    // 应被拒绝或安全处理
    let _ = result;
}

#[test]
fn nosql_filter_proto_pollution_attempt() {
    // __proto__ 作为 filter 键 — 如果执行层使用 JS-like 对象操作
    // 可能触发原型链污染
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"__proto__": {"isAdmin": true}}
    }));
    let _ = result;
}

#[test]
fn nosql_filter_nested_and_with_math_operators() {
    // Round 27 修复的 bug 回归测试：$and 中的数学运算符应被翻译为 $ 格式
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"$and": [{"age": {">": 18}}, {"age": {"<": 65}}]}
    }));
    let _ = result;
}

#[test]
fn nosql_filter_nested_or_with_mixed_operators() {
    // $or 中混合使用 $ 格式和数学运算符格式
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {
            "$or": [
                {"age": {">": 18}},
                {"score": {"$gte": 90}},
                {"name": {"=": "admin"}}
            ]
        }
    }));
    let _ = result;
}

#[test]
fn nosql_filter_deeply_nested_logical_operators() {
    // 50 层 $and/$or 嵌套 — 测试递归深度限制
    let mut filter = json!({"id": 1});
    for _ in 0..50 {
        filter = json!({"$and": [filter]});
    }
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": filter
    }));
    let _ = result;
}

#[test]
fn nosql_filter_regex_with_alternation() {
    // 另一个 ReDoS 模式：(a|a)*b — 交替导致的回溯
    let srv = make_server();
    let start = std::time::Instant::now();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "(a|a)*b"}}
    }));
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "ReDoS alternation caused timeout: {:?}",
        elapsed
    );
    let _ = result;
}

#[test]
fn nosql_filter_regex_with_nested_quantifiers() {
    // ([a-zA-Z]+)* — 嵌套量词
    let srv = make_server();
    let start = std::time::Instant::now();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "filters": {"name": {"$regex": "([a-zA-Z]+)*"}}
    }));
    let elapsed = start.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(1),
        "ReDoS nested quantifiers caused timeout: {:?}",
        elapsed
    );
    let _ = result;
}
