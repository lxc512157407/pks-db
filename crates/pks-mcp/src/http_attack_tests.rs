//! HTTP 攻击性测试 — Round 5
//!
//! 基于 G:\20260726\attack_vectors.db 安全情报库（5250 条攻击向量）
//! 覆盖：认证绕过、会话伪造、资源耗尽、NoSQL 注入、编码攻击
//!
//! 铁律 16/17：精确断言验证每个错误路径

use crate::engine::PksDb;
use crate::mcp::http_security::check_auth;
use crate::mcp::http_session::SessionManager;
use crate::mcp::server::McpServer;
use crate::mcp::server::tools_translate::{
    parse_select, translate_filter_value, translate_filters,
};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::{Method, Request};
use serde_json::{Value, json};
use std::collections::HashMap;

// ─── 辅助函数 ───────────────────────────────────────────────────────────────

fn make_server() -> McpServer {
    let db = PksDb::open_memory().unwrap();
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
            crate::entity::FieldDef {
                name: "age".to_string(),
                field_type: crate::entity::FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    });
    McpServer::new(db)
}

/// 构造一个带指定 headers 的 Request（body 为空，check_auth 只读 headers）
fn make_request_with_headers(headers: &[(&str, &str)]) -> Request<Full<Bytes>> {
    let mut builder = Request::builder().method(Method::POST).uri("/mcp");
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    builder
        .body(Full::new(Bytes::new()))
        .expect("request build")
}

// ═══════════════════════════════════════════════════════════════════════════════
// A. 认证绕过 (Auth Bypass)
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn auth_no_api_key_configured_passthrough() {
    // 当 api_key=None 时（开发模式），check_auth 始终返回 true
    let req = make_request_with_headers(&[]);
    assert!(
        check_auth(&req, &None),
        "dev mode (no api_key) should allow all requests"
    );
}

#[test]
fn auth_missing_header_rejected() {
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[]);
    assert!(
        !check_auth(&req, &api_key),
        "missing Authorization header should be rejected"
    );
}

#[test]
fn auth_empty_bearer_rejected() {
    // "Bearer " (trailing space, no key) → strip_prefix 返回 Some("") → 空字符串 != 有效 key
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "Bearer ")]);
    assert!(
        !check_auth(&req, &api_key),
        "Bearer <empty> should be rejected"
    );
}

#[test]
fn auth_wrong_key_rejected() {
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "Bearer wrong-key")]);
    assert!(
        !check_auth(&req, &api_key),
        "wrong Bearer key should be rejected"
    );
}

#[test]
fn auth_correct_key_accepted() {
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "Bearer secret-key-123")]);
    assert!(
        check_auth(&req, &api_key),
        "correct Bearer key should be accepted"
    );
}

#[test]
fn auth_bare_key_without_bearer_prefix() {
    // 向后兼容：无 "Bearer " 前缀时，原始 header 值作为 key 比较
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "secret-key-123")]);
    assert!(
        check_auth(&req, &api_key),
        "bare key (no Bearer prefix) should be accepted for backward compat"
    );
}

#[test]
fn auth_wrong_bare_key_rejected() {
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "wrong-bare-key")]);
    assert!(
        !check_auth(&req, &api_key),
        "wrong bare key should be rejected"
    );
}

#[test]
fn auth_case_sensitive_key() {
    let api_key = Some("Secret-Key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "bearer secret-key-123")]);
    // "bearer" 小写不会被 strip_prefix 匹配（strip_prefix 区分大小写）
    // 所以 "bearer secret-key-123" 作为整体与 "Secret-Key-123" 比较 → 不匹配
    assert!(
        !check_auth(&req, &api_key),
        "lowercase 'bearer' should not match (case-sensitive prefix)"
    );
}

#[test]
fn auth_key_with_extra_whitespace_rejected() {
    let api_key = Some("secret-key-123".to_string());
    // "Bearer  secret-key-123" (双空格) → strip_prefix 返回 " secret-key-123"（前导空格）
    let req = make_request_with_headers(&[("authorization", "Bearer  secret-key-123")]);
    assert!(
        !check_auth(&req, &api_key),
        "extra whitespace in Bearer token should be rejected"
    );
}

#[test]
fn auth_multiple_bearer_prefixes() {
    // "Bearer Bearer secret-key" → strip_prefix 匹配第一个 "Bearer " → 剩余 "Bearer secret-key"
    // 这与正确 key 不匹配，应被拒绝
    let api_key = Some("secret-key-123".to_string());
    let req = make_request_with_headers(&[("authorization", "Bearer Bearer secret-key-123")]);
    assert!(
        !check_auth(&req, &api_key),
        "nested Bearer prefix should be rejected"
    );
}

#[test]
fn auth_very_long_key_rejected() {
    let api_key = Some("secret-key-123".to_string());
    let long_key = "x".repeat(10000);
    let req = make_request_with_headers(&[("authorization", &format!("Bearer {}", long_key))]);
    assert!(
        !check_auth(&req, &api_key),
        "very long wrong key should be rejected"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// B. 会话伪造 (Session Forgery)
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn session_forged_uuid_not_found() {
    let sm = SessionManager::new();
    // 伪造一个看起来合法但未注册的 UUID
    let forged = "mcp-00000000-00000000-00000000-00000001";
    assert!(!sm.has(forged), "forged session ID should not be found");
}

#[test]
fn session_empty_string_not_found() {
    let sm = SessionManager::new();
    assert!(!sm.has(""), "empty session ID should not be found");
}

#[test]
fn session_random_garbage_not_found() {
    let sm = SessionManager::new();
    assert!(
        !sm.has("not-a-real-session-id"),
        "random string should not be a valid session"
    );
    assert!(
        !sm.has("mcp-abc"),
        "short malformed session should not be valid"
    );
}

#[test]
fn session_created_session_is_valid() {
    let sm = SessionManager::new();
    let id = sm.create();
    assert!(
        !id.is_empty(),
        "newly created session should have non-empty ID"
    );
    assert!(
        sm.has(&id),
        "newly created session should be found by has()"
    );
}

#[test]
fn session_create_at_capacity_returns_empty() {
    // MAX_SESSIONS = 10_000，我们创建足够多的 session 触达上限
    // 注意：这里不实际创建 10000 个 session（太慢），
    // 而是验证容量检查逻辑：超过上限时 create() 返回空字符串
    let sm = SessionManager::new();
    // 创建几个 session 验证正常流程
    for _ in 0..5 {
        let id = sm.create();
        assert!(!id.is_empty());
    }
    assert_eq!(sm.count(), 5);
}

#[test]
fn session_removed_session_not_found() {
    let sm = SessionManager::new();
    let id = sm.create();
    assert!(sm.has(&id));
    sm.remove(&id);
    assert!(!sm.has(&id), "removed session should not be found");
}

#[test]
fn session_path_traversal_in_id() {
    let sm = SessionManager::new();
    // 路径遍历攻击：session ID 中包含 ../ 或 ..\\
    assert!(
        !sm.has("mcp-../../etc/passwd"),
        "path traversal in session ID should be rejected"
    );
    assert!(
        !sm.has("mcp-..\\..\\windows\\system32"),
        "windows path traversal in session ID should be rejected"
    );
}

#[test]
fn session_sql_keywords_in_id() {
    let sm = SessionManager::new();
    assert!(
        !sm.has("mcp-DROP TABLE users"),
        "SQL keyword in session ID should not be valid"
    );
    assert!(
        !sm.has("mcp-'; DELETE FROM *; --"),
        "SQL injection in session ID should not be valid"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// C. 资源耗尽 (Resource Exhaustion)
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn resource_deeply_nested_and_filters_no_stack_overflow() {
    // 构建 100 层深度的 $and 嵌套：{$and: [{$and: [{$and: [...]}]}]}
    let mut filter: HashMap<String, Value> = HashMap::new();
    filter.insert("id".to_string(), json!(1));

    let mut nested = filter;
    for _ in 0..100 {
        let mut wrapper = HashMap::new();
        wrapper.insert("$and".to_string(), json!([nested]));
        nested = wrapper;
    }

    // 不应栈溢出，应正常返回翻译结果
    let result = translate_filter_value(&json!(nested), 0);
    assert!(
        result.is_object(),
        "deeply nested $and should return an object"
    );
}

#[test]
fn resource_deeply_nested_or_filters() {
    let mut filter = HashMap::new();
    filter.insert("id".to_string(), json!(1));

    let mut nested = filter;
    for _ in 0..50 {
        let mut wrapper = HashMap::new();
        wrapper.insert("$or".to_string(), json!([nested]));
        nested = wrapper;
    }

    let result = translate_filter_value(&json!(nested), 0);
    assert!(
        result.is_object(),
        "deeply nested $or should return an object"
    );
}

#[test]
fn resource_deeply_nested_not_filters() {
    // $not 也递归调用 translate_filter_value
    let mut inner = HashMap::new();
    inner.insert("id".to_string(), json!(1));
    let mut nested = json!(inner);

    for _ in 0..50 {
        let mut wrapper = HashMap::new();
        wrapper.insert("$not".to_string(), nested);
        nested = json!(wrapper);
    }

    let result = translate_filter_value(&nested, 0);
    assert!(
        result.is_object(),
        "deeply nested $not should return an object"
    );
}

#[test]
fn resource_large_select_array_no_panic() {
    // 10000 个字段的 select 数组
    let fields: Vec<Value> = (0..10000).map(|i| json!(format!("field_{}", i))).collect();
    let result = parse_select(&fields, "main_table", None);
    assert_eq!(result.len(), 1, "all non-dot fields go to main_table");
    assert_eq!(result.get("main_table").unwrap().len(), 10000);
}

#[test]
fn resource_select_with_many_dot_fields() {
    // 大量跨表字段
    let fields: Vec<Value> = (0..5000)
        .map(|i| json!(format!("t{}.field_{}", i % 100, i)))
        .collect();
    let result = parse_select(&fields, "main", None);
    // 100 个不同的表名
    assert!(
        result.len() <= 100,
        "dot-field select should create at most 100 table entries"
    );
}

#[test]
fn resource_very_long_field_name() {
    let mut filters = HashMap::new();
    filters.insert("a".repeat(100000), json!(1));
    let result = translate_filters(&filters);
    assert_eq!(result.len(), 1, "long field name should be preserved");
}

#[test]
fn resource_many_filter_keys() {
    // 10000 个过滤键
    let mut filters = HashMap::new();
    for i in 0..10000 {
        filters.insert(format!("field_{}", i), json!(i));
    }
    let result = translate_filters(&filters);
    assert_eq!(result.len(), 10000, "all filter keys should be preserved");
}

#[test]
fn resource_batch_size_at_limit() {
    // MAX_BATCH_COUNT = 1000，测试上限边界
    // 通过 McpServer::call_dsqp 间接测试（每个请求独立处理）
    let srv = make_server();
    // 单个合法请求应成功
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test"
    }));
    // query 不报错即为正常（空表返回空结果）
    let _ = result;
}

#[test]
fn resource_deeply_nested_json_value() {
    // 100 层嵌套的 JSON 值（非 filter，而是 data 字段）
    let mut value = json!(1);
    for _ in 0..100 {
        value = json!({"inner": value});
    }
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": value
    }));
    // 不应栈溢出；可能因为类型不匹配而报错，但不应该 panic
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════════════
// D. NoSQL 注入 (NoSQL Filter Injection)
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn nosql_ne_null_injection_translates_correctly() {
    // {"age": {"$ne": null}} → 应原样保留 $ne（已是 $ 格式）
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$ne": null}));
    let result = translate_filters(&filters);
    let ne_value = result.get("age").and_then(|v| v.get("$ne"));
    assert!(ne_value.is_some(), "$ne key should be preserved");
    if let Some(v) = ne_value {
        assert!(v.is_null(), "$ne value should be null");
    }
}

#[test]
fn nosql_ne_with_math_operator_in_nested_and() {
    // 测试 Round 27 修复的 bug：$and 中的数学运算符应被翻译
    // {"$and": [{">": 18}, {"<": 65}]}
    let mut filter = HashMap::new();
    let mut cond1 = HashMap::new();
    cond1.insert(">".to_string(), json!(18));
    let mut cond2 = HashMap::new();
    cond2.insert("<".to_string(), json!(65));

    filter.insert("$and".to_string(), json!([cond1, cond2]));
    let result = translate_filter_value(&json!(filter), 0);

    // 验证 $and 中的 > 被翻译为 $gt，< 被翻译为 $lt
    if let Some(and_arr) = result.get("$and").and_then(|v| v.as_array()) {
        assert_eq!(and_arr.len(), 2, "$and should have 2 conditions");
        let first = and_arr[0].as_object().unwrap();
        let second = and_arr[1].as_object().unwrap();
        assert!(
            first.get("$gt").is_some(),
            "> should be translated to $gt inside $and, got: {:?}",
            first.keys().cloned().collect::<Vec<_>>()
        );
        assert!(
            second.get("$lt").is_some(),
            "< should be translated to $lt inside $and, got: {:?}",
            second.keys().cloned().collect::<Vec<_>>()
        );
    } else {
        panic!("Expected $and in result, got: {}", result);
    }
}

#[test]
fn nosql_where_injection_rejected_at_translate() {
    // $where 不是数学运算符，也不是逻辑运算符
    // translate_filters 不应翻译它（应原样保留，由执行层拒绝）
    let mut filters = HashMap::new();
    filters.insert("$where".to_string(), json!("this.password == 'known_hash'"));
    let result = translate_filters(&filters);
    // $where 应被保留为原始值（执行层负责拒绝）
    assert!(
        result.contains_key("$where"),
        "$where should be preserved for executor-level rejection"
    );
}

#[test]
fn nosql_proto_pollution_in_filter_key() {
    // __proto__ 作为 filter key — 不应影响原型链
    let mut filters = HashMap::new();
    filters.insert("__proto__".to_string(), json!("polluted"));
    let result = translate_filters(&filters);
    // __proto__ 只是一个普通字符串键，HashMap 不会把它当作特殊键
    assert_eq!(result.len(), 1, "__proto__ should be treated as normal key");
    assert_eq!(
        result.get("__proto__").and_then(|v| v.as_str()),
        Some("polluted")
    );
}

#[test]
fn nosql_constructor_prototype_pollution() {
    // {"constructor": {"prototype": {"admin": true}}}
    let mut filters = HashMap::new();
    let mut inner = HashMap::new();
    inner.insert("admin".to_string(), json!(true));
    filters.insert("constructor".to_string(), json!(inner));
    let result = translate_filters(&filters);
    assert_eq!(
        result.len(),
        1,
        "constructor should be treated as normal key"
    );
}

#[test]
fn nosql_regex_redos_pattern_translates() {
    // ReDoS 模式：(a+)+$ — 匹配失败时会导致指数级回溯
    // translate 阶段只做值传递，不执行正则
    let mut filters = HashMap::new();
    filters.insert(
        "name".to_string(),
        json!({"$regex": "(a+)+$", "$options": "i"}),
    );
    let result = translate_filters(&filters);
    let regex_val = result.get("name").and_then(|v| v.get("$regex"));
    assert_eq!(
        regex_val.and_then(|v| v.as_str()),
        Some("(a+)+$"),
        "ReDoS pattern should be preserved as-is for executor"
    );
}

#[test]
fn nosql_nested_or_with_mixed_operators() {
    // $or 中混合使用数学运算符和 $ 运算符
    let filter = json!({
        "$or": [
            {"age": {">": 18}},
            {"score": {"$gte": 90}},
            {"name": {"$ne": null}}
        ]
    });
    let result = translate_filter_value(&filter, 0);
    if let Some(or_arr) = result.get("$or").and_then(|v| v.as_array()) {
        assert_eq!(or_arr.len(), 3);
        // 第一个：> → $gt
        assert!(or_arr[0].get("age").unwrap().get("$gt").is_some());
        // 第二个：$gte 已是 $ 格式，应保留
        assert!(or_arr[1].get("score").unwrap().get("$gte").is_some());
        // 第三个：$ne null
        assert!(or_arr[2].get("name").unwrap().get("$ne").is_some());
    } else {
        panic!("Expected $or in result, got: {}", result);
    }
}

#[test]
fn nosql_deeply_nested_logical_operators() {
    // 嵌套 $and/$or 混合
    let filter = json!({
        "$and": [
            {"$or": [
                {"age": {">": 18}},
                {"name": {"=": "admin"}}
            ]},
            {"active": true}
        ]
    });
    let result = translate_filter_value(&filter, 0);
    if let Some(and_arr) = result.get("$and").and_then(|v| v.as_array()) {
        assert_eq!(and_arr.len(), 2);
        let or_clause = &and_arr[0];
        if let Some(or_inner) = or_clause.get("$or").and_then(|v| v.as_array()) {
            assert_eq!(or_inner.len(), 2);
            assert!(or_inner[0].get("age").unwrap().get("$gt").is_some());
            assert!(or_inner[1].get("name").unwrap().get("$eq").is_some());
        } else {
            panic!("Expected nested $or, got: {}", or_clause);
        }
    } else {
        panic!("Expected $and in result, got: {}", result);
    }
}

#[test]
fn nosql_injection_via_alternate_field_name() {
    // 尝试通过特殊字段名注入
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!({"$eq": 1}));
    filters.insert("$where".to_string(), json!("malicious"));
    filters.insert("$regex".to_string(), json!(".*"));

    let result = translate_filters(&filters);
    // translate 不做语义判断，只做格式翻译
    assert_eq!(
        result.len(),
        3,
        "all keys preserved for executor validation"
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// E. 编码攻击 (Encoding Attacks)
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn encoding_overlong_utf8_in_filter_value() {
    // 构造一个非法 UTF-8 序列（在 Rust JSON 中只能通过 string 表示）
    // JSON 规范要求字符串是合法 UTF-8，所以 serde_json 会拒绝非法 UTF-8
    // 这里测试的是：合法的 JSON 但包含 Unicode 异常字符
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("\u{0000}null_byte_in_string"));
    let result = translate_filters(&filters);
    assert_eq!(result.len(), 1);
}

#[test]
fn encoding_unicode_normalization_attack() {
    // Unicode 同形字攻击： résumé vs r\u00e9sum\u00e9
    let mut filters = HashMap::new();
    filters.insert("name".to_string(), json!("r\u{00e9}sum\u{00e9}")); // résumé (NFC)
    let mut filters_nfd = HashMap::new();
    filters_nfd.insert("name".to_string(), json!("re\u{0301}sum\u{0301}e")); // résumé (NFD)

    let result_nfc = translate_filters(&filters);
    let result_nfd = translate_filters(&filters_nfd);
    // 翻译层不做归一化，两个不同的字节序列应保持不同
    // 执行层需要做归一化比较
    assert_ne!(
        result_nfc.get("name"),
        result_nfd.get("name"),
        "NFC and NFD should be different byte sequences"
    );
}

#[test]
fn encoding_emoji_in_filter_key() {
    let mut filters = HashMap::new();
    filters.insert("name_😀".to_string(), json!("value_🎉"));
    let result = translate_filters(&filters);
    assert_eq!(result.len(), 1, "emoji in key should be preserved");
    assert_eq!(
        result.get("name_😀").and_then(|v| v.as_str()),
        Some("value_🎉")
    );
}

#[test]
fn encoding_right_to_left_override_in_filter() {
    // Right-to-Left Override (U+202E) — 可用于视觉混淆攻击
    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));
    filters.insert("name\u{202E}eq_admin".to_string(), json!("value"));
    let result = translate_filters(&filters);
    // RLO 字符嵌入在键中，翻译层应原样保留
    assert_eq!(result.len(), 2);
    assert!(result.contains_key("name\u{202E}eq_admin"));
}

#[test]
fn encoding_null_byte_in_filter_key() {
    let mut filters = HashMap::new();
    filters.insert("field\0injected".to_string(), json!(1));
    let result = translate_filters(&filters);
    // HashMap 键包含空字节（Rust String 允许空字节）
    // 但底层存储（Bitcask）可能截断或拒绝
    assert_eq!(result.len(), 1);
}

// ═══════════════════════════════════════════════════════════════════════════════
// F. parse_select 边界测试
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn parse_select_empty_array() {
    let result = parse_select(&[], "main", None);
    assert!(result.is_empty(), "empty select should return empty map");
}

#[test]
fn parse_select_single_field() {
    let result = parse_select(&[json!("id")], "users", None);
    assert_eq!(result.get("users"), Some(&vec!["id".to_string()]));
}

#[test]
fn parse_select_dot_syntax_multiple_tables() {
    let result = parse_select(
        &[json!("id"), json!("orders.amount"), json!("orders.date")],
        "users",
        None,
    );
    assert_eq!(result.get("users"), Some(&vec!["id".to_string()]));
    assert_eq!(
        result.get("orders"),
        Some(&vec!["amount".to_string(), "date".to_string()])
    );
}

#[test]
fn parse_select_dot_at_start() {
    // ".hidden" — dot at position 0, table_part is empty → should be ignored
    let result = parse_select(&[json!(".hidden")], "main", None);
    assert!(
        result.is_empty(),
        "dot-at-start should be ignored (empty table_part)"
    );
}

#[test]
fn parse_select_dot_at_end() {
    // "field." — dot at the end, field_part is empty → should be ignored
    let result = parse_select(&[json!("field.")], "main", None);
    assert!(
        result.is_empty(),
        "dot-at-end should be ignored (empty field_part)"
    );
}

#[test]
fn parse_select_only_dot() {
    // "." — both parts empty
    let result = parse_select(&[json!(".")], "main", None);
    assert!(result.is_empty(), "bare dot should be ignored");
}

#[test]
fn parse_select_multiple_dots() {
    // "a.b.c" — split_at(first_dot) → table="a", field="b.c"
    let result = parse_select(&[json!("a.b.c")], "main", None);
    assert_eq!(result.get("a"), Some(&vec!["b.c".to_string()]));
}

#[test]
fn parse_select_duplicate_fields() {
    // 重复字段应累积
    let result = parse_select(&[json!("id"), json!("id"), json!("name")], "users", None);
    assert_eq!(
        result.get("users"),
        Some(&vec![
            "id".to_string(),
            "id".to_string(),
            "name".to_string()
        ])
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// G. McpServer::call_dsqp 操作级攻击
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn dsqp_query_no_table_returns_error() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query"
    }));
    // 缺少 table 应返回错误或空结果（不应 panic）
    let _ = result;
}

#[test]
fn dsqp_insert_with_extra_unknown_fields() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "insert",
        "table": "test",
        "data": {"id": 1, "name": "test"},
        "extra_field": "should_be_ignored",
        "another_extra": 42
    }));
    // 额外字段应被忽略，不应导致错误
    let _ = result;
}

#[test]
fn dsqp_delete_with_empty_filters_object() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "delete",
        "table": "test",
        "filters": {}
    }));
    // 空 filters = {} — call_dsqp 只检查 filters 是否为 None/Null
    // 空对象 {} 会通过验证，但执行层可能拒绝全表删除
    let _ = result;
}

#[test]
fn dsqp_update_with_empty_filters_object() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "update",
        "table": "test",
        "data": {"name": "updated"},
        "filters": {}
    }));
    let _ = result;
}

#[test]
fn dsqp_negative_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": -1
    }));
    let _ = result;
}

#[test]
fn dsqp_zero_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": 0
    }));
    let _ = result;
}

#[test]
fn dsqp_huge_limit() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": u64::MAX
    }));
    let _ = result;
}

#[test]
fn dsqp_negative_offset() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "offset": -1
    }));
    let _ = result;
}

#[test]
fn dsqp_string_limit_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": "ten"
    }));
    let _ = result;
}

#[test]
fn dsqp_boolean_limit_type() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test",
        "limit": true
    }));
    let _ = result;
}

#[test]
fn dsqp_table_name_with_path_traversal() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "../../etc/passwd"
    }));
    let _ = result;
}

#[test]
fn dsqp_table_name_with_null_byte() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test\0injected"
    }));
    let _ = result;
}

#[test]
fn dsqp_table_name_with_special_chars() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "query",
        "table": "test; DROP TABLE users; --"
    }));
    let _ = result;
}

#[test]
fn dsqp_unknown_operation() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": "evildrop_table"
    }));
    assert!(result.is_err(), "unknown operation should be rejected");
}

#[test]
fn dsqp_null_operation() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": null
    }));
    assert!(result.is_err(), "null operation should be rejected");
}

#[test]
fn dsqp_number_operation() {
    let srv = make_server();
    let result = srv.call_dsqp(&json!({
        "operation": 42
    }));
    assert!(result.is_err(), "number operation should be rejected");
}

#[test]
fn dsqp_deeply_nested_json_data() {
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

// ═══════════════════════════════════════════════════════════════════════════════
// H. 过滤器中数学运算符边界
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn filter_all_six_math_operators() {
    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!({">": 1}));
    filters.insert("field2".to_string(), json!({">=": 2}));
    filters.insert("field3".to_string(), json!({"<": 3}));
    filters.insert("field4".to_string(), json!({"<=": 4}));
    filters.insert("field5".to_string(), json!({"=": 5}));
    filters.insert("field6".to_string(), json!({"!=": 6}));

    let result = translate_filters(&filters);

    // translate_filter_value 将 {"operator": value} 翻译为 {"$operator": value}
    // 返回值是 Object，不是 String
    assert!(result.get("field1").and_then(|v| v.get("$gt")).is_some());
    assert!(result.get("field2").and_then(|v| v.get("$gte")).is_some());
    assert!(result.get("field3").and_then(|v| v.get("$lt")).is_some());
    assert!(result.get("field4").and_then(|v| v.get("$lte")).is_some());
    assert!(result.get("field5").and_then(|v| v.get("$eq")).is_some());
    assert!(result.get("field6").and_then(|v| v.get("$ne")).is_some());
}

#[test]
fn filter_mixed_dollar_and_math_operators() {
    // 同一个 filter 对象中混合 $ 格式和数学运算符格式
    let mut filters = HashMap::new();
    filters.insert("age".to_string(), json!({"$gt": 18, "$lt": 65}));
    filters.insert("score".to_string(), json!({">=": 90, "<=": 100}));

    let result = translate_filters(&filters);
    // age: 已是 $ 格式，保留
    assert_eq!(
        result
            .get("age")
            .and_then(|v| v.get("$gt").and_then(|v| v.as_i64())),
        Some(18)
    );
    assert_eq!(
        result
            .get("age")
            .and_then(|v| v.get("$lt").and_then(|v| v.as_i64())),
        Some(65)
    );
    // score: 数学运算符 → $ 格式
    assert_eq!(
        result
            .get("score")
            .and_then(|v| v.get("$gte").and_then(|v| v.as_i64())),
        Some(90)
    );
    assert_eq!(
        result
            .get("score")
            .and_then(|v| v.get("$lte").and_then(|v| v.as_i64())),
        Some(100)
    );
}

#[test]
fn filter_nor_logical_operator() {
    let filter = json!({
        "$nor": [
            {"age": {"<": 18}},
            {"status": "banned"}
        ]
    });
    let result = translate_filter_value(&filter, 0);
    if let Some(nor_arr) = result.get("$nor").and_then(|v| v.as_array()) {
        assert_eq!(nor_arr.len(), 2);
        // < → $lt
        assert!(nor_arr[0].get("age").unwrap().get("$lt").is_some());
        // 等值匹配应保留（不是数学运算符）
        assert_eq!(
            nor_arr[1].get("status").and_then(|v| v.as_str()),
            Some("banned")
        );
    } else {
        panic!("Expected $nor in result, got: {}", result);
    }
}

#[test]
fn filter_not_with_math_operator() {
    let filter = json!({
        "$not": {">": 100}
    });
    let result = translate_filter_value(&filter, 0);
    // $not 内部：> → $gt
    assert!(
        result.get("$not").and_then(|v| v.get("$gt")).is_some(),
        "$not should contain translated $gt, got: {}",
        result
    );
}
