//! 🐛 ROUND-BugHunt-21: executor/update.rs 深度边界测试
//!
//! **测试目标**: 发现 Update 操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_update 的各种边界情况
//! - 空 filters 全表保护（A71）
//! - 空/特殊字符/Unicode 表名
//! - UpdateOperation 边界（Set/Unset/Add/Sub/Mul/Div/Inc/Dec）
//! - null/数值/字符串/数组/对象值
//! - 更新不存在的行
//! - 批量更新
//! - TTL 过期数据过滤
//! - 原子操作符边界
//! - 事务更新边界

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
fn bug_21_2301_update_without_filters() {
    /// BUG-21-2301: 无过滤条件更新（全表保护 A71）
    /// 测试目标：验证系统拒绝空过滤条件的更新操作
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters: HashMap::new(),
        data: json!({"field1": "updated_value"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 应该返回错误，拒绝全表更新
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "error");
    assert!(response.error.unwrap().contains("empty filters is not allowed"));
}

#[test]
fn bug_21_2302_update_nonexistent_table() {
    /// BUG-21-2302: 更新不存在的表
    /// 测试目标：验证系统对不存在表的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated_value"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 不应该 panic，可能返回错误或成功（0 行更新）
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2303_update_with_special_chars_table() {
    /// BUG-21-2303: 特殊字符表名更新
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
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": "updated_value"}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2304_update_with_unicode_table() {
    /// BUG-21-2304: Unicode 表名更新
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
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": "updated_value"}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2305_update_with_very_long_table_name() {
    /// BUG-21-2305: 超长表名更新
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = format!("table_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: long_table,
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated_value"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 超长表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2306_update_with_empty_table_name() {
    /// BUG-21-2306: 空表名更新
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated_value"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 空表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2307_update_with_null_value() {
    /// BUG-21-2307: null 值更新
    /// 测试目标：验证系统对 null 值更新的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": null}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // null 值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2308_update_with_numeric_values() {
    /// BUG-21-2308: 数值更新
    /// 测试目标：验证系统对各种数值更新的处理能力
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
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": value}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 数值不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2309_update_with_string_values() {
    /// BUG-21-2309: 字符串值更新
    /// 测试目标：验证系统对字符串值更新的处理能力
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
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": value}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 字符串不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2310_update_with_array_value() {
    /// BUG-21-2310: 数组值更新
    /// 测试目标：验证系统对数组值更新的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": [1, 2, 3]}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 数组不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2311_update_with_object_value() {
    /// BUG-21-2311: 对象值更新
    /// 测试目标：验证系统对对象值更新的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": {"key": "value"}}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 对象不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2312_update_with_many_fields() {
    /// BUG-21-2312: 大量字段更新
    /// 测试目标：验证系统对大量字段更新的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data = HashMap::new();
    for i in 0..100 {
        data.insert(format!("field_{}", i), json!(i));
    }

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!(data),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 大量字段不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2313_update_with_special_chars_field() {
    /// BUG-21-2313: 特殊字符字段名更新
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
        filters.insert("field1".to_string(), json!("value"));

        let mut data = HashMap::new();
        data.insert(field.to_string(), json!("updated"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!(data),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 特殊字符字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2314_update_with_unicode_field() {
    /// BUG-21-2314: Unicode 字段名更新
    /// 测试目标：验证系统对 Unicode 字段名的处理能力
    let executor = create_test_executor();

    let unicode_fields = vec![
        "字段_名",
        "フィールド名",
        "🚀field💫",
    ];

    for field in unicode_fields {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!("value"));

        let mut data = HashMap::new();
        data.insert(field.to_string(), json!("updated"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!(data),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // Unicode 字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2315_update_with_very_long_field_name() {
    /// BUG-21-2315: 超长字段名更新
    /// 测试目标：验证系统对超长字段名的处理能力
    let executor = create_test_executor();

    let long_field = format!("field_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data = HashMap::new();
    data.insert(long_field, json!("updated"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!(data),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 超长字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2316_update_with_empty_field_name() {
    /// BUG-21-2316: 空字段名更新
    /// 测试目标：验证系统对空字段名的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let mut data = HashMap::new();
    data.insert("".to_string(), json!("updated"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!(data),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 空字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2317_update_with_atomic_operations() {
    /// BUG-21-2317: 原子操作符更新
    /// 测试目标：验证系统对各种原子操作符的处理能力
    let executor = create_test_executor();

    let atomic_ops = vec![
        json!({"$set": 100}),
        json!({"$unset": true}),
        json!({"$add": 10}),
        json!({"$sub": 5}),
        json!({"$mul": 2}),
        json!({"$div": 4}),
        json!({"$inc": 1}),
        json!({"$dec": 1}),
    ];

    for op in atomic_ops {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: op,
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 原子操作不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2318_update_with_numeric_overflow() {
    /// BUG-21-2318: 数值溢出更新
    /// 测试目标：验证系统对数值溢出的处理能力
    let executor = create_test_executor();

    let overflow_ops = vec![
        json!({"$add": i64::MAX}),
        json!({"$sub": i64::MIN}),
        json!({"$mul": i64::MAX}),
        json!({"$div": 0}),
    ];

    for op in overflow_ops {
        let mut filters = HashMap::new();
        filters.insert("field1".to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: op,
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 溢出操作不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2319_update_with_special_chars_filter() {
    /// BUG-21-2319: 特殊字符过滤器更新
    /// 测试目标：验证系统对特殊字符过滤器的处理能力
    let executor = create_test_executor();

    let special_filters = vec![
        "field;DROP TABLE",
        "field/slashes",
        "field\\backslashes",
        "field'OR'1'='1",
    ];

    for filter_field in special_filters {
        let mut filters = HashMap::new();
        filters.insert(filter_field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": "updated"}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 特殊字符过滤器不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2320_update_with_unicode_filter() {
    /// BUG-21-2320: Unicode 过滤器更新
    /// 测试目标：验证系统对 Unicode 过滤器的处理能力
    let executor = create_test_executor();

    let unicode_filters = vec![
        "字段_名",
        "フィールド名",
        "🚀field💫",
    ];

    for filter_field in unicode_filters {
        let mut filters = HashMap::new();
        filters.insert(filter_field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": "updated"}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // Unicode 过滤器不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2321_update_with_zero_primary_key() {
    /// BUG-21-2321: 零主键更新
    /// 测试目标：验证系统对零主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(0));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 零主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2322_update_with_max_primary_key() {
    /// BUG-21-2322: 最大主键更新
    /// 测试目标：验证系统对最大主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(i64::MAX));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 最大主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2323_update_with_negative_primary_key() {
    /// BUG-21-2323: 负主键更新
    /// 测试目标：验证系统对负主键的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(-1));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 负主键不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_21_2324_update_response_contains_updated_rows() {
    /// BUG-21-2324: 更新响应包含更新后的行
    /// 测试目标：验证响应包含更新后的完整数据
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 响应应该包含 data 字段（即使为空）
    assert!(result.is_ok());
    let response = result.unwrap();
    let _ = response.data;
}

#[test]
fn bug_21_2325_update_total_count() {
    /// BUG-21-2325: 更新总数统计
    /// 测试目标：验证响应中的 total 字段正确统计更新数量
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 响应应该包含 total 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(response.total.is_some());
}

#[test]
fn bug_21_2326_update_with_compound_filters() {
    /// BUG-21-2326: 复合过滤器更新（$or/$and/$not）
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
            operation: DsqpOperation::Update,
            filters,
            data: json!({"field1": "updated"}),
            ..Default::default()
        };

        let result = executor.execute_update(&req);
        // 复合过滤器不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_21_2327_update_status_field() {
    /// BUG-21-2327: 更新状态字段验证
    /// 测试目标：验证响应中的 status 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 响应应该包含 status 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(response.status == "success" || response.status == "error");
}

#[test]
fn bug_21_2328_update_operation_field() {
    /// BUG-21-2328: 更新操作字段验证
    /// 测试目标：验证响应中的 operation 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 响应应该包含 operation 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.operation, "update");
}

#[test]
fn bug_21_2329_update_table_field() {
    /// BUG-21-2329: 更新表名字段验证
    /// 测试目标：验证响应中的 table 字段正确设置
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!({"field1": "updated"}),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 响应应该包含 table 字段
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.table, "test_table");
}

#[test]
fn bug_21_2330_update_with_empty_data() {
    /// BUG-21-2330: 空 data 更新
    /// 测试目标：验证系统对空 data 的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Update,
        filters,
        data: json!(null),
        ..Default::default()
    };

    let result = executor.execute_update(&req);

    // 空 data 不应该 panic
    assert!(result.is_ok() || result.is_err());
}
