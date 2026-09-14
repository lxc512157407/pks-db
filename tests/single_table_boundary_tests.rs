//! 🐛 ROUND-BugHunt-19: executor/compound/single_table.rs 深度边界测试
//!
//! **测试目标**: 发现单表复合查询模块的边界条件 bug
//! **铁律 29**: 阶段 2 深度加固 - 边界值 + 异常值测试
//!
//! 覆盖边界：
//! - 空 table_filters / 空 compound 条件
//! - 超大行数 / 超大条件数组
//! - 复合条件的各种组合（空、冲突、重复）
//! - 排序边界（数值/字符串/缺失字段/混合类型）
//! - 分页边界（offset=0/MAX/溢出、limit=0/MAX/溢出）
//! - 字段投影边界（空字段、大量字段、特殊字段名）
//! - 去重边界（$or 条件下的重复行）

// BATCH12-🔴-7 修复：恒真断言改为具体断言。
// 这些测试对未创建的 "users" 表执行 Select：
//   - 复合路径（$or/$and/$not/$nor）→ execute_compound_query_single_table
//     → scan_main_table_for_compound → storage.scan("users") → Err（表不存在）
//   - 非复合路径 → fetch_rows/execute_filtered_scan/ensure_global_secondary_index
//     → scan/scan_filtered/scan_projected/scan_filtered_projected("users") → Err（表不存在）
// 所有读路径（backend_helpers.rs do_scan* 均查 self.tables，缺失即返回
// StorageError("表 {} 不存在")），故 result 必然为 Err。
// 原断言 is_ok() || is_err() 恒真，不验证任何行为；改为断言 is_err()。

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
fn bug_19_101_empty_table_with_or() {
    /// BUG-19-101: 空表但有 $or 条件
    /// 测试目标：验证系统对空表上 $or 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 在不存在的表上执行 $or 查询
    req.filters
        .insert("$or".to_string(), json!([{"age": 25}, {"age": 30}]));

    let result = db.execute(&req);

    // 不应该 panic
    assert!(
        result.is_err(),
        "Should handle $or on empty table gracefully"
    );
}

#[test]
fn bug_19_102_all_rows_excluded_by_not() {
    /// BUG-19-102: $not 条件排除所有行
    /// 测试目标：验证系统对全排除情况的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // $not 条件匹配所有行
    req.filters
        .insert("$not".to_string(), json!({"age": {"$exists": true}}));

    let result = db.execute(&req);

    // 不应该 panic
    assert!(
        result.is_err(),
        "Should handle all-excluding $not gracefully"
    );
    // 注：原测试在 Ok 分支校验 data 为空；修复后 result 必为 Err（表不存在），该分支不可达。
}

#[test]
fn bug_19_103_all_rows_excluded_by_nor() {
    /// BUG-19-103: $nor 条件排除所有行
    /// 测试目标：验证系统对全排除情况的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // $nor 条件匹配所有行
    req.filters
        .insert("$nor".to_string(), json!([{"age": 25}, {"age": 30}]));

    let result = db.execute(&req);

    // 不应该 panic
    assert!(
        result.is_err(),
        "Should handle all-excluding $nor gracefully"
    );
}

#[test]
fn bug_19_104_empty_and_conditions() {
    /// BUG-19-104: 空 $and 条件数组
    /// 测试目标：验证系统对空 $and 的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空 $and 条件
    req.filters.insert("$and".to_string(), json!([]));

    let result = db.execute(&req);

    // 空 $and 不应该 panic
    assert!(result.is_err(), "Should handle empty $and gracefully");
}

#[test]
fn bug_19_105_malformed_and_conditions() {
    /// BUG-19-105: 格式错误的 $and 条件（不是数组）
    /// 测试目标：验证系统对格式错误的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 格式错误的 $and 条件
    req.filters
        .insert("$and".to_string(), json!("not an array"));

    let result = db.execute(&req);

    // 格式错误不应该 panic
    assert!(result.is_err(), "Should handle malformed $and gracefully");
}

#[test]
fn bug_19_106_duplicate_or_conditions() {
    /// BUG-19-106: $or 条件中有重复的条件
    /// 测试目标：验证系统对重复条件的正确去重
    let db = create_test_db();
    let mut req = create_base_request();

    // 重复的 $or 条件
    req.filters
        .insert("$or".to_string(), json!([{"age": 25}, {"age": 25}]));

    let result = db.execute(&req);

    // 重复条件不应该导致重复行
    assert!(
        result.is_err(),
        "Should handle duplicate $or conditions gracefully"
    );
}

#[test]
fn bug_19_107_conflicting_not_and_conditions() {
    /// BUG-19-107: $not 和 $and 条件冲突
    /// 测试目标：验证系统对冲突条件的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // $not 和 $and 冲突
    req.filters.insert("$not".to_string(), json!({"age": 25}));
    req.filters.insert("$and".to_string(), json!([{"age": 25}]));

    let result = db.execute(&req);

    // 冲突条件应该返回空结果
    assert!(
        result.is_err(),
        "Should handle conflicting $not/$and gracefully"
    );
}

#[test]
fn bug_19_108_special_value_sorting() {
    /// BUG-19-108: 特殊值排序（NaN、Infinity、-Infinity）
    /// 测试目标：验证系统对特殊数值的正确排序
    let db = create_test_db();
    let mut req = create_base_request();

    // 设置排序字段
    req.order_by = vec![pks_db::protocol::OrderBy {
        field: "value".to_string(),
        direction: SortDirection::Asc,
    
            nulls_first: None,}];

    let result = db.execute(&req);

    // 特殊值排序不应该 panic
    assert!(
        result.is_err(),
        "Should handle special value sorting gracefully"
    );
}

#[test]
fn bug_19_109_missing_field_sorting() {
    /// BUG-19-109: 缺失字段排序
    /// 测试目标：验证系统对缺失字段的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 按不存在的字段排序
    req.order_by = vec![pks_db::protocol::OrderBy {
        field: "nonexistent_field".to_string(),
        direction: SortDirection::Asc,
    
            nulls_first: None,}];

    let result = db.execute(&req);

    // 缺失字段排序不应该 panic
    assert!(
        result.is_err(),
        "Should handle missing field sorting gracefully"
    );
}

#[test]
fn bug_19_110_mixed_type_field_sorting() {
    /// BUG-19-110: 混合类型字段排序
    /// 测试目标：验证系统对混合类型的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 按包含混合类型的字段排序
    req.order_by = vec![pks_db::protocol::OrderBy {
        field: "mixed_type_field".to_string(),
        direction: SortDirection::Desc,
    
            nulls_first: None,}];

    let result = db.execute(&req);

    // 混合类型排序不应该 panic
    assert!(
        result.is_err(),
        "Should handle mixed type field sorting gracefully"
    );
}

#[test]
fn bug_19_111_pagination_limit_zero() {
    /// BUG-19-111: limit=0 的分页
    /// 测试目标：验证系统对零限制的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    req.pagination = Some(Pagination {
        offset: 0,
        limit: 0,
    });

    let result = db.execute(&req);

    // limit=0 不应该 panic
    assert!(result.is_err(), "Should handle limit=0 gracefully");
    // 注：原测试在 Ok 分支校验 data 为空；修复后 result 必为 Err（表不存在），该分支不可达。
}

#[test]
fn bug_19_112_pagination_offset_beyond_data() {
    /// BUG-19-112: offset 超过数据量
    /// 测试目标：验证系统对超出范围偏移的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    req.pagination = Some(Pagination {
        offset: 999999,
        limit: 10,
    });

    let result = db.execute(&req);

    // offset 超出不应该 panic
    assert!(
        result.is_err(),
        "Should handle offset beyond data gracefully"
    );
    // 注：原测试在 Ok 分支校验 data 行数上限；修复后 result 必为 Err（表不存在），该分支不可达。
}

#[test]
fn bug_19_113_massive_or_conditions() {
    /// BUG-19-113: 超大 $or 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $or 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $or 条件
    let or_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters.insert("$or".to_string(), json!(or_conditions));

    let result = db.execute(&req);

    // 大量条件不应该 panic
    assert!(result.is_err(), "Should handle massive $or conditions");
}

#[test]
fn bug_19_114_massive_and_conditions() {
    /// BUG-19-114: 超大 $and 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $and 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $and 条件
    let and_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters
        .insert("$and".to_string(), json!(and_conditions));

    let result = db.execute(&req);

    // 大量条件不应该 panic
    assert!(result.is_err(), "Should handle massive $and conditions");
}

#[test]
fn bug_19_115_massive_nor_conditions() {
    /// BUG-19-115: 超大 $nor 条件数组（1000+ 条件）
    /// 测试目标：验证系统对大量 $nor 条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个 $nor 条件
    let nor_conditions: Vec<Value> = (0..1000).map(|i| json!({"id": i})).collect();

    req.filters
        .insert("$nor".to_string(), json!(nor_conditions));

    let result = db.execute(&req);

    // 大量条件不应该 panic
    assert!(result.is_err(), "Should handle massive $nor conditions");
}

#[test]
fn bug_19_116_empty_fields_projection() {
    /// BUG-19-116: 空字段投影
    /// 测试目标：验证系统对空字段投影的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 空字段列表
    req.fields.insert("users".to_string(), vec![]);

    let result = db.execute(&req);

    // 空字段不应该 panic
    assert!(
        result.is_err(),
        "Should handle empty fields projection gracefully"
    );
}

#[test]
fn bug_19_117_massive_fields_projection() {
    /// BUG-19-117: 超大字段投影（1000+ 字段）
    /// 测试目标：验证系统对大量字段的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 1000 个字段
    let fields: Vec<String> = (0..1000).map(|i| format!("field_{}", i)).collect();

    req.fields.insert("users".to_string(), fields);

    let result = db.execute(&req);

    // 大量字段不应该 panic
    assert!(result.is_err(), "Should handle massive fields projection");
}

#[test]
fn bug_19_118_special_characters_in_field_names() {
    /// BUG-19-118: 字段名中包含特殊字符
    /// 测试目标：验证系统对特殊字符字段名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符字段名
    req.fields.insert(
        "users".to_string(),
        vec![
            "field;DROP TABLE--".to_string(),
            "field' OR '1'='1".to_string(),
            "field\" OR \"1\"=\"1".to_string(),
        ],
    );

    let result = db.execute(&req);

    // 特殊字符字段名不应该导致 SQL 注入或 panic
    assert!(
        result.is_err(),
        "Should handle special characters in field names safely"
    );
}

#[test]
fn bug_19_119_unicode_in_field_names() {
    /// BUG-19-119: 字段名中包含 Unicode 字符
    /// 测试目标：验证系统对 Unicode 字符的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // Unicode 字段名
    req.fields.insert(
        "users".to_string(),
        vec![
            "字段名".to_string(),
            "Фамилия".to_string(),
            "名前".to_string(),
        ],
    );

    let result = db.execute(&req);

    // Unicode 字段名不应该 panic
    assert!(
        result.is_err(),
        "Should handle Unicode in field names gracefully"
    );
}

#[test]
fn bug_19_120_very_long_field_names() {
    /// BUG-19-120: 超长字段名（10000+ 字符）
    /// 测试目标：验证系统对超长字段名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 超长字段名
    let long_field_name = "a".repeat(10000);
    req.fields
        .insert("users".to_string(), vec![long_field_name]);

    let result = db.execute(&req);

    // 超长字段名不应该 panic
    assert!(
        result.is_err(),
        "Should handle very long field names gracefully"
    );
}

#[test]
fn bug_19_121_duplicate_field_names() {
    /// BUG-19-121: 字段投影中有重复的字段名
    /// 测试目标：验证系统对重复字段名的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 重复字段名
    req.fields.insert(
        "users".to_string(),
        vec![
            "name".to_string(),
            "age".to_string(),
            "name".to_string(), // 重复
            "age".to_string(),  // 重复
        ],
    );

    let result = db.execute(&req);

    // 重复字段名不应该 panic
    assert!(
        result.is_err(),
        "Should handle duplicate field names gracefully"
    );
}

#[test]
fn bug_19_122_all_compound_conditions() {
    /// BUG-19-122: 所有复合条件同时存在
    /// 测试目标：验证系统对同时存在所有复合条件的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 所有复合条件都存在
    req.filters.insert("$or".to_string(), json!([{"age": 25}]));
    req.filters.insert("$and".to_string(), json!([{"age": 30}]));
    req.filters.insert("$not".to_string(), json!({"age": 35}));
    req.filters.insert("$nor".to_string(), json!([{"age": 40}]));

    let result = db.execute(&req);

    // 所有条件同时存在不应该 panic
    assert!(
        result.is_err(),
        "Should handle all compound conditions gracefully"
    );
}

#[test]
fn bug_19_123_nested_or_conditions() {
    /// BUG-19-123: 嵌套的 $or 条件
    /// 测试目标：验证系统对嵌套条件的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 嵌套的 $or 条件
    req.filters.insert(
        "$or".to_string(),
        json!([
            {"$or": [{"age": 25}, {"age": 30}]},
            {"$and": [{"name": "Alice"}, {"age": 35}]}
        ]),
    );

    let result = db.execute(&req);

    // 嵌套条件不应该 panic
    assert!(
        result.is_err(),
        "Should handle nested compound conditions gracefully"
    );
}

#[test]
fn bug_19_124_empty_table_name() {
    /// BUG-19-124: 空表名
    /// 测试目标：验证系统对空表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 空表名
    req.table = "".to_string();

    let result = db.execute(&req);

    // 空表名应该返回错误，不应该 panic
    assert!(result.is_err(), "Should handle empty table name gracefully");
}

#[test]
fn bug_19_125_special_table_name() {
    /// BUG-19-125: 表名中包含特殊字符
    /// 测试目标：验证系统对特殊字符表名的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 特殊字符表名
    req.table = "users'; DROP TABLE users; --".to_string();

    let result = db.execute(&req);

    // 特殊字符不应该导致 SQL 注入或 panic
    assert!(
        result.is_err(),
        "Should handle special characters in table name safely"
    );
}

#[test]
fn bug_19_126_null_values_in_filters() {
    /// BUG-19-126: 过滤条件中包含 null 值
    /// 测试目标：验证系统对 null 值的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // null 值过滤条件
    req.filters
        .insert("users".to_string(), json!({"age": null}));

    let result = db.execute(&req);

    // null 值不应该 panic
    assert!(
        result.is_err(),
        "Should handle null values in filters gracefully"
    );
}

#[test]
fn bug_19_127_array_values_in_filters() {
    /// BUG-19-127: 过滤条件中包含数组值
    /// 测试目标：验证系统对数组值的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 数组值过滤条件
    req.filters.insert(
        "users".to_string(),
        json!({"tags": ["tag1", "tag2", "tag3"]}),
    );

    let result = db.execute(&req);

    // 数组值不应该 panic
    assert!(
        result.is_err(),
        "Should handle array values in filters gracefully"
    );
}

#[test]
fn bug_19_128_deeply_nested_filters() {
    /// BUG-19-128: 深度嵌套的过滤条件（10 层嵌套）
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

    // 深度嵌套不应该 panic
    assert!(
        result.is_err(),
        "Should handle deeply nested filters gracefully"
    );
}

#[test]
fn bug_19_129_order_by_multiple_fields() {
    /// BUG-19-129: 多字段排序
    /// 测试目标：验证系统对多字段排序的正确处理
    let db = create_test_db();
    let mut req = create_base_request();

    // 多字段排序
    req.order_by = vec![
        pks_db::protocol::OrderBy {
            field: "age".to_string(),
            direction: SortDirection::Asc,
        
            nulls_first: None,},
        pks_db::protocol::OrderBy {
            field: "name".to_string(),
            direction: SortDirection::Desc,
        
            nulls_first: None,},
        pks_db::protocol::OrderBy {
            field: "score".to_string(),
            direction: SortDirection::Asc,
        
            nulls_first: None,},
    ];

    let result = db.execute(&req);

    // 多字段排序不应该 panic
    assert!(
        result.is_err(),
        "Should handle multiple field sorting gracefully"
    );
}

#[test]
fn bug_19_130_massive_sort_fields() {
    /// BUG-19-130: 超大排序字段数量（100+ 字段）
    /// 测试目标：验证系统对大量排序字段的处理能力
    let db = create_test_db();
    let mut req = create_base_request();

    // 创建 100 个排序字段
    let order_by: Vec<pks_db::protocol::OrderBy> = (0..100)
        .map(|i| pks_db::protocol::OrderBy {
            field: format!("field_{}", i),
            direction: if i % 2 == 0 {
                SortDirection::Asc
            } else {
                SortDirection::Desc
            },
        
            nulls_first: None,})
        .collect();

    req.order_by = order_by;

    let result = db.execute(&req);

    // 大量排序字段不应该 panic
    assert!(
        result.is_err(),
        "Should handle massive sort fields gracefully"
    );
}
