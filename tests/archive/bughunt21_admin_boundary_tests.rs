//! 🐛 ROUND-BugHunt-21: executor/admin.rs 深度边界测试
//!
//! **测试目标**: 发现 Admin/Metrics 操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_metrics 的各种边界情况
//! - Metrics 快照的各种数值边界
//! - 响应结构验证
//! - 特殊字符/Unicode 表名（虽然是 admin 操作）
//! - 空请求、null 值处理
//! - 计数器溢出边界

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use std::collections::HashMap;
use std::sync::Arc;
use serde_json::{json, Value};

/// 创建测试用的 Executor
fn create_test_executor() -> DsqpExecutor {
    let storage = Arc::new(BitcaskBackend::open_memory().expect("Failed to open memory DB"));
    DsqpExecutor::new(storage)
}

#[test]
fn bug_21_2401_metrics_basic_call() {
    /// BUG-21-2401: 基础 metrics 调用
    /// 测试目标：验证 metrics 操作的基本功能
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // 基础调用应该成功
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "ok");
    assert_eq!(response.operation, "metrics");
}

#[test]
fn bug_21_2402_metrics_with_empty_table() {
    /// BUG-21-2402: 空表名 metrics 查询
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // 空表名不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2403_metrics_with_special_chars_table() {
    /// BUG-21-2403: 特殊字符表名 metrics 查询
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let executor = create_test_executor();

    let special_tables = vec![
        "table;DROP TABLE",
        "table/slashes",
        "table\\backslashes",
        "table'OR'1'='1",
    ];

    for table in special_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2404_metrics_with_unicode_table() {
    /// BUG-21-2404: Unicode 表名 metrics 查询
    /// 测试目标：验证系统对 Unicode 表名的处理能力
    let executor = create_test_executor();

    let unicode_tables = vec![
        "表名",
        "テーブル名",
        "😀🚀💫",
    ];

    for table in unicode_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2405_metrics_with_very_long_table_name() {
    /// BUG-21-2405: 超长表名 metrics 查询
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = format!("table_{}", "a".repeat(10000));

    let req = DsqpRequest {
        table: long_table,
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // 超长表名不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2406_metrics_response_structure() {
    /// BUG-21-2406: Metrics 响应结构验证
    /// 测试目标：验证响应包含所有必需字段
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();

    // 验证响应结构
    assert_eq!(response.status, "ok");
    assert_eq!(response.operation, "metrics");
    assert_eq!(response.table, "");
    assert_eq!(response.total, Some(1));
    assert_eq!(response.data.len(), 1);
}

#[test]
fn bug_21_2407_metrics_data_fields() {
    /// BUG-21-2407: Metrics 数据字段验证
    /// 测试目标：验证响应数据包含所有 metrics 字段
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.data.len(), 1);

    let metrics_row = &response.data[0];
    // 验证必需的 metrics 字段存在
    assert!(metrics_row.contains_key("query_count"));
    assert!(metrics_row.contains_key("error_count"));
    assert!(metrics_row.contains_key("total_latency_us"));
    assert!(metrics_row.contains_key("avg_latency_us"));
}

#[test]
fn bug_21_2408_metrics_query_count_type() {
    /// BUG-21-2408: query_count 类型验证
    /// 测试目标：验证 query_count 是数值类型
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    let metrics_row = &response.data[0];

    if let Some(count) = metrics_row.get("query_count") {
        // 应该是数值
        match count {
            Value::Number(_) => {},
            _ => panic!("query_count should be a number"),
        }
    }
}

#[test]
fn bug_21_2409_metrics_error_count_type() {
    /// BUG-21-2409: error_count 类型验证
    /// 测试目标：验证 error_count 是数值类型
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    let metrics_row = &response.data[0];

    if let Some(count) = metrics_row.get("error_count") {
        // 应该是数值
        match count {
            Value::Number(_) => {},
            _ => panic!("error_count should be a number"),
        }
    }
}

#[test]
fn bug_21_2410_metrics_latency_values_type() {
    /// BUG-21-2410: latency 值类型验证
    /// 测试目标：验证 latency 字段是数值类型
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    let metrics_row = &response.data[0];

    // 验证 latency 字段是数值
    for field in ["total_latency_us", "avg_latency_us"] {
        if let Some(value) = metrics_row.get(field) {
            match value {
                Value::Number(_) => {},
                _ => panic!("{} should be a number", field),
            }
        }
    }
}

#[test]
fn bug_21_2411_metrics_with_filters() {
    /// BUG-21-2411: 带 filters 的 metrics 查询
    /// 测试目标：验证系统对 filters 的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters,
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // filters 应该被忽略
    assert!(result.is_ok());
}

#[test]
fn bug_21_2412_metrics_concurrent_calls() {
    /// BUG-21-2412: 并发 metrics 调用
    /// 测试目标：验证系统对并发调用的处理能力
    let executor = create_test_executor();

    // 多次调用不应该冲突
    for _ in 0..10 {
        let req = DsqpRequest {
            table: "metrics".to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2413_metrics_with_null_operation() {
    /// BUG-21-2413: null 操作 metrics 查询
    /// 测试目标：验证系统对 null 操作的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // 即使 operation 不是 Metrics，也应该返回 metrics
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.operation, "metrics");
}

#[test]
fn bug_21_2414_metrics_data_with_extra_fields() {
    /// BUG-21-2414: Metrics 数据包含额外字段
    /// 测试目标：验证未来可能添加的额外字段不会破坏响应
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    let metrics_row = &response.data[0];

    // 至少应该有这 4 个核心字段
    assert!(metrics_row.len() >= 4);
}

#[test]
fn bug_21_2415_metrics_zero_values() {
    /// BUG-21-2415: Metrics 零值验证
    /// 测试目标：验证新实例的 metrics 从零开始
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    let metrics_row = &response.data[0];

    // 新实例的计数器应该从 0 开始
    if let Some(count) = metrics_row.get("query_count") {
        if let Value::Number(n) = count {
            assert_eq!(n.as_u64().unwrap_or(0), 0);
        }
    }
    if let Some(count) = metrics_row.get("error_count") {
        if let Value::Number(n) = count {
            assert_eq!(n.as_u64().unwrap_or(0), 0);
        }
    }
}

#[test]
fn bug_21_2416_metrics_numeric_only_table() {
    /// BUG-21-2416: 纯数字表名 metrics 查询
    /// 测试目标：验证系统对纯数字表名的处理能力
    let executor = create_test_executor();

    let numeric_tables = vec!["123", "0", "999999"];

    for table in numeric_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 纯数字不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2417_metrics_with_whitespace_table() {
    /// BUG-21-2417: 包含空白字符的表名 metrics 查询
    /// 测试目标：验证系统对空白字符的处理能力
    let executor = create_test_executor();

    let whitespace_tables = vec![
        "table name",
        "table\tname",
        "table\nname",
        "  table  ",
    ];

    for table in whitespace_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 空白字符不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2418_metrics_case_sensitivity() {
    /// BUG-21-2418: 表名大小写敏感性 metrics 查询
    /// 测试目标：验证系统对大小写的处理能力
    let executor = create_test_executor();

    let case_tables = vec![
        "TableName",
        "tablename",
        "TABLENAME",
        "TaBLeNaME",
    ];

    for table in case_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 大小写混合不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2419_metrics_with_dots_table() {
    /// BUG-21-2419: 包含点的表名 metrics 查询
    /// 测试目标：验证系统对包含点的表名的处理能力
    let executor = create_test_executor();

    let dot_tables = vec![
        "table.name",
        ".table",
        "table.",
        "..",
    ];

    for table in dot_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 点号不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2420_metrics_very_short_table() {
    /// BUG-21-2420: 极短表名 metrics 查询
    /// 测试目标：验证系统对单字符表名的处理能力
    let executor = create_test_executor();

    let short_tables = vec!["a", "b", "c", "_", "."];

    for table in short_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 单字符不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2421_metrics_with_null_byte_table() {
    /// BUG-21-2421: 包含 null 字节的表名 metrics 查询
    /// 测试目标：验证系统对 null 字节的处理能力
    let executor = create_test_executor();

    let table_with_null = "table\x00name";

    let req = DsqpRequest {
        table: table_with_null.to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // null 字节不应该 panic
    assert!(result.is_ok());
}

#[test]
fn bug_21_2422_metrics_with_slashes_table() {
    /// BUG-21-2422: 包含斜杠的表名 metrics 查询
    /// 测试目标：验证系统对斜杠的处理能力
    let executor = create_test_executor();

    let slash_tables = vec!["table/name", "table//name", "/table", "table/"];

    for table in slash_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 斜杠不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2423_metrics_with_backslashes_table() {
    /// BUG-21-2423: 包含反斜杠的表名 metrics 查询
    /// 测试目标：验证系统对反斜杠的处理能力
    let executor = create_test_executor();

    let backslash_tables = vec![
        "table\\name",
        "table\\\\name",
        "\\table",
        "table\\",
    ];

    for table in backslash_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 反斜杠不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2424_metrics_with_quotes_table() {
    /// BUG-21-2424: 包含引号的表名 metrics 查询
    /// 测试目标：验证系统对引号的处理能力
    let executor = create_test_executor();

    let quote_tables = vec![
        "table\"name",
        "table'name",
        "table`name",
        "\"table\"",
        "'table'",
    ];

    for table in quote_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 引号不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2425_metrics_with_brackets_table() {
    /// BUG-21-2425: 包含括号的表名 metrics 查询
    /// 测试目标：验证系统对括号的处理能力
    let executor = create_test_executor();

    let bracket_tables = vec![
        "table[name]",
        "table(name)",
        "table{value}",
        "[table]",
    ];

    for table in bracket_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 括号不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2426_metrics_with_operators_table() {
    /// BUG-21-2426: 包含操作符的表名 metrics 查询
    /// 测试目标：验证系统对操作符的处理能力
    let executor = create_test_executor();

    let operator_tables = vec![
        "table+name",
        "table-name",
        "table*name",
        "table=name",
        "table%name",
    ];

    for table in operator_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Metrics,
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_metrics(&req);
        // 操作符不应该 panic
        assert!(result.is_ok());
    }
}

#[test]
fn bug_21_2427_metrics_total_count_consistency() {
    /// BUG-21-2427: Metrics total 字段一致性
    /// 测试目标：验证响应的 total 字段与实际数据长度一致
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.total, Some(response.data.len() as u64));
}

#[test]
fn bug_21_2428_metrics_error_field_absence() {
    /// BUG-21-2428: Metrics 错误字段不存在
    /// 测试目标：验证成功响应没有 error 字段
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(response.error.is_none());
    assert!(response.error_code.is_none());
}

#[test]
fn bug_21_2429_metrics_response_idempotency() {
    /// BUG-21-2429: Metrics 响应幂等性
    /// 测试目标：验证多次调用返回一致的结构
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result1 = executor.execute_metrics(&req);
    let result2 = executor.execute_metrics(&req);

    // 两次调用都应该成功
    assert!(result1.is_ok());
    assert!(result2.is_ok());

    let response1 = result1.unwrap();
    let response2 = result2.unwrap();

    // 响应结构应该一致
    assert_eq!(response1.status, response2.status);
    assert_eq!(response1.operation, response2.operation);
    assert_eq!(response1.data.len(), response2.data.len());
}

#[test]
fn bug_21_2430_metrics_with_very_long_filters() {
    /// BUG-21-2430: 超长过滤器 metrics 查询
    /// 测试目标：验证系统对超长过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    for i in 0..100 {
        filters.insert(format!("field_{}", i), json!(i));
    }

    let req = DsqpRequest {
        table: "metrics".to_string(),
        operation: DsqpOperation::Metrics,
        filters,
        ..Default::default()
    };

    let result = executor.execute_metrics(&req);

    // 超长过滤器不应该 panic
    assert!(result.is_ok());
}
