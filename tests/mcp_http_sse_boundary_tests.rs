//! MCP HTTP SSE 边界+异常测试（铁律 29 阶段 2）
//!
//! 覆盖目标：
//! - `format_sse_event`（纯函数）：空 event/空 data/多行/特殊字符
//! - `build_sse_response`：H82 session 劫持防护、有效 session、批量/单条分支
//! - `generate_session_id`：格式不变量（mcp- 前缀 + hex 段数）
//!
//! 填补缺口：test-willing.md L624 曾声称 http_sse.rs 已有测试，实际 grep 全 tests/ 目录
//! 未找到 `mcp_http_sse_coverage_tests.rs`——属于虚假记录（铁律 12），本文件为首次真实覆盖。
//
// http_sse / http_session 模块被 #[cfg(feature = "http-server")] 门控，
// 本测试文件同样需要该 feature 才能编译。运行方式：
//   cargo test --test mcp_http_sse_boundary_tests --features http-server --no-fail-fast
#![cfg(feature = "http-server")]

use pks_db::mcp::http_session::SessionManager;
use pks_db::mcp::http_sse::{build_sse_response, format_sse_event};
use pks_db::mcp::server::McpServer;

/// 创建 MCP Server 测试 fixture（内存 DB）。
fn make_server() -> McpServer {
    let db = pks_db::memory_db().expect("内存数据库应可创建");
    McpServer::new(db)
}

// ====================================================================
// format_sse_event — 纯函数，SSE 格式契约
// ====================================================================

/// 基本 SSE 格式：单行 data 应生成 `event: <e>\ndata: <d>\n\n`。
#[test]
fn format_sse_event_single_line_data() {
    // Act
    let out = format_sse_event("message", r#"{"jsonrpc":"2.0"}"#);

    // Assert — 严格匹配 SSE 规范
    let expected = "event: message\ndata: {\"jsonrpc\":\"2.0\"}\n\n";
    assert_eq!(out, expected, "单行 data 应严格遵循 SSE 格式");
}

/// 空 data 应生成 `data: \n`（data 前缀后为空）。
#[test]
fn format_sse_event_empty_data() {
    let out = format_sse_event("ping", "");

    // Assert — split('\n') 对空串返回 [""]，生成一行 `data: \n`
    assert_eq!(
        out, "event: ping\ndata: \n\n",
        "空 data 应生成 data: 后跟换行"
    );
}

/// 多行 data：每行都应加 `data: ` 前缀（SSE 标准 split('\n') 行为）。
#[test]
fn format_sse_event_multiline_data() {
    // Arrange — 3 行 JSON
    let data = "line1\nline2\nline3";

    // Act
    let out = format_sse_event("message", data);

    // Assert — 每行都有 data: 前缀，末尾空行结束
    assert!(
        out.contains("data: line1\n"),
        "第一行应有 data: 前缀: {}",
        out
    );
    assert!(
        out.contains("data: line2\n"),
        "第二行应有 data: 前缀: {}",
        out
    );
    assert!(
        out.contains("data: line3\n"),
        "第三行应有 data: 前缀: {}",
        out
    );
    assert!(out.ends_with("\n\n"), "应以空行结束 event");
}

/// 空 event 名：应生成 `event: \n`。
#[test]
fn format_sse_event_empty_event_name() {
    let out = format_sse_event("", "payload");

    // Assert — event 名为空但仍保留 `event: ` 前缀
    assert_eq!(out, "event: \ndata: payload\n\n");
}

/// data 含特殊字符（引号、反斜杠、Unicode）：不应破坏 SSE 格式结构。
#[test]
fn format_sse_event_special_chars_in_data() {
    let cases = vec![
        r#"{"key":"value with \"quotes\""}"#,
        "中文测试数据",
        r#"{"nested":{"deep":[1,2,3]}}"#,
        "tab\there",
    ];

    for data in cases {
        let out = format_sse_event("message", data);
        // Assert — 格式结构不变：以 event: 开头，以 \n\n 结尾
        assert!(
            out.starts_with("event: message\ndata: "),
            "特殊字符不应破坏 SSE 前缀: data={}",
            data
        );
        assert!(out.ends_with("\n\n"), "应以空行结束");
    }
}

/// 大 payload（10KB JSON）：不 panic，格式完整。
#[test]
fn format_sse_event_large_data_does_not_panic() {
    // Arrange — 构造 10KB 的 JSON 字符串
    let large = format!(r#"{{"data":"{}"}}"#, "x".repeat(10_000));

    // Act
    let out = format_sse_event("message", &large);

    // Assert — 单行大 data，结构完整
    assert!(out.starts_with("event: message\n"));
    assert!(out.ends_with("\n\n"));
    assert!(
        out.len() > 10_000,
        "大 payload 不应被截断，实际长度 {}",
        out.len()
    );
}

/// 不变量：format_sse_event 对任意输入永不 panic（纯格式化函数）。
#[test]
fn format_sse_event_never_panics_on_various_inputs() {
    let inputs: Vec<(&str, &str)> = vec![
        ("", ""),
        ("a", "b"),
        ("\n", "\n"),
        ("\0", "\0"),
        ("emoji🎉", "🎉🎉"),
    ];
    for (event, data) in inputs {
        let _ = format_sse_event(event, data);
        // 不 panic 即通过
    }
}

// ====================================================================
// generate_session_id — 格式不变量
// ====================================================================

/// 生成的 session ID 应有 `mcp-` 前缀和 4 段 hex（H81 CSPRNG 方案）。
#[test]
fn generate_session_id_has_correct_format() {
    let id = pks_db::mcp::http_session::generate_session_id();

    // Assert — 格式：mcp-<8hex>-<8hex>-<8hex>-<8hex>
    assert!(
        id.starts_with("mcp-"),
        "session ID 应有 mcp- 前缀，实际: {}",
        id
    );
    let parts: Vec<&str> = id.split('-').collect();
    assert_eq!(
        parts.len(),
        5,
        "session ID 应有 5 段（mcp + 4 hex），实际: {}",
        id
    );
    assert_eq!(parts[0], "mcp", "第一段应为 mcp");
    for (i, part) in parts.iter().enumerate().skip(1).take(4) {
        assert_eq!(
            part.len(),
            8,
            "第 {} 段 hex 应为 8 字符，实际: {}",
            i,
            part
        );
        assert!(
            part.chars().all(|c| c.is_ascii_hexdigit()),
            "第 {} 段应全为 hex 字符，实际: {}",
            i,
            part
        );
    }
}

/// 连续生成的两个 session ID 应不同（CSPRNG 随机性）。
#[test]
fn generate_session_id_two_calls_produce_different_ids() {
    let id1 = pks_db::mcp::http_session::generate_session_id();
    let id2 = pks_db::mcp::http_session::generate_session_id();

    // Assert — 极大概率不同（128 位随机）
    assert_ne!(id1, id2, "两个 session ID 不应相同（128 位随机）");
}

// ====================================================================
// SessionManager — 生命周期边界
// ====================================================================

/// 空 session ID 查询：has() 应返回 false（显式空串检查）。
#[test]
fn session_manager_has_returns_false_for_empty_id() {
    let mgr = SessionManager::new();

    // Act & Assert — 源码 L67-69 显式检查空串
    assert!(!mgr.has(""), "空 session ID 不应存在");
}

/// 创建→查询→删除的完整生命周期。
#[test]
fn session_manager_create_has_remove_lifecycle() {
    let mgr = SessionManager::new();

    // Act
    let id = mgr.create();
    assert!(!id.is_empty(), "create 应返回非空 ID");

    // Assert — 创建后应存在
    assert!(mgr.has(&id), "新创建的 session 应存在");

    // Act — 删除
    mgr.remove(&id);

    // Assert — 删除后不存在
    assert!(!mgr.has(&id), "删除后的 session 不应存在");
}

/// 删除不存在的 session：不 panic（幂等）。
#[test]
fn session_manager_remove_nonexistent_does_not_panic() {
    let mgr = SessionManager::new();

    // Act & Assert — 删除不存在的 ID 不应 panic
    mgr.remove("nonexistent-id-12345");
    // 不 panic 即通过
}

/// 多次查询同一 session：每次都返回 true（刷新 last_seen）。
#[test]
fn session_manager_repeated_has_refreshes_last_seen() {
    let mgr = SessionManager::new();
    let id = mgr.create();

    // Act — 连续查询 5 次
    for i in 0..5 {
        assert!(
            mgr.has(&id),
            "第 {} 次查询应返回 true（刷新 last_seen）",
            i + 1
        );
    }
}

// ====================================================================
// build_sse_response — H82 session 劫持防护核心
// ====================================================================

/// 无效 session ID：build_sse_response 应返回 401 UNAUTHORIZED。
#[test]
fn build_sse_response_rejects_invalid_session_id() {
    // Arrange — 使用不存在的 session ID
    let server = make_server();

    // Act
    let result = build_sse_response(
        r#"{"jsonrpc":"2.0","method":"ping","id":1}"#,
        false,
        &server,
        "totally-fake-session-id",
        &SessionManager::new(),
    );

    // Assert — H82 防护：返回 401
    assert!(result.is_ok(), "build_sse_response 应返回 Ok(Response)");
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 401, "无效 session 应返回 401");
}

/// 空 session ID：同样应返回 401（SessionManager::has 对空串返回 false）。
#[test]
fn build_sse_response_rejects_empty_session_id() {
    let server = make_server();

    let result = build_sse_response("{}", false, &server, "", &SessionManager::new());

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 401, "空 session ID 应返回 401");
}

/// 有效 session + 单条请求：应返回 200 + text/event-stream。
#[test]
fn build_sse_response_valid_session_single_returns_sse() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    assert!(!session_id.is_empty(), "session 创建应成功");

    let server = make_server();

    // Act — 单条 ping 请求
    let result = build_sse_response(
        r#"{"jsonrpc":"2.0","method":"ping","id":1}"#,
        false,
        &server,
        &session_id,
        &mgr,
    );

    // Assert
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200, "有效 session 应返回 200");

    // Content-Type 应为 text/event-stream
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ct.contains("text/event-stream"),
        "Content-Type 应为 text/event-stream，实际: {}",
        ct
    );

    // Mcp-Session-Id header 应回传
    let sid = resp
        .headers()
        .get("dsqp-session-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(sid, session_id, "Mcp-Session-Id header 应回传 session ID");

    // 清理
    mgr.remove(&session_id);
}

/// 有效 session + 批量请求：走 build_batch_sse 分支，仍返回 SSE。
#[test]
fn build_sse_response_valid_session_batch_returns_sse() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    // Act — 批量请求（数组）
    let batch_body =
        r#"[{"jsonrpc":"2.0","method":"ping","id":1},{"jsonrpc":"2.0","method":"ping","id":2}]"#;
    let result = build_sse_response(batch_body, true, &server, &session_id, &mgr);

    // Assert
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        ct.contains("text/event-stream"),
        "批量请求也应返回 text/event-stream"
    );

    mgr.remove(&session_id);
}

/// 有效 session 的响应应包含 Cache-Control: no-cache 和 CORS headers。
#[test]
fn build_sse_response_sets_cache_control_and_cors_headers() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    let result = build_sse_response(
        r#"{"jsonrpc":"2.0","method":"ping","id":1}"#,
        false,
        &server,
        &session_id,
        &mgr,
    );
    let resp = result.unwrap();

    // Cache-Control
    let cc = resp
        .headers()
        .get("cache-control")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(cc, "no-cache", "SSE 响应应设 Cache-Control: no-cache");

    // CORS Origin
    let origin = resp
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert_eq!(origin, "*", "应设 Access-Control-Allow-Origin: *");

    // CORS Headers
    let allow_headers = resp
        .headers()
        .get("access-control-allow-headers")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        allow_headers.contains("Mcp-Session-Id"),
        "CORS headers 应包含 Mcp-Session-Id，实际: {}",
        allow_headers
    );

    mgr.remove(&session_id);
}

/// 有效 session 但请求体是非法 JSON：handle_raw 内部返回 error 响应，SSE 包装不 panic。
#[test]
fn build_sse_response_invalid_json_body_does_not_panic() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    // Act — 非法 JSON 请求体
    let result = build_sse_response("not valid json {{{", false, &server, &session_id, &mgr);

    // Assert — 不 panic，返回 200 + SSE（内容是 error JSON-RPC）
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    mgr.remove(&session_id);
}

/// 有效 session + 空请求体：handle_raw 对空串的处理，不应 panic。
#[test]
fn build_sse_response_empty_body_does_not_panic() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    let result = build_sse_response("", false, &server, &session_id, &mgr);

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    mgr.remove(&session_id);
}

/// 批量请求但 body 是空数组：handle_batch 返回空数组，SSE 包装正常。
#[test]
fn build_sse_response_batch_empty_array_returns_ok() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    let result = build_sse_response("[]", true, &server, &session_id, &mgr);

    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    mgr.remove(&session_id);
}

/// 批量请求但 body 不是数组（是对象）：handle_batch 解析为 Vec 失败，应返回错误 JSON。
#[test]
fn build_sse_response_batch_non_array_returns_error_in_sse() {
    let mgr = SessionManager::new();
    let session_id = mgr.create();
    let server = make_server();

    // Act — 对象而非数组
    let result = build_sse_response(
        r#"{"jsonrpc":"2.0","method":"ping","id":1}"#,
        true,
        &server,
        &session_id,
        &mgr,
    );

    // Assert — handle_batch 对非数组 JSON 返回 parse error，但 SSE 包装不崩溃
    assert!(result.is_ok());
    let resp = result.unwrap();
    assert_eq!(resp.status().as_u16(), 200);

    mgr.remove(&session_id);
}
