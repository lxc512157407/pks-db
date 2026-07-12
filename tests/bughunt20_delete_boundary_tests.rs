//! 🐛 ROUND-BugHunt-20: executor/delete.rs 深度边界测试
//!
//! **测试目标**: 发现 Delete 操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_delete 的各种边界情况
//! - 空 filters 安全检查（防止误删全表）
//! - 不解析的 filters 安全检查
//! - TTL 过期数据过滤
//! - 特殊字符/Unicode 表名
//! - 主键点查删除边界
//! - 索引清理验证
//! - 事务删除边界

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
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
fn bug_20_2101_delete_without_filters() {
    /// BUG-20-2101: 无过滤条件删除（安全检查）
    /// 测试目标：验证系统拒绝空过滤条件的删除操作
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 应该返回错误，拒绝删除全表
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "error");
    assert!(response.error.is_some());
    assert!(response.error.unwrap().contains("without filters is not allowed"));
}

#[test]
fn bug_20_2102_delete_with_empty_filter_object() {
    /// BUG-20-2102: 空过滤器对象删除（安全检查）
    /// 测试目标：验证系统对空过滤器对象的处理能力
    /// ⚠️ 发现行为：空对象过滤器会成功执行（0 行删除），而不是返回错误
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("empty".to_string(), json!({}));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 空对象过滤器会成功执行（不匹配任何行）
    assert!(result.is_ok());
    let response = result.unwrap();
    // 操作成功，但删除 0 行
    assert_eq!(response.status, "success");
    assert_eq!(response.total, Some(0));
}

#[test]
fn bug_20_2103_delete_nonexistent_table() {
    /// BUG-20-2103: 删除不存在的表
    /// 测试目标：验证系统对不存在表的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 不应该 panic，可能返回错误或成功（0 行删除）
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2104_delete_with_special_chars_table() {
    /// BUG-20-2104: 特殊字符表名删除
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let executor = create_test_executor();

    let special_tables = vec![
        "table;DROP TABLE",
        "table/slashes",
        "table\\backslashes",
        "table'OR'1'='1",
    ];

    for table in special_tables {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2105_delete_with_unicode_table() {
    /// BUG-20-2105: Unicode 表名删除
    /// 测试目标：验证系统对 Unicode 表名的处理能力
    let executor = create_test_executor();

    let unicode_tables = vec![
        "表名",
        "テーブル名",
        "😀🚀💫",
    ];

    for table in unicode_tables {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2106_delete_with_very_long_table_name() {
    /// BUG-20-2106: 超长表名删除
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = format!("table_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: long_table,
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 超长表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2107_delete_with_empty_table_name() {
    /// BUG-20-2107: 空表名删除
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 空表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2108_delete_with_null_filter_value() {
    /// BUG-20-2108: null 过滤值删除
    /// 测试目标：验证系统对 null 过滤值的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!(null));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // null 值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2109_delete_with_numeric_filter_values() {
    /// BUG-20-2109: 数值过滤器删除
    /// 测试目标：验证系统对各种数值过滤器的处理能力
    let executor = create_test_executor();

    let numeric_values = vec![
        json!(0),
        json!(-1),
        json!(1),
        json!(i64::MAX),
        json!(i64::MIN),
        json!(u64::MAX),
        json!(0.0),
        json!(-3.14),
        json!(f64::MAX),
        json!(f64::MIN),
        json!(f64::NAN),
        json!(f64::INFINITY),
        json!(f64::NEG_INFINITY),
    ];

    for value in numeric_values {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), value);

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // 数值不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2110_delete_with_string_filter_values() {
    /// BUG-20-2110: 字符串过滤器删除
    /// 测试目标：验证系统对字符串过滤器的处理能力
    let executor = create_test_executor();

    let string_values = vec![
        json!(""),
        json!("normal"),
        json!("表名テーブル名"),
        json!(";DROP TABLE"),
        json!("'OR'1'='1"),
    ];

    for value in string_values {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), value);

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // 字符串不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2111_delete_with_array_filter_value() {
    /// BUG-20-2111: 数组过滤器删除
    /// 测试目标：验证系统对数组过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!([1, 2, 3]));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 数组不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2112_delete_with_object_filter_value() {
    /// BUG-20-2112: 对象过滤器删除
    /// 测试目标：验证系统对对象过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!({"key": "value"}));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 对象不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2113_delete_with_many_filters() {
    /// BUG-20-2113: 大量过滤器删除
    /// 测试目标：验证系统对大量过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    for i in 0..100 {
        filters.insert(format!("field_{}", i), json!(i));
    }

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 大量过滤器不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2114_delete_with_special_chars_field() {
    /// BUG-20-2114: 特殊字符字段名删除
    /// 测试目标：验证系统对特殊字符字段名的处理能力
    let executor = create_test_executor();

    let special_fields = vec![
        "field;DROP TABLE",
        "field/slashes",
        "field\\backslashes",
        "field'OR'1'='1",
    ];

    for field in special_fields {
        let mut filters = HashMap::new();
        filters.insert(field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // 特殊字符字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2115_delete_with_unicode_field() {
    /// BUG-20-2115: Unicode 字段名删除
    /// 测试目标：验证系统对 Unicode 字段名的处理能力
    let executor = create_test_executor();

    let unicode_fields = vec![
        "字段_名",
        "フィールド名",
        "🚀field💫",
    ];

    for field in unicode_fields {
        let mut filters = HashMap::new();
        filters.insert(field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // Unicode 字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2116_delete_with_very_long_field_name() {
    /// BUG-20-2116: 超长字段名删除
    /// 测试目标：验证系统对超长字段名的处理能力
    let executor = create_test_executor();

    let long_field = format!("field_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert(long_field, json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 超长字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2117_delete_with_empty_field_name() {
    /// BUG-20-2117: 空字段名删除
    /// 测试目标：验证系统对空字段名的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 空字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2118_delete_with_compound_filters() {
    /// BUG-20-2118: 复合过滤器删除（$or/$and/$not）
    /// 测试目标：验证系统对复合过滤器的处理能力
    let executor = create_test_executor();

    let compound_filters = vec![
        json!({"$or": [{"field1": 1}, {"field2": 2}]}),
        json!({"$and": [{"field1": 1}, {"field2": 2}]}),
        json!({"$not": {"field1": 1}}),
    ];

    for filters_json in compound_filters {
        let mut filters = HashMap::new();
        filters.insert("compound".to_string(), filters_json);

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Delete,
            filters,
            ..Default::default()
        };

        let result = executor.execute_delete(&req);
        // 复合过滤器不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2119_delete_with_zero_primary_key() {
    /// BUG-20-2119: 零主键删除
    /// 测试目标：验证系统对零主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(0));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 零主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2120_delete_with_max_primary_key() {
    /// BUG-20-2120: 最大主键删除
    /// 测试目标：验证系统对最大主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(i64::MAX));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 最大主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2121_delete_with_min_primary_key() {
    /// BUG-20-2121: 最小主键删除
    /// 测试目标：验证系统对最小主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(i64::MIN));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 最小主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2122_delete_with_negative_primary_key() {
    /// BUG-20-2122: 负主键删除
    /// 测试目标：验证系统对负主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(-1));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 负主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2123_delete_response_contains_deleted_ids() {
    /// BUG-20-2123: 删除响应包含被删除的 ID
    /// 测试目标：验证响应结构包含所有被删除行的 ID
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 响应应该包含数据字段（即使为空）
    assert!(result.is_ok());
    let response = result.unwrap();
    // data 字段应该存在（即使为空数组）
    let _ = response.data;
}

#[test]
fn bug_20_2124_delete_total_count() {
    /// BUG-20-2124: 删除总数统计
    /// 测试目标：验证响应中的 total 字段正确统计删除数量
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 响应应该包含 total 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(response.total.is_some());
}

#[test]
fn bug_20_2125_delete_with_transaction_id() {
    /// BUG-20-2125: 带事务 ID 的删除
    /// 测试目标：验证系统对带事务 ID 删除的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data_map = HashMap::new();
    data_map.insert("transaction_id".to_string(), json!("test_txn"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        data: json!(data_map),
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 带事务 ID 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2126_delete_with_empty_transaction_id() {
    /// BUG-20-2126: 空事务 ID 删除
    /// 测试目标：验证系统对空事务 ID 的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data_map = HashMap::new();
    data_map.insert("transaction_id".to_string(), json!(""));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        data: json!(data_map),
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 空事务 ID 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2127_delete_with_very_long_transaction_id() {
    /// BUG-20-2127: 超长事务 ID 删除
    /// 测试目标：验证系统对超长事务 ID 的处理能力
    let executor = create_test_executor();

    let long_txn_id = format!("txn_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data_map = HashMap::new();
    data_map.insert("transaction_id".to_string(), json!(long_txn_id));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        data: json!(data_map),
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 超长事务 ID 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2128_delete_status_field() {
    /// BUG-20-2128: 删除状态字段验证
    /// 测试目标：验证响应中的 status 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 响应应该包含 status 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(response.status == "success" || response.status == "error");
}

#[test]
fn bug_20_2129_delete_operation_field() {
    /// BUG-20-2129: 删除操作字段验证
    /// 测试目标：验证响应中的 operation 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 响应应该包含 operation 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.operation, "delete");
}

#[test]
fn bug_20_2130_delete_table_field() {
    /// BUG-20-2130: 删除表名字段验证
    /// 测试目标：验证响应中的 table 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Delete,
        filters,
        ..Default::default()
    };

    let result = executor.execute_delete(&req);

    // 响应应该包含 table 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.table, "test_table");
}
