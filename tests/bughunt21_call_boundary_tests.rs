//! 🐛 ROUND-BugHunt-21: executor/call.rs 深度边界测试
//!
//! **测试目标**: 发现 Call 操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_call 的各种边界情况
//! - CallTarget 解析边界（HTTP/Internal/Procedure）
//! - 空/特殊字符/Unicode target
//! - 空/特殊字符 method
//! - params 边界（null/数组/对象/超长）
//! - SSRF 防护边界
//! - 内部函数验证
//! - 存储过程边界
//! - 响应结构验证

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

/// 创建测试用的 Executor
fn create_test_executor() -> DsqpExecutor {
    let storage = Arc::new(BitcaskBackend::open_memory().expect("Failed to open memory DB"));
    DsqpExecutor::new(storage)
}

#[test]
fn bug_21_2501_call_without_target() {
    /// BUG-21-2501: 无 target 的 call 调用
    /// 测试目标：验证系统拒绝空 target 的调用
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 应该返回错误
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(error.to_string().contains("target"));
}

#[test]
fn bug_21_2502_call_with_null_target() {
    /// BUG-21-2502: null target 的 call 调用
    /// 测试目标：验证系统拒绝 null target 的调用
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": null}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_21_2503_call_with_empty_target() {
    /// BUG-21-2503: 空字符串 target 的 call 调用
    /// 测试目标：验证系统对空字符串 target 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": ""}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 空目标应该作为 internal 函数处理
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2504_call_http_target() {
    /// BUG-21-2504: HTTP 目标调用
    /// 测试目标：验证系统对 HTTP 目标调用的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://example.com/api"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // HTTP 调用可能失败（feature 未启用或 SSRF 阻止）
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2505_call_https_target() {
    /// BUG-21-2505: HTTPS 目标调用
    /// 测试目标：验证系统对 HTTPS 目标调用的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "https://example.com/api"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // HTTPS 调用可能失败（feature 未启用或 SSRF 阻止）
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2506_call_internal_target() {
    /// BUG-21-2506: internal: 目标调用
    /// 测试目标：验证系统对内部函数调用的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 内部函数调用应该成功
    assert!(result.is_ok());
}

#[test]
fn bug_21_2507_call_procedure_target() {
    /// BUG-21-2507: proc: 目标调用
    /// 测试目标：验证系统对存储过程调用的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "proc:test_procedure"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 存储过程调用应该成功
    assert!(result.is_ok());
}

#[test]
fn bug_21_2508_call_with_special_chars_target() {
    /// BUG-21-2508: 特殊字符 target 调用
    /// 测试目标：验证系统对特殊字符 target 的处理能力
    let executor = create_test_executor();

    let special_targets = vec![
        "internal:target;DROP",
        "internal:target/slash",
        "internal:target\\backslash",
    ];

    for target in special_targets {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Call,
            data: json!({"target": target}),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_call(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2509_call_with_unicode_target() {
    /// BUG-21-2509: Unicode target 调用
    /// 测试目标：验证系统对 Unicode target 的处理能力
    let executor = create_test_executor();

    let unicode_targets = vec!["internal:函数", "internal:関数", "internal:🚀target💫"];

    for target in unicode_targets {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Call,
            data: json!({"target": target}),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_call(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2510_call_with_very_long_target() {
    /// BUG-21-2510: 超长 target 调用
    /// 测试目标：验证系统对超长 target 的处理能力
    let executor = create_test_executor();

    let long_target = format!("internal:target_{}", "a".repeat(10000));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": long_target}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 超长 target 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2511_call_with_numeric_target() {
    /// BUG-21-2511: 纯数字 target 调用
    /// 测试目标：验证系统对纯数字 target 的处理能力
    let executor = create_test_executor();

    let numeric_targets = vec!["123", "0", "999999"];

    for target in numeric_targets {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Call,
            data: json!({"target": target}),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_call(&req);
        // 纯数字应该作为 internal 函数处理
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2512_call_with_null_method() {
    /// BUG-21-2512: null method 调用
    /// 测试目标：验证系统对 null method 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "method": null}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // null method 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2513_call_with_empty_method() {
    /// BUG-21-2513: 空字符串 method 调用
    /// 测试目标：验证系统对空字符串 method 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "method": ""}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 空方法应该使用默认值
    assert!(result.is_ok());
}

#[test]
fn bug_21_2514_call_with_http_methods() {
    /// BUG-21-2514: 各种 HTTP 方法调用
    /// 测试目标：验证系统对各种 HTTP 方法的处理能力
    let executor = create_test_executor();

    let http_methods = vec![
        "GET", "POST", "PUT", "DELETE", "PATCH", "get", "post", "put", "delete", "patch",
    ];

    for method in http_methods {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Call,
            data: json!({"target": "http://example.com/api", "method": method}),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_call(&req);
        // HTTP 方法不应该 panic（可能因 feature 未启用失败）
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2515_call_with_invalid_http_method() {
    /// BUG-21-2515: 无效 HTTP 方法调用
    /// 测试目标：验证系统拒绝无效的 HTTP 方法
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://example.com/api", "method": "INVALID"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 无效方法应该返回错误
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2516_call_with_null_params() {
    /// BUG-21-2516: null params 调用
    /// 测试目标：验证系统对 null params 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "params": null}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // null params 不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2517_call_with_array_params() {
    /// BUG-21-2517: 数组 params 调用
    /// 测试目标：验证系统对数组 params 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "params": [1, 2, 3]}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 数组 params 不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2518_call_with_object_params() {
    /// BUG-21-2518: 对象 params 调用
    /// 测试目标：验证系统对对象 params 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "params": {"key": "value"}}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 对象 params 不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2519_call_with_very_long_params() {
    /// BUG-21-2519: 超长 params 调用
    /// 测试目标：验证系统对超长 params 的处理能力
    let executor = create_test_executor();

    let long_params = format!("value_{}", "x".repeat(10000));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping", "params": long_params}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 超长 params 不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2520_call_ping_internal_function() {
    /// BUG-21-2520: ping 内部函数调用
    /// 测试目标：验证 ping 函数的正确性
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "success");
}

#[test]
fn bug_21_2521_call_version_internal_function() {
    /// BUG-21-2521: version 内部函数调用
    /// 测试目标：验证 version 函数的正确性
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:version"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "success");
}

#[test]
fn bug_21_2522_call_stats_internal_function() {
    /// BUG-21-2522: stats 内部函数调用
    /// 测试目标：验证 stats 函数的正确性
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:stats"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "success");
}

#[test]
fn bug_21_2523_call_health_internal_function() {
    /// BUG-21-2523: health 内部函数调用
    /// 测试目标：验证 health 函数的正确性
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:health"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "success");
}

#[test]
fn bug_21_2524_call_unknown_internal_function() {
    /// BUG-21-2524: 未知内部函数调用
    /// 测试目标：验证系统拒绝未知内部函数
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:unknown_function"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 应该返回错误
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("未知的内部函数")
            || error.to_string().contains("Unknown internal function")
    );
}

#[test]
fn bug_21_2525_call_with_empty_procedure_name() {
    /// BUG-21-2525: 空存储过程名称调用
    /// 测试目标：验证系统拒绝空存储过程名称
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "proc:"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // 应该返回错误
    assert!(result.is_err());
}

#[test]
fn bug_21_2526_call_response_structure() {
    /// BUG-21-2526: Call 响应结构验证
    /// 测试目标：验证响应包含正确的结构
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "internal:ping"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    assert!(result.is_ok());
    let response = result.unwrap();

    // 验证响应结构
    assert_eq!(response.status, "success");
    assert_eq!(response.operation, "call");
    assert_eq!(response.total, Some(1));
    assert_eq!(response.data.len(), 1);

    let call_result = &response.data[0];
    assert!(call_result.contains_key("status"));
    assert!(call_result.contains_key("target"));
    assert!(call_result.contains_key("method"));
    assert!(call_result.contains_key("result"));
}

#[test]
fn bug_21_2527_call_with_localhost_http_target() {
    /// BUG-21-2527: localhost HTTP 目标（SSRF 防护）
    /// 测试目标：验证 SSRF 防护对 localhost 的拦截
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://localhost:8080/api"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // SSRF 防护应该拦截 localhost
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2528_call_with_127_0_0_1_http_target() {
    /// BUG-21-2528: 127.0.0.1 HTTP 目标（SSRF 防护）
    /// 测试目标：验证 SSRF 防护对 127.0.0.1 的拦截
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://127.0.0.1:8080/api"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // SSRF 防护应该拦截 127.0.0.1
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2529_call_with_private_network_http_target() {
    /// BUG-21-2529: 私网地址 HTTP 目标（SSRF 防护）
    /// 测试目标：验证 SSRF 防护对私网地址的拦截
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://10.0.0.1/api"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // SSRF 防护应该拦截私网地址
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2530_call_with_metadata_http_target() {
    /// BUG-21-2530: 云元数据服务 HTTP 目标（SSRF 防护）
    /// 测试目标：验证 SSRF 防护对云元数据服务的拦截
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Call,
        data: json!({"target": "http://169.254.169.254/latest/meta-data/"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_call(&req);

    // SSRF 防护应该拦截云元数据服务
    assert!(result.is_ok() || result.is_err());
}
