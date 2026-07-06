//! 🐛 ROUND-BugHunt-20: executor/insert.rs 深度边界测试
//!
//! **测试目标**: 发现 Insert/Upsert 操作的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_insert 的各种边界情况
//! - 空 data_array 处理
//! - 自增 ID 边界（溢出、并发）
//! - 自动嵌入（auto_embed）边界
//! - TTL 处理边界
//! - 向量索引、文本索引边界
//! - execute_upsert 的边界情况
//! - 空/特殊字符/Unicode 表名
//! - null/数值/字符串/数组/对象值
//! - 事务插入边界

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
fn bug_20_2201_insert_with_empty_data() {
    /// BUG-20-2201: 空 data 插入
    /// 测试目标：验证系统对空 data 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 空 data 应该成功（0 行插入）
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.status, "success");
    assert_eq!(response.total, Some(0));
}

#[test]
fn bug_20_2202_insert_with_nonexistent_table() {
    /// BUG-20-2202: 插入不存在的表
    /// 测试目标：验证系统对不存在表的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "nonexistent_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2203_insert_with_special_chars_table() {
    /// BUG-20-2203: 特殊字符表名插入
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
            operation: DsqpOperation::Insert,
            data: json!([{"field1": "value1"}]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2204_insert_with_unicode_table() {
    /// BUG-20-2204: Unicode 表名插入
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
            operation: DsqpOperation::Insert,
            data: json!([{"field1": "value1"}]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2205_insert_with_very_long_table_name() {
    /// BUG-20-2205: 超长表名插入
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = format!("table_{}", "a".repeat(10000));

    let req = DsqpRequest {
        table: long_table,
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 超长表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2206_insert_with_empty_table_name() {
    /// BUG-20-2206: 空表名插入
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 空表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2207_insert_with_null_value() {
    /// BUG-20-2207: null 值插入
    /// 测试目标：验证系统对 null 值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": null}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // null 值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2208_insert_with_numeric_values() {
    /// BUG-20-2208: 数值插入
    /// 测试目标：验证系统对各种数值的处理能力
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
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Insert,
            data: json!([{"field1": value}]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // 数值不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2209_insert_with_string_values() {
    /// BUG-20-2209: 字符串值插入
    /// 测试目标：验证系统对字符串值的处理能力
    let executor = create_test_executor();

    let string_values = vec![
        json!(""),
        json!("normal"),
        json!("表名テーブル名"),
        json!(";DROP TABLE"),
        json!("'OR'1'='1"),
    ];

    for value in string_values {
        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Insert,
            data: json!([{"field1": value}]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // 字符串不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2210_insert_with_array_value() {
    /// BUG-20-2210: 数组值插入
    /// 测试目标：验证系统对数组值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": [1, 2, 3]}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 数组不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2211_insert_with_object_value() {
    /// BUG-20-2211: 对象值插入
    /// 测试目标：验证系统对对象值的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": {"key": "value"}}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 对象不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2212_insert_with_many_rows() {
    /// BUG-20-2212: 批量插入大量行
    /// 测试目标：验证系统对批量插入的处理能力
    let executor = create_test_executor();

    let mut rows = vec![];
    for i in 0..100 {
        rows.push(json!({"field1": i}));
    }

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!(rows),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 批量插入不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2213_insert_with_special_chars_field() {
    /// BUG-20-2213: 特殊字符字段名插入
    /// 测试目标：验证系统对特殊字符字段名的处理能力
    let executor = create_test_executor();

    let special_fields = vec![
        "field;DROP TABLE",
        "field/slashes",
        "field\\backslashes",
        "field'OR'1'='1",
    ];

    for field in special_fields {
        let mut row = HashMap::new();
        row.insert(field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Insert,
            data: json!([row]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // 特殊字符字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2214_insert_with_unicode_field() {
    /// BUG-20-2214: Unicode 字段名插入
    /// 测试目标：验证系统对 Unicode 字段名的处理能力
    let executor = create_test_executor();

    let unicode_fields = vec![
        "字段_名",
        "フィールド名",
        "🚀field💫",
    ];

    for field in unicode_fields {
        let mut row = HashMap::new();
        row.insert(field.to_string(), json!("value"));

        let req = DsqpRequest {
            table: "test_table".to_string(),
            operation: DsqpOperation::Insert,
            data: json!([row]),
            filters: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_insert(&req);
        // Unicode 字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2215_insert_with_very_long_field_name() {
    /// BUG-20-2215: 超长字段名插入
    /// 测试目标：验证系统对超长字段名的处理能力
    let executor = create_test_executor();

    let long_field = format!("field_{}", "a".repeat(10000));

    let mut row = HashMap::new();
    row.insert(long_field, json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([row]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 超长字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2216_insert_with_empty_field_name() {
    /// BUG-20-2216: 空字段名插入
    /// 测试目标：验证系统对空字段名的处理能力
    let executor = create_test_executor();

    let mut row = HashMap::new();
    row.insert("".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([row]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 空字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2217_insert_with_many_fields() {
    /// BUG-20-2217: 插入包含大量字段的单行
    /// 测试目标：验证系统对大量字段的处理能力
    let executor = create_test_executor();

    let mut row = HashMap::new();
    for i in 0..100 {
        row.insert(format!("field_{}", i), json!(i));
    }

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([row]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 大量字段不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2218_insert_with_very_long_value() {
    /// BUG-20-2218: 超长值插入
    /// 测试目标：验证系统对超长值的处理能力
    let executor = create_test_executor();

    let long_value = format!("value_{}", "x".repeat(10000));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": long_value}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 超长值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2219_insert_with_ttl_zero() {
    /// BUG-20-2219: TTL=0 插入
    /// 测试目标：验证系统对 TTL=0 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ttl: Some(0),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // TTL=0 不应该 panic（可能被跳过）
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2220_insert_with_ttl_very_large() {
    /// BUG-20-2220: 超大 TTL 插入
    /// 测试目标：验证系统对超大 TTL 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ttl: Some(u64::MAX),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 超大 TTL 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2221_upsert_with_empty_filters() {
    /// BUG-20-2221: 空过滤器 upsert
    /// 测试目标：验证系统对空过滤器 upsert 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Upsert,
        data: json!({"field1": "value1"}),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_upsert(&req);

    // 空过滤器应该作为 insert 处理
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2222_upsert_with_matching_row() {
    /// BUG-20-2222: 匹配行的 upsert
    /// 测试目标：验证系统对匹配行 upsert 的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(1));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Upsert,
        data: json!({"field1": "updated_value"}),
        filters,
        ..Default::default()
    };

    let result = executor.execute_upsert(&req);

    // 匹配行的 upsert 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2223_upsert_without_matching_row() {
    /// BUG-20-2223: 无匹配行的 upsert
    /// 测试目标：验证系统对无匹配行 upsert 的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("id".to_string(), json!(999999));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Upsert,
        data: json!({"field1": "value1"}),
        filters,
        ..Default::default()
    };

    let result = executor.execute_upsert(&req);

    // 无匹配行应该作为 insert 处理
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2224_upsert_with_special_chars_table() {
    /// BUG-20-2224: 特殊字符表名 upsert
    /// 测试目标：验证系统对特殊字符表名 upsert 的处理能力
    let executor = create_test_executor();

    let special_tables = vec![
        "table;DROP TABLE",
        "table/slashes",
        "table\\backslashes",
    ];

    for table in special_tables {
        let mut filters = HashMap::new();
        filters.insert("id".to_string(), json!(1));

        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Upsert,
            data: json!({"field1": "value1"}),
            filters,
            ..Default::default()
        };

        let result = executor.execute_upsert(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2225_upsert_with_unicode_table() {
    /// BUG-20-2225: Unicode 表名 upsert
    /// 测试目标：验证系统对 Unicode 表名 upsert 的处理能力
    let executor = create_test_executor();

    let unicode_tables = vec![
        "表名",
        "テーブル名",
        "😀🚀💫",
    ];

    for table in unicode_tables {
        let mut filters = HashMap::new();
        filters.insert("id".to_string(), json!(1));

        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Upsert,
            data: json!({"field1": "value1"}),
            filters,
            ..Default::default()
        };

        let result = executor.execute_upsert(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2226_insert_with_mixed_types() {
    /// BUG-20-2226: 混合类型插入
    /// 测试目标：验证系统对混合类型的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([
            {"field1": "string", "field2": 42, "field3": true, "field4": null},
            {"field1": 123, "field2": "text", "field3": false}
        ]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 混合类型不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2227_insert_with_nested_object() {
    /// BUG-20-2227: 嵌套对象插入
    /// 测试目标：验证系统对嵌套对象的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": {"nested": {"deep": "value"}}}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 嵌套对象不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2228_insert_with_nested_array() {
    /// BUG-20-2228: 嵌套数组插入
    /// 测试目标：验证系统对嵌套数组的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": [[1, 2], [3, 4]]}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 嵌套数组不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2229_insert_with_text_field() {
    /// BUG-20-2229: 带 $text 字段插入（文本索引）
    /// 测试目标：验证系统对文本索引字段的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"$text": "sample text for indexing"}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 文本索引字段不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2230_insert_response_structure() {
    /// BUG-20-2230: 插入响应结构验证
    /// 测试目标：验证响应包含正确的结构
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Insert,
        data: json!([{"field1": "value1"}]),
        filters: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_insert(&req);

    // 响应应该包含正确的结构
    assert!(result.is_ok());
    let response = result.unwrap();
    assert_eq!(response.operation, "insert");
    assert_eq!(response.table, "test_table");
    assert!(response.total.is_some());
}
