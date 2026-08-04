/// MCP 模块覆盖率补充测试
///
/// **目的**：为覆盖率仅 45.41% 的 MCP 模块补充关键测试
///
/// **覆盖重点**：
/// - src/dsqp/mod.rs 中的公共 API
/// - src/dsqp/http.rs 的 HTTP 处理逻辑
/// - src/dsqp/http_session.rs 的会话管理
/// - src/dsqp/http_sse.rs 的 SSE 事件流
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言
/// - 清晰的测试命名
///
/// **API 重设计同步说明（2025-11-25 之后）**：
/// MCP API 重设计后：
///   - `McpServer::new(db: PksDb) -> Self`（单参，返回 Self，不再返回 Result）。
///   - `McpConfig` 已移除（构造不再接受配置；端口/会话超时等概念迁移到 HTTP 传输层）。
///   - `McpServer` 上的会话/关闭方法（`is_shutdown`/`shutdown`/`create_session`/
///     `session_exists`/`remove_session`/`cleanup_expired_sessions`/
///     `generate_session_id`/`handle_request`）已移除——这些现在属于
///     `http-server` feature 下的 `SessionManager` / HTTP 传输层。
///   - `format_sse_event` 迁移到 `crate::mcp::http_sse`（`http-server` feature 下）。
///   - `build_json_response` / `build_error_response` 已移除，改用
///     `crate::mcp::server::jsonrpc::{success, error, error_with_data}`。
///
/// 因此：依赖已移除 API（McpConfig、会话方法、shutdown 路径、构造失败路径）
/// 的测试标记为 `#[ignore]` 并清空 Body；能映射到新 API（`handle_raw` /
/// jsonrpc 构造器 / SSE 格式化）的测试已改写保留。
use crate::engine::PksDb;
use crate::mcp::McpServer;

#[cfg(test)]
mod mcp_mod_tests {
    use super::*;

    /// 测试 MCP 服务器构造（新版 `new` 恒成功，返回 Self）。
    /// 原 `mcp_module_initialization_with_default_config` 依赖已移除的 McpConfig
    /// 与 `is_shutdown()`，这里改写为通过 `handle_raw` 验证构造物可用。
    #[test]
    fn mcp_server_construction_should_succeed() {
        // Arrange
        let db = PksDb::open_memory().expect("创建数据库失败");

        // Act — new 现在恒成功，返回 Self
        let server = McpServer::new(db);
        let resp = server.handle_raw(r#"{"jsonrpc":"2.0","method":"initialize","id":1}"#);

        // Assert
        assert_eq!(resp.jsonrpc, "2.0", "构造出的服务器应能处理 initialize");
    }

    /// 原：测试 MCP 服务器的关闭行为。
    /// MCP 重设计后 `shutdown()` / `is_shutdown()` 已从 McpServer 移除
    /// （生命周期现由 HTTP 传输层 / 进程退出管理），本测试已失效。
    #[test]
    #[ignore = "McpServer::shutdown/is_shutdown 在 MCP 重设计中已移除"]
    fn mcp_server_shutdown_should_be_graceful() {
        // 原 API（shutdown/is_shutdown）已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试 MCP 配置的默认值。
    /// McpConfig 在重设计中已整体移除，本测试不再适用。
    #[test]
    #[ignore = "McpConfig 已移除，原配置默认值测试不再适用"]
    fn mcp_config_default_values_should_be_sane() {
        // McpConfig 已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试 MCP 配置的自定义值。
    /// McpConfig 在重设计中已整体移除，本测试不再适用。
    #[test]
    #[ignore = "McpConfig 已移除，原自定义配置测试不再适用"]
    fn mcp_config_custom_values_should_be_preserved() {
        // McpConfig 已移除，保留骨架以记录历史覆盖意图。
    }
}

#[cfg(test)]
mod http_session_tests {
    // NOTE: 本模块下所有测试原依赖 McpServer 上的会话管理方法
    // （generate_session_id / create_session / session_exists /
    //  remove_session / cleanup_expired_sessions）。这些方法在 MCP 重设计后
    //  已从 McpServer 移除，会话管理迁移到 `http-server` feature 下的
    //  `SessionManager`（见 src/dsqp/http_session.rs）。本补充测试文件不引入
    //  新依赖，故将原会话测试一律标记为 #[ignore] 并清空 Body。

    #[test]
    #[ignore = "McpServer::generate_session_id 已移除（迁移至 SessionManager）"]
    fn session_id_generation_should_be_unique() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    #[test]
    #[ignore = "McpServer::create_session 已移除（迁移至 SessionManager）"]
    fn session_creation_should_succeed() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    #[test]
    #[ignore = "McpServer::session_exists 已移除（迁移至 SessionManager）"]
    fn session_lookup_should_return_correct_session() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    #[test]
    #[ignore = "McpServer::remove_session 已移除（迁移至 SessionManager）"]
    fn session_deletion_should_remove_session() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    #[test]
    #[ignore = "McpServer::cleanup_expired_sessions 已移除（迁移至 SessionManager）"]
    fn session_expiration_should_cleanup_old_sessions() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    #[test]
    #[ignore = "McpServer 会话方法已移除；原并发会话测试不再适用"]
    fn concurrent_session_creation_should_not_corrupt() {
        // 原 API（create_session / Barrier 直接 clone）已移除/失效，
        // 保留骨架以记录历史覆盖意图。
    }
}

/// SSE 事件流测试。
///
/// `format_sse_event` 现位于 `crate::mcp::http_sse`，受 `http-server` feature
/// 门控。未启用该 feature 时整个模块被排除编译，避免 E0425。
#[cfg(all(test, feature = "http-server"))]
mod http_sse_tests {
    use super::*;

    /// 测试 SSE 事件格式化
    #[test]
    fn sse_event_format_should_match_standard() {
        // Arrange
        let event_name = "update";
        let data = r#"{"status": "ok"}"#;

        // Act
        let formatted = crate::mcp::http_sse::format_sse_event(event_name, data);

        // Assert
        assert!(formatted.contains("event:"), "应该包含 event 字段");
        assert!(formatted.contains(event_name), "应该包含事件名称");
        assert!(formatted.contains("data:"), "应该包含 data 字段");
        assert!(formatted.contains(data), "应该包含数据内容");
        assert!(formatted.contains("\n\n"), "应该以双换行符结束");
    }

    /// 测试 SSE 空数据处理
    #[test]
    fn sse_empty_data_should_be_formatted() {
        // Arrange
        let event_name = "heartbeat";
        let empty_data = "";

        // Act
        let formatted = crate::mcp::http_sse::format_sse_event(event_name, empty_data);

        // Assert
        assert!(
            formatted.contains("data:"),
            "即使数据为空也应该包含 data 字段"
        );
        assert!(formatted.contains("event:heartbeat"), "应该包含事件名称");
    }

    /// 测试 SSE 多行数据处理
    #[test]
    fn sse_multiline_data_should_be_formatted_correctly() {
        // Arrange
        let event_name = "progress";
        let multiline_data = r#"{"step": 1
"status": "processing"
"total": 100}"#;

        // Act
        let formatted = crate::mcp::http_sse::format_sse_event(event_name, multiline_data);

        // Assert
        assert!(formatted.contains("event:progress"), "应该包含事件名称");
        // SSE 标准要求多行数据每行都以 data: 开头
        let data_lines: Vec<_> = formatted
            .lines()
            .filter(|l| l.starts_with("data:"))
            .collect();
        assert!(data_lines.len() >= 3, "多行数据应该被正确格式化");
    }

    /// 测试 SSE 特殊字符转义
    #[test]
    fn sse_special_characters_should_be_escaped() {
        // Arrange
        let event_name = "message";
        let data_with_special = "Line 1\nLine 2\r\nLine 3";

        // Act
        let formatted = crate::mcp::http_sse::format_sse_event(event_name, data_with_special);

        // Assert
        assert!(formatted.contains("event:message"), "应该包含事件名称");
        // 验证格式化后仍然是有效的 SSE 格式
        assert!(formatted.lines().count() > 2, "SSE 事件应该有多行");
    }

    /// 测试 SSE 大数据处理
    #[test]
    fn sse_large_data_should_be_handled() {
        // Arrange
        let event_name = "bulk";
        let large_data = "x".repeat(10000);

        // Act
        let formatted = crate::mcp::http_sse::format_sse_event(event_name, &large_data);

        // Assert
        assert!(formatted.contains("event:bulk"), "应该包含事件名称");
        assert!(formatted.contains("data:"), "应该包含 data 字段");
        assert!(formatted.len() > large_data.len(), "格式化后的内容应该更长");
    }
}

#[cfg(test)]
mod http_helpers_tests {
    use crate::mcp::server::jsonrpc;
    use serde_json::json;

    // 原 `build_json_response` / `build_error_response`（返回 HTTP 响应字符串）
    // 已移除。这里改用 `jsonrpc::success` / `jsonrpc::error` / `jsonrpc::error_with_data`
    // 构造 JsonRpcResponse，并按其字段（jsonrpc/id/result/error）断言。

    /// 测试 jsonrpc 成功响应构造（替代原 http_response_build...）。
    #[test]
    fn jsonrpc_success_response_should_include_required_fields() {
        // Act
        let resp = jsonrpc::success(Some(json!(1)), json!({"result": "ok"}));

        // Assert
        assert_eq!(resp.jsonrpc, "2.0", "jsonrpc 版本应为 2.0");
        assert_eq!(resp.id, Some(json!(1)), "id 应透传");
        assert!(resp.result.is_some(), "应包含 result");
        assert!(resp.error.is_none(), "success 不应包含 error");
    }

    /// 测试 jsonrpc 错误响应构造（替代原 http_error_response...）。
    #[test]
    fn jsonrpc_error_response_should_include_error_details() {
        // Act
        let resp = jsonrpc::error(Some(json!(1)), -32600, "Invalid request");

        // Assert
        let err = resp.error.as_ref().expect("error 应存在");
        assert_eq!(err.code, -32600, "应包含错误码");
        assert_eq!(err.message, "Invalid request", "应包含错误消息");
        assert!(resp.result.is_none(), "error 响应不应包含 result");
    }

    /// 测试 jsonrpc 带附加数据的错误响应构造（替代原 http_cors_headers...，
    /// CORS 头概念在 jsonrpc 响应中不存在，改为覆盖 error_with_data 构造器）。
    #[test]
    fn jsonrpc_error_with_data_should_preserve_data() {
        // Arrange
        let data = json!({"field": "age", "line": 7});

        // Act
        let resp = jsonrpc::error_with_data(Some(json!(2)), -32602, "Invalid params", data.clone());

        // Assert
        let err = resp.error.as_ref().expect("error 应存在");
        assert_eq!(err.code, -32602, "code 应精确保留");
        assert_eq!(err.message, "Invalid params", "message 应精确保留");
        assert_eq!(err.data, Some(data), "附加 data 应完整保留");
    }
}

#[cfg(test)]
mod integration_tests {
    use super::*;

    /// 测试完整的 MCP 请求-响应流程（改写为 handle_raw）。
    /// 原 `handle_request(session, json) -> Result<String>` 已移除，
    /// 改用 `handle_raw(json) -> JsonRpcResponse`。
    #[test]
    fn mcp_full_request_response_flow_should_work() {
        // Arrange
        let db = PksDb::open_memory().expect("创建数据库失败");
        let server = McpServer::new(db);
        let request = r#"{"jsonrpc": "2.0", "method": "initialize", "id": 1}"#;

        // Act
        let resp = server.handle_raw(request);

        // Assert
        assert_eq!(resp.jsonrpc, "2.0", "响应应为 JSON-RPC 2.0 格式");
        assert!(
            resp.result.is_some() || resp.error.is_some(),
            "响应应该包含 result 或 error"
        );
    }

    /// 原：测试无效会话 ID 的请求。
    /// `handle_request(session, ...)` 与会话校验逻辑已从 stdio McpServer 移除
    /// （会话是 HTTP 传输层概念），本测试已失效。
    #[test]
    #[ignore = "会话 ID 校验已迁移至 HTTP 传输层，stdio McpServer 不再处理会话"]
    fn mcp_request_with_invalid_session_should_fail() {
        // 原 API（handle_request + 会话）已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试 MCP 服务器关闭后拒绝新请求。
    /// `shutdown()` / `is_shutdown()` 已从 McpServer 移除，本测试已失效。
    #[test]
    #[ignore = "McpServer::shutdown 已移除，关闭拒绝请求的测试不再适用"]
    fn mcp_server_shutdown_should_reject_requests() {
        // 原 API（shutdown）已移除，保留骨架以记录历史覆盖意图。
    }

    /// 测试并发请求处理（改写为并发 handle_raw）。
    /// `handle_raw(&self, ..)` 仅需共享引用，可安全并发调用；
    /// Barrier 用 `Arc<Barrier>` 跨线程传递（Barrier 未 impl Clone）。
    #[test]
    fn mcp_concurrent_requests_should_be_handled() {
        // Arrange
        let db = PksDb::open_memory().expect("创建数据库失败");
        let server = std::sync::Arc::new(McpServer::new(db));
        let num_requests = 10;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(num_requests));

        // Act
        let mut handles = vec![];
        for i in 0..num_requests {
            let server_clone = std::sync::Arc::clone(&server);
            let barrier_clone = std::sync::Arc::clone(&barrier);
            let request = format!(
                r#"{{"jsonrpc": "2.0", "method": "initialize", "id": {}}}"#,
                i
            );

            let handle = std::thread::spawn(move || {
                barrier_clone.wait();
                server_clone.handle_raw(&request)
            });
            handles.push(handle);
        }

        let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // Assert — 全部返回且均为合法 JSON-RPC 2.0 响应（无 panic）
        assert_eq!(results.len(), num_requests, "所有请求都应返回响应");
        assert!(
            results.iter().all(|r| r.jsonrpc == "2.0"),
            "所有响应应为 JSON-RPC 2.0"
        );
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;

    /// 原：测试超大会话 ID。`session_exists` 已从 McpServer 移除，本测试已失效。
    #[test]
    #[ignore = "McpServer::session_exists 已移除（迁移至 SessionManager）"]
    fn extremely_long_session_id_should_be_handled() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试空会话 ID。`session_exists` 已从 McpServer 移除，本测试已失效。
    #[test]
    #[ignore = "McpServer::session_exists 已移除（迁移至 SessionManager）"]
    fn empty_session_id_should_be_rejected() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试特殊字符会话 ID。`session_exists` 已从 McpServer 移除。
    #[test]
    #[ignore = "McpServer::session_exists 已移除（迁移至 SessionManager）"]
    fn session_id_with_special_characters_should_be_handled() {
        // 原 API 已移除，保留骨架以记录历史覆盖意图。
    }

    /// 测试超大请求（改写为 handle_raw）。
    /// `handle_raw` 内部解析 JSON，超大但合法的请求不应 panic。
    #[test]
    fn extremely_large_request_should_be_handled() {
        // Arrange
        let db = PksDb::open_memory().expect("创建数据库失败");
        let server = McpServer::new(db);
        let large_payload = "x".repeat(1_000_000);
        let large_request = format!(
            r#"{{"jsonrpc": "2.0", "method": "test", "params": "{}", "id": 1}}"#,
            large_payload
        );

        // Act — 关键：不应 panic
        let resp = server.handle_raw(&large_request);

        // Assert — 返回合法响应即可（"test" 方法 → method not found error）
        assert_eq!(
            resp.jsonrpc, "2.0",
            "不应 panic，且应返回 JSON-RPC 2.0 响应"
        );
    }

    /// 测试无效 JSON 请求（改写为 handle_raw）。
    /// `handle_raw` 对解析失败返回 -32700 Parse error。
    #[test]
    fn invalid_json_request_should_return_error() {
        // Arrange
        let db = PksDb::open_memory().expect("创建数据库失败");
        let server = McpServer::new(db);
        let invalid_json = "{invalid json";

        // Act
        let resp = server.handle_raw(invalid_json);

        // Assert
        assert!(resp.error.is_some(), "无效 JSON 应返回 error 响应");
        let err = resp.error.as_ref().expect("error 应存在");
        assert_eq!(err.code, -32700, "解析错误码应为 -32700");
    }

    /// 原：测试零端口配置。
    /// McpConfig 已移除，`new` 现恒成功（不再校验端口），本测试已失效。
    #[test]
    #[ignore = "McpConfig 已移除；new 现恒成功，端口校验路径不再存在"]
    fn zero_port_config_should_be_rejected_or_corrected() {
        // 原 API（McpConfig + 构造失败路径）已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试最大端口配置。
    /// McpConfig 已移除，本测试已失效。
    #[test]
    #[ignore = "McpConfig 已移除；new 现恒成功，端口校验路径不再存在"]
    fn max_port_config_should_be_accepted() {
        // 原 API（McpConfig + 构造失败路径）已移除，保留骨架以记录历史覆盖意图。
    }

    /// 原：测试超端口配置（期望构造失败）。
    /// `new` 现恒成功（返回 Self），构造失败路径已不存在，本测试已失效。
    #[test]
    #[ignore = "McpServer::new 现在恒成功，原失败路径测试已失效"]
    fn port_beyond_max_should_be_rejected() {
        // 原 API（McpConfig + 构造失败路径）已移除，保留骨架以记录历史覆盖意图。
    }
}
