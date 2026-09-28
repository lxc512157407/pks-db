//! Plan 0 / S0.12 CRUD 过滤操作符覆盖率补测
//!
//! 补测 docs/feature-inventory/crud.md 中标注 "需补测试" 的过滤相关功能点：
//! - CRUD-53: 复合 FilterOp（$or/$and/$nor/$not 嵌套）
//! - CRUD-53: Type/All/Size 分支矩阵
//! - CRUD-54: wildcard_match 通配符组合（通过 Like 间接测试）
//! - CRUD-52: Between 边界
//!
//! 所有测试通过 public API `eval_filter_op` / `filter_rows` 调用，不依赖全局状态。

use pks_db::protocol::FilterOp;
use pks_db::storage::pks_backend::types::{CompactValue, Row};
use pks_db::storage::pks_backend::utils::{eval_filter_op, filter_rows};

use serde_json::json;
use std::collections::HashMap;

// ========================================================================
// CRUD-54: wildcard_match 通配符组合（通过 eval_filter_op + Like 间接测试）
// ========================================================================

/// 百分号通配符匹配任意后缀
#[test]
fn like_suffix_wildcard_matches_ending() {
    // Arrange
    let val = CompactValue::from_json_value(json!("hello_world"));

    // Act & Assert — %world 匹配以 world 结尾的字符串
    assert!(
        eval_filter_op(&val, &FilterOp::Like("%world".into())),
        "%world 应匹配 hello_world"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("%xyz".into())),
        "%xyz 不应匹配 hello_world"
    );
}

/// 百分号通配符匹配任意前缀
#[test]
fn like_prefix_wildcard_matches_beginning() {
    let val = CompactValue::from_json_value(json!("hello_world"));

    assert!(
        eval_filter_op(&val, &FilterOp::Like("hello%".into())),
        "hello% 应匹配 hello_world"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("world%".into())),
        "world% 不应匹配 hello_world（world 在中间不在开头）"
    );
}

/// 百分号通配符匹配中间子串
#[test]
fn like_both_sides_wildcard_matches_substring() {
    let val = CompactValue::from_json_value(json!("hello_world"));

    assert!(
        eval_filter_op(&val, &FilterOp::Like("%lo_wo%".into())),
        "%lo_wo% 应匹配 hello_world"
    );
    assert!(
        eval_filter_op(&val, &FilterOp::Like("%o_w%".into())),
        "%o_w% 应匹配 hello_world"
    );
}

/// 下划线通配符匹配单个字符
#[test]
fn like_underscore_matches_single_char() {
    let val = CompactValue::from_json_value(json!("abc"));

    assert!(
        eval_filter_op(&val, &FilterOp::Like("a_c".into())),
        "a_c 应匹配 abc"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("a__c".into())),
        "a__c (两个下划线) 不应匹配 abc (3 字符)"
    );
}

/// 无通配符时精确匹配
#[test]
fn like_no_wildcard_is_exact_match() {
    let val = CompactValue::from_json_value(json!("abc"));

    assert!(
        eval_filter_op(&val, &FilterOp::Like("abc".into())),
        "无通配符时应精确匹配"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::Like("abd".into())),
        "无通配符时 abd 不应匹配 abc"
    );
}

/// 百分号匹配空字符串（边界）
#[test]
fn like_percent_only_matches_anything_including_empty() {
    let empty = CompactValue::from_json_value(json!(""));
    let nonempty = CompactValue::from_json_value(json!("abc"));

    assert!(
        eval_filter_op(&empty, &FilterOp::Like("%".into())),
        "单 % 应匹配空字符串"
    );
    assert!(
        eval_filter_op(&nonempty, &FilterOp::Like("%".into())),
        "单 % 应匹配任意非空字符串"
    );
}

/// NotLike 返回与 Like 相反的结果
#[test]
fn notlike_returns_inverse_of_like() {
    let val = CompactValue::from_json_value(json!("hello"));

    assert!(
        eval_filter_op(&val, &FilterOp::NotLike("%xyz%".into())),
        "NotLike %xyz% 应为 true（hello 不含 xyz）"
    );
    assert!(
        !eval_filter_op(&val, &FilterOp::NotLike("%ell%".into())),
        "NotLike %ell% 应为 false（hello 含 ell）"
    );
}

// ========================================================================
// CRUD-53: Type / All / Size 分支矩阵
// ========================================================================

/// Type 操作符按类型名匹配
#[test]
fn type_filter_matches_by_type_name() {
    // string
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!("hi")),
        &FilterOp::Type("string".into())
    ));
    // number
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(42)),
        &FilterOp::Type("number".into())
    ));
    // bool
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(true)),
        &FilterOp::Type("bool".into())
    ));
    // null
    assert!(eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Type("null".into())
    ));
    // 类型不匹配
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!("hi")),
        &FilterOp::Type("number".into())
    ));
    // 未知类型名返回 false
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!(1)),
        &FilterOp::Type("unknown_type".into())
    ));
}

/// All 操作符验证数组包含全部指定元素
#[test]
fn all_filter_requires_every_element_present() {
    let arr = CompactValue::from_json_value(json!([1, 2, 3, 4]));

    // 全部存在
    assert!(eval_filter_op(
        &arr,
        &FilterOp::All(vec![json!(1), json!(3)])
    ));
    // 部分缺失
    assert!(!eval_filter_op(
        &arr,
        &FilterOp::All(vec![json!(1), json!(99)])
    ));
    // 空要求列表 → vacuously true
    assert!(eval_filter_op(&arr, &FilterOp::All(vec![])));
    // 非数组值 → false
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!(42)),
        &FilterOp::All(vec![json!(42)])
    ));
}

/// Size 操作符验证数组长度
#[test]
fn size_filter_checks_array_length() {
    let arr = CompactValue::from_json_value(json!([10, 20, 30]));

    assert!(eval_filter_op(&arr, &FilterOp::Size(3)));
    assert!(!eval_filter_op(&arr, &FilterOp::Size(2)));
    assert!(!eval_filter_op(&arr, &FilterOp::Size(0)));
    // 非数组值 → false
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!("abc")),
        &FilterOp::Size(3)
    ));
}

// ========================================================================
// CRUD-52: Between 边界
// ========================================================================

/// Between 包含两端（闭区间 [lo, hi]）
#[test]
fn between_is_inclusive_on_both_ends() {
    // 边界值 lo == val
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(10)),
        &FilterOp::Between(10.0, 20.0)
    ));
    // 边界值 hi == val
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(20)),
        &FilterOp::Between(10.0, 20.0)
    ));
    // 中间值
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(15)),
        &FilterOp::Between(10.0, 20.0)
    ));
    // lo == hi（单值匹配）
    assert!(eval_filter_op(
        &CompactValue::from_json_value(json!(10)),
        &FilterOp::Between(10.0, 10.0)
    ));
    // 超出范围
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!(9)),
        &FilterOp::Between(10.0, 20.0)
    ));
}

/// lo > hi 时 Between 不匹配任何值
#[test]
fn between_inverted_range_matches_nothing() {
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!(15)),
        &FilterOp::Between(20.0, 10.0)
    ));
    // lo == hi == val 但反转定义时仍可能匹配（15 不在 [20,10]）
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!(10)),
        &FilterOp::Between(20.0, 10.0)
    ));
}

/// Between 对非数值返回 false
#[test]
fn between_returns_false_for_non_numeric() {
    assert!(!eval_filter_op(
        &CompactValue::from_json_value(json!("abc")),
        &FilterOp::Between(1.0, 10.0)
    ));
    assert!(!eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Between(0.0, 1.0)
    ));
}

// ========================================================================
// CRUD-53: 复合 FilterOp 的 filter_rows 字段级行为
// ========================================================================
//
// 勘误（2026-06-19）：此前注释称 $or/$and/$nor/$not 在 filter_rows 中为"死代码"
// 是错误判断。实测确认（plan0_crud_coverage_tests.rs 23/24 通过）：
// - $or / $nor（Array 格式）：filter_rows None 分支（filter.rs:148-163）正确求值。
// - $and：正常工作，但 parse_filter 无 $eq 显式分支，需用裸值而非 {"$eq": v}。
// - $not（Object 格式）：filter.rs:166 `map.get("$not")` 是真实 bug，
//   应直接遍历 map 而非查找 "$not" key。已记为 #[ignore]，待 Plan 2/3 修复。
// 以下测试覆盖 filter_rows 实际支持的路径（多字段隐式 AND、$in、$contains 等）。

/// 构建单行数据供 filter_rows 测试
fn make_row(key: i64, data: &[(&str, serde_json::Value)]) -> Row {
    let mut field_names = Vec::new();
    let mut values = Vec::new();
    for (name, val) in data {
        field_names.push((*name).to_string());
        values.push(CompactValue::from_json_value(val.clone()));
    }
    Row {
        key,
        field_names: std::sync::Arc::new(field_names),
        values: values.into(),
     system_values: std::collections::HashMap::new()}
}

/// 多字段条件组合 = 隐式 AND（filters.iter().all）
#[test]
fn filter_rows_multiple_fields_are_implicitly_anded() {
    // Arrange
    let rows = vec![
        make_row(1, &[("age", json!(25)), ("city", json!("NYC"))]),
        make_row(2, &[("age", json!(30)), ("city", json!("NYC"))]),
        make_row(3, &[("age", json!(30)), ("city", json!("LA"))]),
    ];

    // Act — 先测单字段 $gte，确认基本过滤可用
    let mut f1 = HashMap::new();
    f1.insert("age".to_string(), json!({"$gte": 30}));
    let r1 = filter_rows(rows.clone(), &f1);

    // Assert — age >= 30 匹配 key 2 和 3
    let keys1: Vec<i64> = r1.iter().map(|r| r.key).collect();
    assert_eq!(keys1, vec![2, 3], "$gte=30 应匹配 key 2 和 3");

    // Act — 多字段 AND
    // 注意：parse_filter 的 Object 分支没有 $eq 显式处理，传 {"$eq":"NYC"} 会把整个
    // 对象作为 Eq 值。直接传裸值 "NYC" 才会落入 Eq 分支（filter.rs:261 _ => Eq）。
    let mut f2 = HashMap::new();
    f2.insert("age".to_string(), json!({"$gte": 30}));
    f2.insert("city".to_string(), json!("NYC"));
    let r2 = filter_rows(rows, &f2);

    // Assert — 只有 key 2 同时满足
    let keys2: Vec<i64> = r2.iter().map(|r| r.key).collect();
    assert_eq!(keys2, vec![2], "多字段条件应隐式 AND");
}

/// eval_filter_op 对复合操作符返回 false（单值不支持逻辑组合）
#[test]
fn eval_filter_op_returns_false_for_compound_ops() {
    let val = CompactValue::from_json_value(json!(42));

    // Or/And/Nor/Not 在单值级别返回 false（它们只在 filter_rows 循环中处理）
    assert!(!eval_filter_op(
        &val,
        &FilterOp::Or(vec![vec![("x".into(), FilterOp::Eq(json!(1)))]])
    ));
    assert!(!eval_filter_op(
        &val,
        &FilterOp::And(vec![vec![("x".into(), FilterOp::Eq(json!(1)))]])
    ));
    assert!(!eval_filter_op(
        &val,
        &FilterOp::Nor(vec![vec![("x".into(), FilterOp::Eq(json!(1)))]])
    ));
    assert!(!eval_filter_op(
        &val,
        &FilterOp::Not(vec![("x".into(), FilterOp::Eq(json!(1)))])
    ));
}

/// Contains 操作符做纯子串匹配
#[test]
fn contains_filter_matches_substring() {
    let val = CompactValue::from_json_value(json!("hello world"));

    assert!(eval_filter_op(&val, &FilterOp::Contains("lo wo".into())));
    assert!(eval_filter_op(&val, &FilterOp::Contains("hello".into())));
    assert!(!eval_filter_op(&val, &FilterOp::Contains("xyz".into())));
}

/// 空过滤器返回所有行
#[test]
fn filter_rows_empty_filters_returns_all_rows() {
    let rows = vec![
        make_row(1, &[("age", json!(25))]),
        make_row(2, &[("age", json!(40))]),
    ];
    let filters = HashMap::new();

    let result = filter_rows(rows, &filters);

    assert_eq!(result.len(), 2, "空过滤器应返回所有行");
}

/// In 操作符匹配列表中的任一值
#[test]
fn in_filter_matches_any_value_in_list() {
    let rows = vec![
        make_row(1, &[("status", json!("active"))]),
        make_row(2, &[("status", json!("pending"))]),
        make_row(3, &[("status", json!("closed"))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("status".to_string(), json!({"$in": ["active", "closed"]}));

    let result = filter_rows(rows, &filters);

    let keys: Vec<i64> = result.iter().map(|r| r.key).collect();
    assert_eq!(keys, vec![1, 3], "$in 应匹配 active 和 closed");
}
