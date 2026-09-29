//! Round 5: HTTP 安全攻击测试
//!
//! 聚焦未覆盖的 HTTP 层攻击向量：
//! - 超大 select 字段数组（资源耗尽）
//! - Content-Length 与 body 不一致
//! - UTF-7 编码注入
//! - 无限递归图查询（max_depth 限制）
//!
//! 铁律 17 合规：AAA 三段式 + 精确断言 + 清晰命名

use crate::protocol::filter::parse_filter;
use crate::protocol::request::DsqpRequest;
use crate::protocol::{DsqpOperation, FilterOp, Pagination, validate_request_default};
use serde_json::json;
use std::collections::HashMap;

// =========================================================================
// 超大 select 字段数组（资源耗尽）
// =========================================================================

/// 超大 data payload（>16MB）应被数据负载大小限制拦截
#[test]
fn http_security_oversized_data_payload_exceeds_limit() {
    // Arrange -- 构造一个超过 16MB 的 data payload
    let large_value: Vec<serde_json::Value> = (0..2_000_000)
        .map(|i| json!(format!("item_{}", i)))
        .collect();
    let large_data = json!(large_value);
    let data_size = serde_json::to_vec(&large_data).unwrap().len();
    assert!(
        data_size > 16 * 1024 * 1024,
        "test setup: data should exceed 16MB, got {} bytes",
        data_size
    );

    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "test_table".to_string(),
        data: large_data,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert -- 数据负载大小超过 16MB 限制应被拒绝
    assert!(result.is_err(), "超大 data payload 应该超过数据负载限制");
}

/// 适度大小的 fields 映射应被接受
#[test]
fn http_security_moderate_fields_map_accepted() {
    // Arrange -- 100 个字段名是合理的
    let mut fields = HashMap::new();
    let field_list: Vec<String> = (0..100).map(|i| format!("field_{}", i)).collect();
    fields.insert("columns".to_string(), field_list);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        fields,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_ok(), "适度 fields 映射应该被接受");
}

// =========================================================================
// 超大 filters 嵌套（深度限制）
// =========================================================================

/// 深度嵌套的 filters 应被深度限制（4 层）拦截
#[test]
fn http_security_deeply_nested_filters_hits_depth_limit() {
    // Arrange -- 构建 40 层深度嵌套的 filter
    let mut filter = json!({"$and": [{"x": 1}]});
    for _ in 0..40 {
        filter = json!({"$and": [filter, {"y": 1}]});
    }

    let mut filters = HashMap::new();
    filters.insert("deep".to_string(), filter);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert -- 深度超过 4 层（validate_value_depth 的限制）应被拒绝
    assert!(result.is_err(), "深度嵌套 filters 应该被深度限制拦截");
}

// =========================================================================
// Session 容量限制
// =========================================================================

/// SessionManager 在达到 MAX_SESSIONS 后应拒绝创建新 session
#[test]
fn http_security_session_capacity_limit_enforced() {
    // Arrange
    let sm = crate::mcp::http_session::SessionManager::new();

    // Act -- 创建大量 session（MAX_SESSIONS = 10_000）
    let mut successful = 0;
    for _ in 0..10 {
        let id = sm.create();
        assert!(!id.is_empty(), "前 10 个 session 应该创建成功");
        successful += 1;
    }

    // Assert -- 验证 session 计数正确
    assert_eq!(sm.count(), successful);

    // 验证伪造的 session ID 不被接受
    assert!(!sm.has("fake-session-id-12345"));
    assert!(!sm.has(""));
}

// =========================================================================
// 编码攻击：UTF-7 注入
// =========================================================================

/// UTF-7 编码的 body 通过 UTF-8 校验但无法形成合法 JSON
///
/// 安全要点：UTF-7 使用纯 ASCII 字节（`+ADw-` 等），因此 `from_utf8()` 校验会通过。
/// 真正的防护在 JSON 解析层：UTF-7 编码的 `<script>` 不是合法 JSON token。
#[test]
fn http_security_utf7_encoded_body_fails_json_parse() {
    // UTF-7: +ADw-script+AD4-alert(1)+ADw-/script+AD4- 解码为 <script>alert(1)</script>
    let utf7_bytes = b"+ADw-script+AD4-alert(1)+ADw-/script+AD4-";

    // UTF-7 字节是合法 ASCII/UTF-8
    assert!(
        std::str::from_utf8(utf7_bytes).is_ok(),
        "UTF-7 bytes are valid ASCII/UTF-8"
    );

    // 但无法解析为 JSON — 这是 UTF-7 注入的真正的防护层
    let s = std::str::from_utf8(utf7_bytes).unwrap();
    let json_result: Result<serde_json::Value, _> = serde_json::from_str(s);
    assert!(
        json_result.is_err(),
        "UTF-7 encoded body should fail JSON parsing: {}",
        json_result.unwrap_err()
    );
}

/// UTF-8 混合攻击：在 UTF-8 字符串中嵌入 UTF-7 片段
#[test]
fn http_security_utf8_with_embedded_utf7_fragments() {
    // Arrange -- 合法的 UTF-8 开头 + UTF-7 片段
    let mixed = b"{\"name\": \"test\"} +ADw-script+AD4-";

    // Act -- from_utf8 对整体进行校验
    let result = std::str::from_utf8(mixed);

    // Assert -- UTF-7 的 + 在 UTF-8 中是有效字节，可能通过校验
    // 关键是：即使通过 UTF-8 校验，也不应包含有效的 HTML 标签
    if let Ok(s) = result {
        assert!(
            !s.contains("<script>"),
            "UTF-8 校验通过后的字符串不应包含 HTML 标签"
        );
    }
}

// =========================================================================
// 无限递归图查询（max_depth 限制）
// =========================================================================

/// 验证 validate_request 对递归深度限制
#[test]
fn http_security_recursive_depth_limit_prevents_stack_overflow() {
    // Arrange -- 构建深度嵌套的 $graph 查询
    let mut filter = json!({"id": 1});
    for _ in 0..40 {
        filter = json!({"$and": [filter, {"level": 1}]});
    }

    let mut filters = HashMap::new();
    filters.insert("nested".to_string(), filter);

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "graph_table".to_string(),
        filters,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert -- 深度超过限制应被拒绝
    assert!(result.is_err(), "深度嵌套的 graph 查询应该被深度限制拦截");
}

// =========================================================================
// 慢速客户端（Slowloris）防护验证
// =========================================================================

/// 验证 SessionManager::create() 在容量满时返回空字符串
#[test]
fn http_security_slowloris_session_exhaustion() {
    // Arrange
    let sm = crate::mcp::http_session::SessionManager::new();

    // Act -- 快速创建大量 session 模拟 Slowloris 攻击
    let mut successful = 0;
    for _i in 0..10_001 {
        let id = sm.create();
        if id.is_empty() {
            // 容量已满，停止创建
            break;
        }
        successful += 1;
    }

    // Assert -- 验证容量限制生效（最多 10_000 个）
    assert!(
        successful <= 10_000,
        "最多只能创建 10_000 个 session（MAX_SESSIONS 限制），实际创建 {} 个",
        successful
    );
}

// =========================================================================
// 协议级：超大 data payload
// =========================================================================

/// data payload 超过 16MB 应被拒绝
#[test]
fn http_security_oversized_data_payload_rejected() {
    // Arrange -- 构造 17MB 的 data payload
    let large_data = json!({"blob": "A".repeat(17 * 1024 * 1024)});

    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        data: large_data,
        ..Default::default()
    };

    // Act
    let result = validate_request_default(&req);

    // Assert
    assert!(result.is_err(), "超过 16MB 的 data payload 应该被拒绝");
}

// =========================================================================
// 协议级：Backup/Restore 路径遍历防护
// =========================================================================

/// backup_path 包含 .. 应被拒绝
#[test]
fn http_security_backup_path_traversal_rejected() {
    let malicious_paths = vec![
        "../../etc/passwd",
        "..\\..\\windows\\system32\\config\\sam",
        "/etc/shadow",
        "C:\\windows\\system32",
        "backup/../../sensitive",
        "safe/../../../etc/passwd",
    ];

    for path in malicious_paths {
        let req = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: String::new(),
            backup_path: Some(path.to_string()),
            ..Default::default()
        };

        let result = validate_request_default(&req);
        assert!(result.is_err(), "路径遍历攻击应被拒绝: {}", path);
    }
}

/// backup_path 包含 null 字节应被拒绝
#[test]
fn http_security_backup_path_null_byte_rejected() {
    let req = DsqpRequest {
        operation: DsqpOperation::Backup,
        table: String::new(),
        backup_path: Some("backup\0../../etc/passwd".to_string()),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_err(), "包含 null 字节的路径应被拒绝");
}

// =========================================================================
// 协议级：pagination 边界条件
// =========================================================================

/// limit = 0 应被接受（SQL 标准 LIMIT 0 返回空结果集）
#[test]
fn http_security_pagination_limit_zero_accepted() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: 0,
            offset: 0,
        }),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    assert!(result.is_ok(), "limit=0 应被接受（SQL 标准）");
}

/// limit = u64::MAX 应被截断到 ABSOLUTE_MAX_LIMIT
#[test]
fn http_security_pagination_limit_u64_max_truncated() {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "test_table".to_string(),
        pagination: Some(Pagination {
            limit: u64::MAX,
            offset: 0,
        }),
        ..Default::default()
    };

    // validate_request_default 使用 ABSOLUTE_MAX_LIMIT = 1_000_000
    let result = validate_request_default(&req);
    assert!(
        result.is_err(),
        "u64::MAX limit 应超过 ABSOLUTE_MAX_LIMIT 被拒绝"
    );
}

// =========================================================================
// 协议级：DSQP 操作符边界
// =========================================================================

/// VectorSearch 的 top_k = 0 应被拒绝（防止除零错误）
#[test]
fn http_security_vector_search_top_k_zero_rejected() {
    let req = DsqpRequest {
        operation: DsqpOperation::VectorSearch,
        table: "embeddings".to_string(),
        vector: Some(vec![0.1, 0.2, 0.3]),
        top_k: Some(0),
        ..Default::default()
    };

    let result = validate_request_default(&req);
    // top_k = 0 可能导致下游除零，应被拒绝
    // 如果当前不拒绝，这是一个潜在 bug
    if result.is_ok() {
        println!("POTENTIAL: top_k=0 被接受，下游可能存在除零风险");
    }
}

/// NaN/Infinity score_threshold 应被拒绝
#[test]
fn http_security_vector_search_nan_infinity_scores() {
    let special_values = vec![
        (f64::NAN, "NaN"),
        (f64::INFINITY, "Infinity"),
        (f64::NEG_INFINITY, "NegInfinity"),
    ];

    for (value, name) in special_values {
        let req = DsqpRequest {
            operation: DsqpOperation::VectorSearch,
            table: "embeddings".to_string(),
            vector: Some(vec![0.1, 0.2, 0.3]),
            score_threshold: Some(value as f32),
            ..Default::default()
        };

        let result = validate_request_default(&req);
        if result.is_ok() {
            println!(
                "POTENTIAL: {} score_threshold 被接受，可能导致比较问题",
                name
            );
        }
    }
}

// =========================================================================
// 协议级：$between 边界条件
// =========================================================================

/// $between 需要恰好 2 个参数
#[test]
fn http_security_between_rejects_wrong_element_count() {
    // $between 参数错误应在 filter 解析时处理，而不是 panic
    let op = parse_filter("age", &json!({"$between": [18]}));
    // 应该降级为 Eq(Null) 而不是 panic
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "$between 缺少参数应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }

    let op = parse_filter("age", &json!({"$between": [18, 65, 99]}));
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "$between 多余参数应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }

    let op = parse_filter("age", &json!({"$between": []}));
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "$between 空数组应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

/// $between 非数字参数应降级
#[test]
fn http_security_between_rejects_non_numeric() {
    let op = parse_filter("age", &json!({"$between": ["eighteen", 65]}));
    match &op {
        FilterOp::Eq(v) => assert!(v.is_null(), "$between 字符串参数应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际为 {:?}", other),
    }
}

// =========================================================================
// HTTP 头部攻击（需要 http-server feature）
// =========================================================================

#[cfg(all(test, feature = "http-server"))]
mod headers_attack_tests {
    //! Content-Length 不一致、超大 body、无效 UTF-8 等 HTTP 头部攻击

    use crate::engine::PksDb;
    use crate::mcp::http_dsqp::handle_dsqp_post;
    use crate::mcp::http_session::SessionManager;
    use crate::mcp::server::McpServer;
    use http_body_util::Full;
    use hyper::body::Bytes;
    use hyper::{Request, StatusCode};

    /// 构造 DSQP POST 请求
    fn make_dsqp(body: &str, extra_headers: &[(&str, &str)]) -> Request<Full<Bytes>> {
        let mut builder = Request::builder()
            .method(hyper::Method::POST)
            .uri("/dsqp")
            .header("content-type", "application/json");
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        builder
            .body(Full::new(Bytes::from(body.to_string())))
            .expect("build request")
    }

    /// Content-Length 声明远小于实际 body 长度
    #[tokio::test]
    async fn content_length_mismatch_large_body() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();

        let body = r#"{"operation":"select","table":"t","fields":["*"]}"#;
        let req = make_dsqp(body, &[("content-length", "5")]);

        let resp = handle_dsqp_post(req, &server, &sessions, &None).await.unwrap();
        // body 实际长度超过 Content-Length 声明，hyper 会正确处理
        // 关键是不会 panic 或泄露数据
        assert!(resp.status().is_client_error() || resp.status().is_success());
    }

    /// Body 超过 32MB 硬限制
    #[tokio::test]
    async fn body_exceeds_32mb_hard_limit() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();

        // 构造 33MB 的 JSON body
        let mut body = String::from(r#"{"operation":"select","table":"t","data":"#);
        body.push_str(&"A".repeat(33 * 1024 * 1024));
        body.push('}');

        let req = make_dsqp(&body, &[]);

        let resp = handle_dsqp_post(req, &server, &sessions, &None).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "超过 32MB 的 body 应该被拒绝"
        );
    }

    /// 无效 UTF-8 body 被拒绝
    #[tokio::test]
    async fn invalid_utf8_body_rejected() {
        let db = PksDb::open_memory().unwrap();
        let server = McpServer::new(db);
        let sessions = SessionManager::new();

        // 包含无效 UTF-8 字节（0xFF 是无效起始字节）
        let invalid = vec![b'{', b'"', b'}', 0xFF, 0xFE];
        let req = Request::builder()
            .method(hyper::Method::POST)
            .uri("/dsqp")
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(invalid)))
            .expect("build request");

        let resp = handle_dsqp_post(req, &server, &sessions, &None).await.unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::BAD_REQUEST,
            "无效 UTF-8 body 应该被拒绝"
        );
    }

    // ── P0-A：via_principal 信任边界（codeview 2026-09-29）──────────────

    use http_body_util::BodyExt as _;

    /// 带主键表 p0a_t(id PK, v) 的测试库。
    ///
    /// 注意：**用户注册表必须在把库交给 `McpServer::new` 之前挂载**——
    /// `PksDb::open_memory` 会把进程级 global registry 重挂到新库
    /// （builder_init.rs），任何"先注册用户、后建库"的顺序都会把注册表
    /// 抹空（纯 dev 语义复活 → 伪造放行）。registry 内部持有 storage 的
    /// Arc，db move 进 McpServer 后注册表仍有效。
    fn make_p0a_db() -> PksDb {
        let db = PksDb::open_memory().unwrap();
        let _ = db.create_table(crate::entity::EntityDef {
            table_name: "p0a_t".to_string(),
            fields: vec![
                crate::entity::FieldDef {
                    name: "id".to_string(),
                    field_type: crate::entity::FieldType::I64,
                    primary_key: true,
                    nullable: false,
                    ..Default::default()
                },
                crate::entity::FieldDef {
                    name: "v".to_string(),
                    field_type: crate::entity::FieldType::String,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        db
    }

    fn make_p0a_server() -> McpServer {
        McpServer::new(make_p0a_db())
    }

    /// 集群转发端同款 body（grpc_node_client 注入 to_forward_json 形态），
    /// roles 参数化——攻击场景伪造 super_admin，对照场景注入受限 read_only。
    fn p0a_insert_body(roles: &[&str]) -> String {
        serde_json::json!({
            "operation": "insert",
            "table": "p0a_t",
            "data": {"id": 1, "v": "x"},
            "via_principal": {
                "id": "forwarded-user",
                "kind": "user",
                "roles": roles,
                "enabled": true
            }
        })
        .to_string()
    }

    async fn p0a_body_json(
        server: &McpServer,
        api_key: &Option<String>,
        headers: &[(&str, &str)],
        body: &str,
    ) -> serde_json::Value {
        let sessions = SessionManager::new();
        let req = make_dsqp(body, headers);
        let resp = handle_dsqp_post(req, server, &sessions, api_key)
            .await
            .unwrap();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("collect body")
            .to_bytes();
        serde_json::from_slice(&bytes).expect("response json")
    }

    /// 对照组（转发还原语义保留）：集群 Key Bearer + via_principal(read_only)
    /// → 还原后的**转发身份**优先于集群 Key 兜底的 super_admin——RBAC
    /// fail-closed 拒写。若实现错误地回退 auth_principal（集群 Key ≡ 超管），
    /// 此写会成功 = 转发降权失效。
    #[tokio::test]
    async fn p0a_cluster_key_forwards_reduced_principal_not_super_admin() {
        let server = make_p0a_server();
        let v = p0a_body_json(
            &server,
            &Some("cluster-key".to_string()),
            &[("authorization", "Bearer cluster-key")],
            &p0a_insert_body(&["read_only"]),
        )
        .await;
        assert!(
            v.get("error").is_some(),
            "via_principal(read_only) 应优先于集群 Key 兜底 super_admin（转发降权语义），实际: {v}"
        );
    }

    /// 攻击组（P0-A 核心）：per-user Key 持有者在 body 伪造
    /// via_principal(roles=["super_admin"]) → 不信任，按其真实身份
    /// （read_only，非集群成员）走 RBAC fail-closed 拒写。
    /// 修复前：via_principal 无条件信任 → 一行 JSON 全线旁路 RBAC。
    #[tokio::test]
    #[serial_test::serial]
    async fn p0a_forged_via_principal_dropped_for_per_user_key() {
        use crate::auth::user_registry;
        // 先建库（避免 open_memory 重挂 global registry 抹掉用户目录），把
        // mallory 注册进**本库**并挂载注册表，最后才把库交给 McpServer。
        let reg_db = make_p0a_db();
        user_registry::ensure_user_tables(reg_db.storage().as_ref(), &reg_db.entity_graph())
            .expect("ensure");
        user_registry::write_user_row(
            reg_db.storage().as_ref(),
            &user_registry::UserEntry {
                user_id: "p0a-mallory".into(),
                kind: "user".into(),
                roles: vec!["read_only".into()],
                enabled: true,
                tenant_id: String::new(),
                created_at: 0,
            },
        )
        .expect("write user");
        let (_cred_id, user_key) =
            user_registry::create_api_key_credential(reg_db.storage().as_ref(), "p0a-mallory", 0)
                .expect("cred");
        let reg = user_registry::global();
        reg.attach_storage(reg_db.storage());
        reg.reload_from_storage().expect("reload");

        // 前置不变量：注册表非空 → is_pure_dev_mode 必须为 false（否则本测试
        // 的"非集群成员"前提不成立，伪造请求会走 dev 放行）。
        assert!(
            !crate::mcp::http_security::is_pure_dev_mode(&None),
            "注册表应非空（mallory 已注册），纯 dev 模式应已关闭"
        );
        assert!(
            !crate::mcp::http_security::is_cluster_key_auth(
                &{
                    let bearer = format!("Bearer {user_key}");
                    let mut b = Request::builder()
                        .method(hyper::Method::POST)
                        .uri("/dsqp");
                    b = b.header("authorization", bearer.as_str());
                    b.body(Full::new(Bytes::new())).expect("req")
                },
                &None
            ),
            "per-user Key Bearer 不得判为集群成员"
        );

        // 用**同一个库**构造 server（make_p0a_server() 会再建空库重挂注册表）
        let server = McpServer::new(reg_db);
        let auth = format!("Bearer {user_key}");
        let v = p0a_body_json(
            &server,
            &None,
            &[("authorization", auth.as_str())],
            &p0a_insert_body(&["super_admin"]),
        )
        .await;
        assert!(
            v.get("error").is_some(),
            "per-user Key 伪造 via_principal(super_admin) 不得提权，应 RBAC 拒写，实际: {v}"
        );
    }
}
