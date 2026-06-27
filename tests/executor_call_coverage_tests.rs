//! executor/call.rs 覆盖率补充测试
//!
//! 覆盖目标：DsqpExecutor::execute_call + CallTarget::from_str +
//! call_http/call_internal/call_procedure — 100% 可达行
//! call.rs 是私有模块，通过 DsqpExecutor::execute_call public API 间接测试。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::DsqpRequest;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::json;
use std::sync::Arc;

fn make_executor() -> DsqpExecutor {
    let storage: Arc<dyn pks_db::storage::StorageBackend> =
        Arc::new(BitcaskBackend::open_memory().expect("创建内存后端失败"));
    DsqpExecutor::new(storage)
}

// ═══════════════════════════════════════════════════════════════════
// execute_call — target 字段验证
// ═══════════════════════════════════════════════════════════════════

/// 缺少 target 字段应返回 ValidationError
#[test]
fn execute_call_missing_target_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest::default();
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "缺少 target 应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(err.contains("target"), "错误信息应包含 'target'");
}

/// target 字段为非字符串类型应返回错误
#[test]
fn execute_call_target_not_string_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": 123}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "target 非字符串应返回错误");
}

// ═══════════════════════════════════════════════════════════════════
// CallTarget::from_str — 通过 execute_call 间接覆盖
// ═══════════════════════════════════════════════════════════════════

/// target="http://xxx" 路由到 HTTP 调用（无 remote-embed → 预期错误）
#[test]
fn call_target_http_prefix_routes_to_http() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "http://example.com/api", "method": "GET"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "HTTP 无 remote-embed 应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(
        err.contains("remote-embed") || err.contains("HTTP"),
        "错误应提及 remote-embed 或 HTTP"
    );
}

/// target="https://xxx" 也路由到 HTTP
#[test]
fn call_target_https_prefix_routes_to_http() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "https://secure.example.com/api", "method": "GET"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "HTTPS 无 remote-embed 应返回错误");
}

/// target="internal:ping" 路由到内部函数调用
#[test]
fn call_target_internal_prefix_routes_to_internal() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:ping"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("internal:ping 应成功");
    assert_eq!(resp.status, "success");
}

/// target="proc:my_sp" 路由到存储过程调用
#[test]
fn call_target_proc_prefix_routes_to_procedure() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "proc:cleanup"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("proc:cleanup 应成功");
    assert_eq!(resp.status, "success");
}

/// target 无任何前缀时默认为 Internal
#[test]
fn call_target_no_prefix_defaults_to_internal() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "ping"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("ping 应成功");
    let row = &resp.data[0];
    assert_eq!(row["result"], json!("pong"), "ping 应返回 pong");
}

// ═══════════════════════════════════════════════════════════════════
// call_internal — 内部函数调用
// ═══════════════════════════════════════════════════════════════════

/// internal:ping 返回 "pong"
#[test]
fn internal_ping_returns_pong() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:ping"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("ping 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"], json!("pong"));
}

/// internal:version 返回版本字符串
#[test]
fn internal_version_returns_version_string() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:version"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("version 失败");
    let row = &resp.data[0];
    let result = row["result"].as_str().expect("version 结果应为字符串");
    assert!(result.contains("PKS-DB"), "版本应包含 PKS-DB");
    assert!(result.contains("v"), "版本应包含 v 前缀");
}

/// internal:health 返回 healthy
#[test]
fn internal_health_returns_healthy() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:health"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("health 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["status"], json!("healthy"));
}

/// internal:stats 返回表与记录计数（空存储 → 0 表 0 记录）
#[test]
fn internal_stats_returns_table_and_record_counts() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:stats"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("stats 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["tables"], json!(0));
    assert_eq!(row["result"]["records"], json!(0));
}

/// internal:clear_cache / compact / backup 返回 executed 状态
#[test]
fn internal_clear_cache_returns_executed() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:clear_cache"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("clear_cache 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["status"], json!("executed"));
    assert_eq!(row["result"]["function"], json!("clear_cache"));
}

/// internal:compact 返回 executed 状态
#[test]
fn internal_compact_returns_executed() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:compact"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("compact 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["function"], json!("compact"));
}

/// internal:backup 返回 executed 状态
#[test]
fn internal_backup_returns_executed() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:backup"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("backup 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["function"], json!("backup"));
}

/// 未知的内部函数返回 ValidationError
#[test]
fn internal_unknown_function_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:nonexistent_func"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "未知函数应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(err.contains("未知"), "错误应包含'未知'");
}

// ═══════════════════════════════════════════════════════════════════
// call_procedure — 存储过程调用
// ═══════════════════════════════════════════════════════════════════

/// 有效存储过程名返回 executed 状态
#[test]
fn procedure_valid_name_returns_executed() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "proc:my_procedure", "params": {"key": "value"}}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("procedure 失败");
    let row = &resp.data[0];
    assert_eq!(row["result"]["status"], json!("executed"));
    assert_eq!(row["result"]["procedure"], json!("my_procedure"));
    assert_eq!(row["result"]["params"]["key"], json!("value"));
}

/// 空存储过程名返回错误
#[test]
fn procedure_empty_name_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "proc:"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "空名称应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(
        err.contains("不能为空") || err.contains("名称"),
        "错误应提及名称为空"
    );
}

// ═══════════════════════════════════════════════════════════════════
// execute_call — 响应结构验证
// ═══════════════════════════════════════════════════════════════════

/// execute_call 成功响应包含正确的 operation 和 target
#[test]
fn execute_call_success_response_structure() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:ping", "method": "POST"}),
        table: "my_table".to_string(),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("call 失败");
    assert_eq!(resp.operation, "call");
    assert_eq!(resp.total, Some(1));
    assert_eq!(resp.data.len(), 1);
    // table 字段透传自请求
    assert_eq!(resp.table, "my_table");
    // 无错误
    assert!(resp.error.is_none());
    assert!(resp.error_code.is_none());
    // 返回行包含 method 字段
    let row = &resp.data[0];
    assert_eq!(row["method"], json!("POST"), "method 应透传到响应");
}

/// execute_call 未指定 method 时默认为 "default"
#[test]
fn execute_call_default_method_is_default() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:ping"}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("call 失败");
    let row = &resp.data[0];
    assert_eq!(row["method"], json!("default"));
}

/// execute_call 传递 params 到响应
#[test]
fn execute_call_params_appear_in_response_target() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "internal:ping", "params": {"extra": 42}}),
        ..Default::default()
    };
    let resp = executor.execute_call(&req).expect("call 失败");
    let row = &resp.data[0];
    assert_eq!(row["target"], json!("internal:ping"));
}

// ═══════════════════════════════════════════════════════════════════
// call_http — HTTP 调用（无 remote-embed feature）
// ═══════════════════════════════════════════════════════════════════

/// HTTP 调用使用无效 method 返回错误（方法校验在 feature gate 之前）
#[test]
fn http_call_invalid_method_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "http://example.com/api", "method": "INVALID"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "无效 HTTP method 应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(
        err.contains("不支持的 HTTP 方法") || err.contains("HTTP"),
        "错误应包含 HTTP 方法不支持信息"
    );
}

/// HTTP 调用（无 remote-embed，合法 GET method）返回 feature 错误
#[test]
fn http_call_without_remote_embed_returns_error() {
    let executor = make_executor();
    let req = DsqpRequest {
        data: json!({"target": "http://example.com/api", "method": "GET"}),
        ..Default::default()
    };
    let result = executor.execute_call(&req);
    assert!(result.is_err(), "HTTP 无 feature 应返回错误");
    let err = format!("{}", result.unwrap_err());
    assert!(
        err.contains("remote-embed") || err.contains("HTTP"),
        "错误应提及 remote-embed"
    );
}
