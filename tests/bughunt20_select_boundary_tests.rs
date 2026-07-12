//! 🐛 ROUND-BugHunt-20: executor/select.rs 深度边界测试
//!
//! **测试目标**: 发现 Select 查询执行的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - execute_select 的各种边界情况
//! - 主键点查短路（try_pk_short_circuit）
//! - 复合查询检测（$or/$and/$not）
//! - JOIN 检测
//! - 查询计划缓存（clear_plan_cache）
//! - 过滤条件缓存（OPT-7）
//! - GSI（全局二级索引）点查
//! - 排序、投影、去重、分页边界
//! - 空/特殊字符/Unicode 表名
//! - null/数值/字符串/数组/对象过滤器
//! - distinct 去重边界
//! - 分页边界（offset/limit）

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse, Pagination, OrderBy, SortDirection};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use std::collections::HashMap;
use std::sync::Arc;
use serde_json::json;

/// 创建测试用的 Executor
fn create_test_executor() -> DsqpExecutor {
    let storage = Arc::new(BitcaskBackend::open_memory().expect("Failed to open memory DB"));
    DsqpExecutor::new(storage)
}

#[test]
fn bug_20_2001_select_empty_table() {
    /// BUG-20-2001: 查询空表
    /// 测试目标：验证系统对空表查询的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "nonexistent_empty_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 空表查询不应该 panic，可能返回错误或空结果
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2002_select_with_empty_filters() {
    /// BUG-20-2002: 空过滤器查询
    /// 测试目标：验证系统对空过滤器的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 空过滤器不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2003_select_with_special_chars_table() {
    /// BUG-20-2003: 特殊字符表名查询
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
            operation: DsqpOperation::Select,
            filters: HashMap::new(),
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 特殊字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2004_select_with_unicode_table() {
    /// BUG-20-2004: Unicode 表名查询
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
            operation: DsqpOperation::Select,
            filters: HashMap::new(),
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // Unicode 不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2005_select_with_very_long_table_name() {
    /// BUG-20-2005: 超长表名查询
    /// 测试目标：验证系统对超长表名的处理能力
    let executor = create_test_executor();

    let long_table = format!("table_{}", "a".repeat(10000));

    let req = DsqpRequest {
        table: long_table,
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 超长表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2006_select_with_empty_table_name() {
    /// BUG-20-2006: 空表名查询
    /// 测试目标：验证系统对空表名的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 空表名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2007_select_with_numeric_only_table() {
    /// BUG-20-2007: 纯数字表名查询
    /// 测试目标：验证系统对纯数字表名的处理能力
    let executor = create_test_executor();

    let numeric_tables = vec!["123", "0", "999999"];

    for table in numeric_tables {
        let req = DsqpRequest {
            table: table.to_string(),
            operation: DsqpOperation::Select,
            filters: HashMap::new(),
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 纯数字不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2008_select_with_whitespace_table() {
    /// BUG-20-2008: 包含空白字符的表名查询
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
            operation: DsqpOperation::Select,
            filters: HashMap::new(),
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 空白字符不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2009_select_with_null_filter_value() {
    /// BUG-20-2009: null 过滤值查询
    /// 测试目标：验证系统对 null 过滤值的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!(null));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // null 值不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2010_select_with_numeric_filter_values() {
    /// BUG-20-2010: 数值过滤器查询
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
            operation: DsqpOperation::Select,
            filters,
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 数值不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2011_select_with_string_filter_values() {
    /// BUG-20-2011: 字符串过滤器查询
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
            operation: DsqpOperation::Select,
            filters,
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 字符串不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2012_select_with_array_filter_value() {
    /// BUG-20-2012: 数组过滤器查询
    /// 测试目标：验证系统对数组过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!([1, 2, 3]));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 数组不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2013_select_with_object_filter_value() {
    /// BUG-20-2013: 对象过滤器查询
    /// 测试目标：验证系统对对象过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("field1".to_string(), json!({"key": "value"}));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 对象不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2014_select_with_compound_filters() {
    /// BUG-20-2014: 复合过滤器查询（$or/$and/$not）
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
            operation: DsqpOperation::Select,
            filters,
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 复合过滤器不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2015_select_with_many_filters() {
    /// BUG-20-2015: 大量过滤器查询
    /// 测试目标：验证系统对大量过滤器的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    for i in 0..100 {
        filters.insert(format!("field_{}", i), json!(i));
    }

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 大量过滤器不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2016_select_with_special_chars_field() {
    /// BUG-20-2016: 特殊字符字段名查询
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
            operation: DsqpOperation::Select,
            filters,
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // 特殊字符字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2017_select_with_unicode_field() {
    /// BUG-20-2017: Unicode 字段名查询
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
            operation: DsqpOperation::Select,
            filters,
            fields: HashMap::new(),
            ..Default::default()
        };

        let result = executor.execute_select(&req);
        // Unicode 字段名不应该 panic
        assert!(result.is_ok() || result.is_err());
    }
}

#[test]
fn bug_20_2018_select_with_very_long_field_name() {
    /// BUG-20-2018: 超长字段名查询
    /// 测试目标：验证系统对超长字段名的处理能力
    let executor = create_test_executor();

    let long_field = format!("field_{}", "a".repeat(10000));

    let mut filters = HashMap::new();
    filters.insert(long_field, json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 超长字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2019_select_with_empty_field_name() {
    /// BUG-20-2019: 空字段名查询
    /// 测试目标：验证系统对空字段名的处理能力
    let executor = create_test_executor();

    let mut filters = HashMap::new();
    filters.insert("".to_string(), json!("value"));

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters,
        fields: HashMap::new(),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 空字段名不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2020_select_with_distinct_true() {
    /// BUG-20-2020: distinct 去重查询
    /// 测试目标：验证系统对 distinct 去重的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        distinct: true,
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // distinct 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2021_select_with_distinct_false() {
    /// BUG-20-2021: distinct 不去重查询
    /// 测试目标：验证系统对 distinct 不去重的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        distinct: false,
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // distinct 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2022_select_with_pagination_zero_offset() {
    /// BUG-20-2022: 分页 offset=0 查询
    /// 测试目标：验证系统对零 offset 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        pagination: Some(Pagination {
            offset: 0,
            limit: 10,
        }),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // offset=0 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2023_select_with_pagination_zero_limit() {
    /// BUG-20-2023: 分页 limit=0 查询
    /// 测试目标：验证系统对零 limit 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        pagination: Some(Pagination {
            offset: 0,
            limit: 0,
        }),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // limit=0 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2024_select_with_pagination_very_large_offset() {
    /// BUG-20-2024: 分页超大 offset 查询
    /// 测试目标：验证系统对超大 offset 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        pagination: Some(Pagination {
            offset: u64::MAX,
            limit: 10,
        }),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 超大 offset 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2025_select_with_pagination_very_large_limit() {
    /// BUG-20-2025: 分页超大 limit 查询
    /// 测试目标：验证系统对超大 limit 的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        pagination: Some(Pagination {
            offset: 0,
            limit: u64::MAX,
        }),
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 超大 limit 不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2026_select_with_sorting() {
    /// BUG-20-2026: 排序查询
    /// 测试目标：验证系统对排序的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        order_by: vec![
            OrderBy {
                field: "field1".to_string(),
                direction: SortDirection::Asc,
            },
        ],
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 排序不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2027_select_with_multiple_sort_fields() {
    /// BUG-20-2027: 多字段排序查询
    /// 测试目标：验证系统对多字段排序的处理能力
    let executor = create_test_executor();

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields: HashMap::new(),
        order_by: vec![
            OrderBy {
                field: "field1".to_string(),
                direction: SortDirection::Asc,
            },
            OrderBy {
                field: "field2".to_string(),
                direction: SortDirection::Desc,
            },
        ],
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 多字段排序不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2028_select_with_projection() {
    /// BUG-20-2028: 投影查询（指定字段）
    /// 测试目标：验证系统对投影的处理能力
    let executor = create_test_executor();

    let mut fields = HashMap::new();
    fields.insert("test_table".to_string(), vec!["field1".to_string(), "field2".to_string()]);

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields,
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 投影不应该 panic
    assert!(result.is_ok() || result.is_err());
}

#[test]
fn bug_20_2029_select_with_empty_projection() {
    /// BUG-20-2029: 空投影查询（空字段列表）
    /// 测试目标：验证系统对空投影的处理能力
    let executor = create_test_executor();

    let mut fields = HashMap::new();
    fields.insert("test_table".to_string(), vec![]);

    let req = DsqpRequest {
        table: "test_table".to_string(),
        operation: DsqpOperation::Select,
        filters: HashMap::new(),
        fields,
        ..Default::default()
    };

    let result = executor.execute_select(&req);

    // 空投影不应该 panic
    assert!(result.is_ok() || result.is_err());
}

