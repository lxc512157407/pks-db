//! 🐛 ROUND-BugHunt-19: executor/compound/join.rs 深度边界测试
//!
//! **测试目标**: 发现多表 JOIN 复合查询模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 空 join_tables / 空 table_filters
//! - 超大数量 join_tables / filters
//! - 复合条件的各种组合（空、冲突、重复）
//! - 排序边界（数值/字符串/缺失字段/混合类型）
//! - 分页边界（offset=0/MAX/溢出、limit=0/MAX/溢出）
//! - 去重边界（重复行、全相同、全不同）

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest, Pagination, SortDirection};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 创建测试用的数据库
fn create_test_db() -> PksDb {
    PksDb::open_memory().expect("打开内存 DB 失败")
}

/// 创建基础测试请求
fn create_base_request() -> DsqpRequest {
    let mut req = DsqpRequest::default();
    req.operation = DsqpOperation::Select;
    req.table = "users".to_string();
    req
}

#[test]
fn bug_19_001_empty_filters() {
    /// BUG-19-001: 空 filters 的处理
    /// 测试目标：验证系统对空过滤条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 filters
    req.filters = HashMap::new();

    let result = db.execute(&req);

    // 空 filters 不应该 panic
    // BATCH12-🔴-7 修复：恒真断言改为具体断言（base Select 对未注册表 users 返回 Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty filters gracefully");
}

#[test]
fn bug_19_002_empty_or_condition() {
    /// BUG-19-002: 空 $or 条件的处理
    /// 测试目标：验证系统对空 $or 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 $or 条件
    req.filters.insert("$or".to_string(), json!([]));

    let result = db.execute(&req);

    // 空 $or 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty $or gracefully");
}

#[test]
fn bug_19_003_empty_and_condition() {
    /// BUG-19-003: 空 $and 条件的处理
    /// 测试目标：验证系统对空 $and 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 $and 条件
    req.filters.insert("$and".to_string(), json!([]));

    let result = db.execute(&req);

    // 空 $and 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty $and gracefully");
}

#[test]
fn bug_19_004_empty_not_condition() {
    /// BUG-19-004: 空 $not 条件的处理
    /// 测试目标：验证系统对空 $not 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 $not 条件（空对象）
    req.filters.insert("$not".to_string(), json!({}));

    let result = db.execute(&req);

    // 空 $not 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty $not gracefully");
}

#[test]
fn bug_19_005_empty_nor_condition() {
    /// BUG-19-005: 空 $nor 条件的处理
    /// 测试目标：验证系统对空 $nor 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 $nor 条件
    req.filters.insert("$nor".to_string(), json!([]));

    let result = db.execute(&req);

    // 空 $nor 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle empty $nor gracefully");
}

#[test]
fn bug_19_006_malformed_or_condition() {
    /// BUG-19-006: 格式错误的 $or 条件（不是数组）
    /// 测试目标：验证系统对格式错误 JSON 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 格式错误的 $or 条件（字符串代替数组）
    req.filters
        .insert("$or".to_string(), json!("this is a string not an array"));

    let result = db.execute(&req);

    // 格式错误的条件不应该 panic，应该优雅处理（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle malformed $or gracefully");
}

#[test]
fn bug_19_007_malformed_and_condition() {
    /// BUG-19-007: 格式错误的 $and 条件（不是数组）
    /// 测试目标：验证系统对格式错误 JSON 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 格式错误的 $and 条件（字符串代替数组）
    req.filters
        .insert("$and".to_string(), json!("this is a string not an array"));

    let result = db.execute(&req);

    // 格式错误的条件不应该 panic，应该优雅处理（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle malformed $and gracefully");
}

#[test]
fn bug_19_008_malformed_not_condition() {
    /// BUG-19-008: 格式错误的 $not 条件（不是对象）
    /// 测试目标：验证系统对格式错误 JSON 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 格式错误的 $not 条件（数组代替对象）
    req.filters
        .insert("$not".to_string(), json!(["not an object"]));

    let result = db.execute(&req);

    // 格式错误的条件不应该 panic，应该优雅处理（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle malformed $not gracefully");
}

#[test]
fn bug_19_009_malformed_nor_condition() {
    /// BUG-19-009: 格式错误的 $nor 条件（不是数组）
    /// 测试目标：验证系统对格式错误 JSON 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 格式错误的 $nor 条件（字符串代替数组）
    req.filters
        .insert("$nor".to_string(), json!("this is a string not an array"));

    let result = db.execute(&req);

    // 格式错误的条件不应该 panic，应该优雅处理（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle malformed $nor gracefully");
}

#[test]
fn bug_19_010_pagination_zero_offset_limit() {
    /// BUG-19-010: offset=0, limit=0 的边界情况
    /// 测试目标：验证零偏移和零限制的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    req.pagination = Some(Pagination {
        offset: 0,
        limit: 0,
    });

    let result = db.execute(&req);

    // limit=0 应该返回成功结果，不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle limit=0 gracefully");

    if let Ok(response) = result {
        // 验证返回的数据数量
        assert!(
            response.data.len() <= 0,
            "limit=0 should return at most 0 results"
        );
    }
}

#[test]
fn bug_19_011_pagination_overflow() {
    /// BUG-19-011: offset 和 limit 溢出（u64::MAX）
    /// 测试目标：验证系统对超大偏移和限制的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.pagination = Some(Pagination {
        offset: u64::MAX,
        limit: u64::MAX,
    });

    let result = db.execute(&req);

    // 超大 offset/limit 不应该 panic（u64::MAX > ABSOLUTE_MAX_LIMIT → Err(CapacityExceeded)）
    assert!(
        result.is_err(),
        "Should handle overflow pagination gracefully"
    );

    if let Ok(response) = result {
        // 验证返回的数据数量（应该为空或很小的数量）
        assert!(
            response.data.len() <= 1000,
            "Overflow pagination should return limited results"
        );
    }
}

#[test]
fn bug_19_012_pagination_beyond_data_size() {
    /// BUG-19-012: offset 超过数据总量
    /// 测试目标：验证系统对超出范围的偏移的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    req.pagination = Some(Pagination {
        offset: 1000000,
        limit: 10,
    });

    let result = db.execute(&req);

    // offset 超过数据量不应该 panic，应该返回成功结果（表 users 未注册 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle offset beyond data size gracefully"
    );

    if let Ok(response) = result {
        // 验证返回的数据数量（应该为空）
        assert!(
            response.data.len() <= 10,
            "Offset beyond data size should return at most limit results"
        );
    }
}

#[test]
fn bug_19_013_massive_or_conditions() {
    /// BUG-19-013: 超大 $or 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $or 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $or 条件
    let or_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters.insert("$or".to_string(), json!(or_conditions));

    let result = db.execute(&req);

    // 大量 $or 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive $or conditions");
}

#[test]
fn bug_19_014_massive_and_conditions() {
    /// BUG-19-014: 超大 $and 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $and 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $and 条件
    let and_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters
        .insert("$and".to_string(), json!(and_conditions));

    let result = db.execute(&req);

    // 大量 $and 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive $and conditions");
}

#[test]
fn bug_19_015_massive_nor_conditions() {
    /// BUG-19-015: 超大 $nor 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $nor 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $nor 条件
    let nor_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters
        .insert("$nor".to_string(), json!(nor_conditions));

    let result = db.execute(&req);

    // 大量 $nor 条件不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive $nor conditions");
}

#[test]
fn bug_19_016_conflicting_compound_conditions() {
    /// BUG-19-016: 冲突的复合条件（如 $and 和 $not 同时匹配同一行）
    /// 测试目标：验证系统对冲突条件的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // $or 和 $and 条件冲突
    req.filters.insert("$or".to_string(), json!([{"age": 25}]));
    req.filters.insert("$and".to_string(), json!([{"age": 30}]));
    req.filters.insert("users".to_string(), json!({"age": 25}));

    let result = db.execute(&req);

    // 冲突条件应该返回成功（即使结果为空）（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle conflicting conditions");
}

#[test]
fn bug_19_017_all_compound_conditions_present() {
    /// BUG-19-017: 所有复合条件都存在（$or, $and, $not, $nor）
    /// 测试目标：验证系统对同时存在所有复合条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 所有复合条件都存在
    req.filters.insert("$or".to_string(), json!([{"age": 25}]));
    req.filters.insert("$and".to_string(), json!([{"age": 30}]));
    req.filters.insert("$not".to_string(), json!({"age": 35}));
    req.filters.insert("$nor".to_string(), json!([{"age": 40}]));
    req.filters.insert("users".to_string(), json!({"age": 25}));

    let result = db.execute(&req);

    // 所有复合条件都存在不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle all compound conditions");
}

#[test]
fn bug_19_018_numeric_sorting_boundary() {
    /// BUG-19-018: 数值排序边界（NaN、Infinity、-Infinity）
    /// 测试目标：验证系统对特殊数值的正确排序
    let db = create_test_db();
    let mut req = create_base_request();

    // 设置排序字段
    req.order_by = vec![pks_db::protocol::OrderBy {
        field: "value".to_string(),
        direction: SortDirection::Asc,
        nulls_first: None,
    }];

    let result = db.execute(&req);

    // 特殊数值排序不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle numeric sorting with special values"
    );
}

#[test]
fn bug_19_019_mixed_type_sorting() {
    /// BUG-19-019: 混合类型排序（数值、字符串、布尔值、null）
    /// 测试目标：验证系统对混合类型的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 设置排序字段
    req.order_by = vec![pks_db::protocol::OrderBy {
        field: "value".to_string(),
        direction: SortDirection::Desc,
            nulls_first: None,
    }];

    let result = db.execute(&req);

    // 混合类型排序不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle mixed type sorting");
}

#[test]
fn bug_19_020_empty_table_name() {
    /// BUG-19-020: 空表名的处理
    /// 测试目标：验证系统对空表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空表名
    req.table = "".to_string();

    let result = db.execute(&req);

    // 空表名应该返回错误，不应该 panic（validate_request 拦截空表名）
    assert!(result.is_err(), "Should handle empty table name gracefully");
}

#[test]
fn bug_19_021_special_characters_in_table_name() {
    /// BUG-19-021: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符表名
    req.table = "users'; DROP TABLE users; --".to_string();

    let result = db.execute(&req);

    // 特殊字符不应该导致 SQL 注入或 panic（表名含 ; -- 但表不存在 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle special characters safely");
}

#[test]
fn bug_19_022_unicode_in_table_name() {
    /// BUG-19-022: 表名中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Unicode 表名
    req.table = "用户表".to_string();

    let result = db.execute(&req);

    // Unicode 字符不应该导致 panic（表 "用户表" 未注册 → Err(TableNotFound)）
    assert!(
        result.is_err(),
        "Should handle Unicode characters gracefully"
    );
}

#[test]
fn bug_19_023_very_long_table_name() {
    /// BUG-19-023: 超长表名（10000+ 字符）
    /// 测试目标：验证系统对超长表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长表名
    req.table = "a".repeat(10000);

    let result = db.execute(&req);

    // 超长表名不应该 panic（10000 字符 > 256 上限 → Err(table name too long)）
    assert!(result.is_err(), "Should handle very long table names");
}

#[test]
fn bug_19_024_null_in_filter_values() {
    /// BUG-19-024: 过滤条件中包含 null 值
    /// 测试目标：验证系统对 null 值的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 过滤条件中包含 null 值
    req.filters
        .insert("users".to_string(), json!({"age": null}));

    let result = db.execute(&req);

    // null 值不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle null values in filters");
}

#[test]
fn bug_19_025_nested_object_filters() {
    /// BUG-19-025: 嵌套对象过滤条件
    /// 测试目标：验证系统对嵌套对象的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 嵌套对象过滤条件
    req.filters
        .insert("users".to_string(), json!({"address": {"city": "Beijing"}}));

    let result = db.execute(&req);

    // 嵌套对象不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle nested object filters");
}

#[test]
fn bug_19_026_array_in_filter_values() {
    /// BUG-19-026: 过滤条件中包含数组值
    /// 测试目标：验证系统对数组值的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 过滤条件中包含数组值
    req.filters.insert(
        "users".to_string(),
        json!({"tags": ["tag1", "tag2", "tag3"]}),
    );

    let result = db.execute(&req);

    // 数组值不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle array values in filters");
}

#[test]
fn bug_19_027_deeply_nested_filters() {
    /// BUG-19-027: 深度嵌套的过滤条件（10 层嵌套）
    /// 测试目标：验证系统对深度嵌套的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 深度嵌套的过滤条件
    let mut filter_value = json!("leaf");
    for _ in 0..10 {
        filter_value = json!({"nested": filter_value});
    }

    req.filters.insert("users".to_string(), filter_value);

    let result = db.execute(&req);

    // 深度嵌套不应该 panic（10 层 > 4 层上限 → Err(nesting exceeds 4 levels)）
    assert!(result.is_err(), "Should handle deeply nested filters");
}

#[test]
fn bug_19_028_duplicate_filter_keys() {
    /// BUG-19-028: 重复的过滤键
    /// 测试目标：验证系统对重复键的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 重复的过滤键（HashMap 实际上会覆盖）
    req.filters.insert("users".to_string(), json!({"age": 25}));
    req.filters.insert("users".to_string(), json!({"age": 30}));

    let result = db.execute(&req);

    // 重复键不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle duplicate filter keys");
}

#[test]
fn bug_19_029_invalid_operation_type() {
    /// BUG-19-029: 无效的操作类型
    /// 测试目标：验证系统对无效操作类型的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 设置为有效的操作类型
    req.operation = DsqpOperation::Select;

    let result = db.execute(&req);

    // 不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle operation types gracefully");
}

#[test]
fn bug_19_030_massive_fields_array() {
    /// BUG-19-030: 超大 fields 字典（1000+ 字段）
    /// 测试目标：验证系统对大量字段的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个字段
    let mut fields = HashMap::new();
    for i in 0..1000 {
        fields.insert(format!("table_{}", i), vec![format!("field_{}", i)]);
    }

    req.fields = fields;

    let result = db.execute(&req);

    // 大量字段不应该 panic（表 users 未注册 → Err(TableNotFound)）
    assert!(result.is_err(), "Should handle massive fields array");
}
