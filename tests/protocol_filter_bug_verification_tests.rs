//! Protocol Filter 模块Bug猎杀测试
//!
//! 目标模块：
//! - protocol/filter.rs: 21.83%
//!
//! 专注于：
//! 1. 所有 FilterOp 变体的边界测试
//! 2. MAX_FILTER_DEPTH 和 MAX_TOTAL_CONDITIONS 限制
//! 3. 类型不匹配降级（Eq(Null)）
//! 4. 嵌套逻辑操作符
//! 5. $between 边界条件
//! 6. 数值操作边界
//! 7. 复杂嵌套场景

use pks_db::protocol::filter::{FilterOp, parse_filter};
use serde_json::json;

// ========================================
// 基本操作符测试 - 边界和类型不匹配
// ========================================

#[test]
fn test_parse_filter_eq_basic() {
    // 测试基本等值过滤器
    let filter = parse_filter("status", &json!("active"));
    assert!(matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_parse_filter_ne_basic() {
    // 测试不等值过滤器
    let filter = parse_filter("status", &json!({"$ne": "deleted"}));
    assert!(matches!(filter, FilterOp::Ne(_)));
}

#[test]
fn test_parse_filter_gt_with_valid_number() {
    // 测试大于过滤器 - 有效数字
    let filter = parse_filter("age", &json!({"$gt": 18}));
    assert!(matches!(filter, FilterOp::Gt(18.0)));
}

#[test]
fn test_parse_filter_gt_with_negative_number() {
    // 测试大于过滤器 - 负数边界
    let filter = parse_filter("temperature", &json!({"$gt": -273.15}));
    assert!(matches!(filter, FilterOp::Gt(-273.15)));
}

#[test]
fn test_parse_filter_gt_with_zero() {
    // 测试大于过滤器 - 零值边界
    let filter = parse_filter("count", &json!({"$gt": 0}));
    assert!(matches!(filter, FilterOp::Gt(0.0)));
}

#[test]
fn test_parse_filter_gt_with_floating_point() {
    // 测试大于过滤器 - 浮点数
    let filter = parse_filter("price", &json!({"$gt": 99.99}));
    assert!(matches!(filter, FilterOp::Gt(99.99)));
}

#[test]
fn test_parse_filter_gt_type_mismatch_string() {
    // 测试大于过滤器 - 字符串类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("age", &json!({"$gt": "twenty"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_gt_type_mismatch_boolean() {
    // 测试大于过滤器 - 布尔值类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("age", &json!({"$gt": true}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_gt_type_mismatch_null() {
    // 测试大于过滤器 - null 值类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("age", &json!({"$gt": null}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_gt_type_mismatch_array() {
    // 测试大于过滤器 - 数组类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("age", &json!({"$gt": [18, 25]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_gte_boundary_equal() {
    // 测试大于等于 - 边界相等
    let filter = parse_filter("score", &json!({"$gte": 100}));
    assert!(matches!(filter, FilterOp::Gte(100.0)));
}

#[test]
fn test_parse_filter_lt_negative_boundary() {
    // 测试小于 - 负数边界
    let filter = parse_filter("temp", &json!({"$lt": -100}));
    assert!(matches!(filter, FilterOp::Lt(-100.0)));
}

#[test]
fn test_parse_filter_lte_zero_boundary() {
    // 测试小于等于 - 零值边界
    let filter = parse_filter("quantity", &json!({"$lte": 0}));
    assert!(matches!(filter, FilterOp::Lte(0.0)));
}

#[test]
fn test_parse_filter_in_with_valid_array() {
    // 测试 $in 操作符 - 有效数组
    let filter = parse_filter("status", &json!({"$in": ["active", "pending"]}));
    assert!(matches!(filter, FilterOp::In(_)));
}

#[test]
fn test_parse_filter_in_with_empty_array() {
    // 测试 $in 操作符 - 空数组边界
    let filter = parse_filter("status", &json!({"$in": []}));
    assert!(matches!(filter, FilterOp::In(_)));
}

#[test]
fn test_parse_filter_in_type_mismatch_string() {
    // 测试 $in 操作符 - 字符串类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("status", &json!({"$in": "active"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_nin_with_valid_array() {
    // 测试 $nin 操作符 - 有效数组
    let filter = parse_filter("status", &json!({"$nin": ["deleted", "banned"]}));
    assert!(matches!(filter, FilterOp::Nin(_)));
}

#[test]
fn test_parse_filter_like_with_pattern() {
    // 测试 $like 操作符 - 有效模式
    let filter = parse_filter("name", &json!({"$like": "John%"}));
    assert!(matches!(filter, FilterOp::Like(_)));
}

#[test]
fn test_parse_filter_like_type_mismatch_number() {
    // 测试 $like 操作符 - 数字类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("name", &json!({"$like": 123}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_like_with_empty_string() {
    // 测试 $like 操作符 - 空字符串边界
    let filter = parse_filter("name", &json!({"$like": ""}));
    assert!(matches!(filter, FilterOp::Like(_)));
}

#[test]
fn test_parse_filter_not_like_basic() {
    // 测试 $not_like 操作符
    let filter = parse_filter("description", &json!({"$not_like": "%error%"}));
    assert!(matches!(filter, FilterOp::NotLike(_)));
}

#[test]
fn test_parse_filter_is_null_true() {
    // 测试 $is_null 操作符 - true
    let filter = parse_filter("deleted_at", &json!({"$is_null": true}));
    assert!(matches!(filter, FilterOp::IsNull(true)));
}

#[test]
fn test_parse_filter_is_null_false() {
    // 测试 $is_null 操作符 - false
    let filter = parse_filter("deleted_at", &json!({"$is_null": false}));
    assert!(matches!(filter, FilterOp::IsNull(false)));
}

#[test]
fn test_parse_filter_is_null_type_mismatch_string() {
    // 测试 $is_null 操作符 - 字符串类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("deleted_at", &json!({"$is_null": "true"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_exists_true() {
    // 测试 $exists 操作符 - true
    let filter = parse_filter("email", &json!({"$exists": true}));
    assert!(matches!(filter, FilterOp::Exists(true)));
}

#[test]
fn test_parse_filter_regex_with_pattern() {
    // 测试 $regex 操作符 - 有效正则表达式
    let filter = parse_filter("name", &json!({"$regex": "^John.*$"}));
    assert!(matches!(filter, FilterOp::Regex(_)));
}

#[test]
fn test_parse_filter_regex_type_mismatch_number() {
    // 测试 $regex 操作符 - 数字类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("name", &json!({"$regex": 123}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_contains_basic() {
    // 测试 $contains 操作符 - 包含子字符串
    let filter = parse_filter("description", &json!({"$contains": "error"}));
    assert!(matches!(filter, FilterOp::Contains(_)));
}

#[test]
fn test_parse_filter_contains_empty_string() {
    // 测试 $contains 操作符 - 空字符串
    let filter = parse_filter("description", &json!({"$contains": ""}));
    assert!(matches!(filter, FilterOp::Contains(_)));
}

#[test]
fn test_parse_filter_type_check_string() {
    // 测试 $type 操作符 - 字符串类型检查
    let filter = parse_filter("age", &json!({"$type": "number"}));
    assert!(matches!(filter, FilterOp::Type(_)));
}

#[test]
fn test_parse_filter_type_check_array() {
    // 测试 $type 操作符 - 数组类型检查
    let filter = parse_filter("tags", &json!({"$type": "array"}));
    assert!(matches!(filter, FilterOp::Type(_)));
}

#[test]
fn test_parse_filter_all_with_valid_array() {
    // 测试 $all 操作符 - 有效数组
    let filter = parse_filter("tags", &json!({"$all": ["tag1", "tag2"]}));
    assert!(matches!(filter, FilterOp::All(_)));
}

#[test]
fn test_parse_filter_all_type_mismatch_string() {
    // 测试 $all 操作符 - 字符串类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("tags", &json!({"$all": "tag1"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_size_with_valid_number() {
    // 测试 $size 操作符 - 有效数字
    let filter = parse_filter("items", &json!({"$size": 5}));
    assert!(matches!(filter, FilterOp::Size(5)));
}

#[test]
fn test_parse_filter_size_with_zero() {
    // 测试 $size 操作符 - 零值边界
    let filter = parse_filter("items", &json!({"$size": 0}));
    assert!(matches!(filter, FilterOp::Size(0)));
}

#[test]
fn test_parse_filter_size_with_large_number() {
    // 测试 $size 操作符 - 大数字
    let filter = parse_filter("items", &json!({"$size": 1000000}));
    assert!(matches!(filter, FilterOp::Size(1000000)));
}

#[test]
fn test_parse_filter_size_type_mismatch_string() {
    // 测试 $size 操作符 - 字符串类型不匹配，应降级为 Eq(Null)
    let filter = parse_filter("items", &json!({"$size": "5"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_size_with_negative_number() {
    // 测试 $size 操作符 - 负数（可能是边界bug）
    let filter = parse_filter("items", &json!({"$size": -1}));
    // 负数可能被转换为 usize，导致问题
    assert!(matches!(filter, FilterOp::Eq(json!(null)))); // 期望降级为 Eq(Null)
}

#[test]
fn test_parse_filter_size_with_floating_point() {
    // 测试 $size 操作符 - 浮点数类型不匹配
    let filter = parse_filter("items", &json!({"$size": 5.5}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

// ========================================
// $between 操作符边界测试
// ========================================

#[test]
fn test_parse_filter_between_two_valid_numbers() {
    // 测试 $between - 两个有效数字
    let filter = parse_filter("age", &json!({"$between": [18, 65]}));
    assert!(matches!(filter, FilterOp::Between(18.0, 65.0)));
}

#[test]
fn test_parse_filter_between_negative_range() {
    // 测试 $between - 负数范围
    let filter = parse_filter("temp", &json!({"$between": [-100, 50]}));
    assert!(matches!(filter, FilterOp::Between(-100.0, 50.0)));
}

#[test]
fn test_parse_filter_between_reversed_bounds() {
    // 测试 $between - 反向边界（可能导致bug）
    let filter = parse_filter("price", &json!({"$between": [100, 50]}));
    assert!(matches!(filter, FilterOp::Between(100.0, 50.0)));
}

#[test]
fn test_parse_filter_between_equal_bounds() {
    // 测试 $between - 相等边界
    let filter = parse_filter("value", &json!({"$between": [50, 50]}));
    assert!(matches!(filter, FilterOp::Between(50.0, 50.0)));
}

#[test]
fn test_parse_filter_between_only_one_element() {
    // 测试 $between - 只有一个元素（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": [18]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_three_elements() {
    // 测试 $between - 三个元素（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": [18, 65, 99]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_empty_array() {
    // 测试 $between - 空数组（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": []}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_with_strings() {
    // 测试 $between - 字符串数组（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": ["18", "65"]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_with_booleans() {
    // 测试 $between - 布尔值（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": [true, false]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_with_null_values() {
    // 测试 $between - 包含null值（应降级为 Eq(Null)）
    let filter = parse_filter("age", &json!({"$between": [18, null]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

// ========================================
// 逻辑操作符测试 - $and
// ========================================

#[test]
fn test_parse_filter_and_two_conditions() {
    // 测试 $and - 两个条件（数组格式直接传入）
    let filter = parse_filter(
        "$and",
        &json!( [
            {"status": "active"},
            {"age": {"$gt": 18}}
        ]),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_and_three_conditions() {
    // 测试 $and - 三个条件
    let filter = parse_filter(
        "$and",
        &json!( [
            {"status": "active"},
            {"age": {"$gt": 18}},
            {"deleted": false}
        ]),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_and_with_nested_and() {
    // 测试 $and - 嵌套 $and（这会被解析为字段条件）
    let filter = parse_filter(
        "$and",
        &json!( [
            {"status": "active"},
            {"$and": [
                {"age": {"$gt": 18}},
                {"age": {"$lt": 65}}
            ]}
        ]),
    );
    // 嵌套的 $and 应该被当作字段名处理
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_and_empty_array() {
    // 测试 $and - 空数组
    let filter = parse_filter("$and", &json!([]));
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_and_field_level() {
    // 测试字段级别的 $and（对象格式）
    let filter = parse_filter(
        "test_field",
        &json!({
            "$and": [
                {"status": "active"},
                {"age": {"$gt": 18}}
            ]
        }),
    );
    // 字段级逻辑算子不是本引擎支持的形态（逻辑算子仅识别顶层 key，
    // 生产层 executor/compound/helpers.rs 按顶层 key 分发）——对象整体
    // 走 Eq 兜底：字段值永不等于此对象，安全不匹配。
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// 逻辑操作符测试 - $or
// ========================================

#[test]
fn test_parse_filter_or_two_conditions() {
    // 测试 $or - 两个条件
    let filter = parse_filter(
        "$or",
        &json!( [
            {"status": "active"},
            {"status": "pending"}
        ]),
    );
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_or_with_nested_or() {
    // 测试 $or - 嵌套 $or
    let filter = parse_filter(
        "$or",
        &json!( [
            {"age": {"$lt": 18}},
            {"age": {"$gt": 65}}
        ]),
    );
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_or_field_level() {
    // 测试字段级别的 $or（对象格式）——同 and_field_level：字段级逻辑
    // 算子走 Eq 兜底（设计：逻辑算子仅识别顶层 key）
    let filter = parse_filter(
        "test_field",
        &json!({
            "$or": [
                {"status": "active"},
                {"status": "pending"}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// 逻辑操作符测试 - $not
// ========================================

#[test]
fn test_parse_filter_not_single_condition() {
    // $not 对象形态经 parse_logical_object_op 兼容路径解析（B6 保留路径：
    // 需 {"$not": {...}} 双层包裹；裸对象不识别，走 Eq 兜底）
    let filter = parse_filter(
        "$not",
        &json!({
            "$not": {
                "status": "deleted"
            }
        }),
    );
    assert!(matches!(filter, FilterOp::Not(_)));
}

#[test]
fn test_parse_filter_not_multiple_conditions() {
    // $not 多条件：同样需 {"$not": {...}} 双层包裹走兼容路径
    let filter = parse_filter(
        "$not",
        &json!({
            "$not": {
                "status": "deleted",
                "age": {"$lt": 18}
            }
        }),
    );
    assert!(matches!(filter, FilterOp::Not(_)));
}

#[test]
fn test_parse_filter_not_array_format() {
    // $not 不支持数组格式（数组逻辑算子只有 $or/$and/$nor）——
    // 裸数组 + "$not" key 走 Eq 兜底
    let filter = parse_filter(
        "$not",
        &json!([
            {"status": "deleted"}
        ]),
    );
    assert!(matches!(filter, FilterOp::Eq(_)));
}

// ========================================
// 逻辑操作符测试 - $nor
// ========================================

#[test]
fn test_parse_filter_nor_two_conditions() {
    // 测试 $nor - 两个条件
    let filter = parse_filter(
        "$nor",
        &json!( [
            {"status": "deleted"},
            {"status": "banned"}
        ]),
    );
    assert!(matches!(filter, FilterOp::Nor(_)));
}

#[test]
fn test_parse_filter_nor_empty_conditions() {
    // 测试 $nor - 空条件列表
    let filter = parse_filter("$nor", &json!([]));
    assert!(matches!(filter, FilterOp::Nor(_)));
}

// ========================================
// MAX_FILTER_DEPTH 边界测试
// ========================================

#[test]
fn test_parse_filter_max_depth_exactly_limit() {
    // 测试 MAX_FILTER_DEPTH - 恰好在限制内：32 层壳（入口 object-op 消化最外层，
    // 最深 parse_filter_depth 递归 depth=31 < 32，不触发降级）
    let mut filter_value = json!(true);
    for _ in 0..32 {
        filter_value = json!({ "$and": [filter_value] });
    }
    let filter = parse_filter("$and", &filter_value);
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_max_depth_exceeded_by_one() {
    // 测试 MAX_FILTER_DEPTH - 超过限制1层：33 层壳（最深递归 depth=32 >= 32 触发降级）
    let mut filter_value = json!(true);
    for _ in 0..33 {
        filter_value = json!({ "$and": [filter_value] });
    }
    let filter = parse_filter("$and", &filter_value);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_max_depth_deeply_exceeded() {
    // 测试 MAX_FILTER_DEPTH - 深度超过限制（50层）
    let mut filter_value = json!(true);
    for _ in 0..50 {
        filter_value = json!({ "$and": [filter_value] });
    }
    let filter = parse_filter("$and", &filter_value);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_max_depth_with_mixed_operators() {
    // 测试 MAX_FILTER_DEPTH - 混合操作符的深度计算
    let filter = parse_filter(
        "$or",
        &json!({
            "$or": [
                {"$and": [
                    {"level1": true},
                    {"level2": true},
                    {"level3": true},
                    {"level4": true},
                    {"level5": true},
                    {"level6": true},
                    {"level7": true},
                    {"level8": true},
                    {"level9": true},
                    {"level10": true},
                    {"level11": true},
                    {"level12": true},
                    {"level13": true},
                    {"level14": true},
                    {"level15": true},
                    {"level16": true},
                    {"level17": true},
                    {"level18": true},
                    {"level19": true},
                    {"level20": true},
                    {"level21": true},
                    {"level22": true},
                    {"level23": true},
                    {"level24": true},
                    {"level25": true},
                    {"level26": true},
                    {"level27": true},
                    {"level28": true},
                    {"level29": true},
                    {"level30": true},
                    {"level31": true},
                    {"level32": true},
                    {"level33": true},
                ]}
            ]
        }),
    );
    // 混合算子但总深度仅 3 层、条件 35 个，均远低于上限，正常解析
    assert!(matches!(filter, FilterOp::Or(_)));
}

// ========================================
// MAX_TOTAL_CONDITIONS 边界测试
// ========================================

#[test]
fn test_parse_filter_max_conditions_simple_approach() {
    // 测试 MAX_TOTAL_CONDITIONS - 通过大量浅层条件超过限制
    let conditions: Vec<serde_json::Value> = (0..10001).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_max_conditions_nested_approach() {
    // 测试 MAX_TOTAL_CONDITIONS - 通过嵌套超过限制
    // 原构造每轮覆盖 filter_value（只有 100 条，永不触限）——改为
    // 每层把上一层裹进去，100 层 × 100 条累积 > 10000 触发降级
    let mut filter_value = json!(true);
    for i in 0..100 {
        let mut and_conditions = Vec::new();
        for j in 0..100 {
            and_conditions.push(json!({format!("field{}", j): i}));
        }
        and_conditions.push(filter_value);
        filter_value = json!({"$and": and_conditions});
    }
    let filter = parse_filter("$and", &filter_value);
    // 应该降级为 Eq(Null)
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_just_under_conditions_limit() {
    // 测试 MAX_TOTAL_CONDITIONS - 恰好在限制下
    let conditions: Vec<serde_json::Value> = (0..9999).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$or": conditions});
    let filter = parse_filter("$or", &filter_value);
    // 应该能正常解析
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_exactly_at_conditions_limit() {
    // 测试 MAX_TOTAL_CONDITIONS - 10000 条条件：cond_count 计数含入口调用
    // （入口 1 + 每条件 1 = 10001 > 10000），恰好触发降级
    let conditions: Vec<serde_json::Value> = (0..10000).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

// ========================================
// 复杂嵌套场景测试
// ========================================

#[test]
fn test_parse_filter_complex_mixed_operators() {
    // 测试复杂混合操作符（顶层 $and，生产分发形态）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"status": "active"},
                {"$or": [
                    {"age": {"$gte": 18}},
                    {"age": {"$lt": 65}}
                ]},
                {"$nor": [
                    {"deleted": true},
                    {"banned": true}
                ]}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_deeply_nested_and_or() {
    // 测试深度嵌套的 $and/$or（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"level1": true},
                {"$or": [
                    {"level2a": true},
                    {"$and": [
                        {"level3a": true},
                        {"level3b": true}
                    ]}
                ]}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_multiple_field_types() {
    // 测试多个字段类型的组合（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"name": {"$type": "string"}},
                {"age": {"$type": "number"}},
                {"active": {"$type": "bool"}},
                {"tags": {"$type": "array"}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_with_all_comparison_operators() {
    // 测试所有比较运算符的组合（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"value": {"$gt": 0}},
                {"value": {"$gte": 10}},
                {"value": {"$lt": 100}},
                {"value": {"$lte": 90}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_with_regex_and_like_combination() {
    // 测试正则表达式和like的组合（顶层 $or）
    let filter = parse_filter(
        "$or",
        &json!({
            "$or": [
                {"name": {"$regex": "^admin.*"}},
                {"description": {"$like": "%error%"}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_in_and_nin_combination() {
    // 测试 $in 和 $nin 的组合（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"status": {"$in": ["active", "pending"]}},
                {"status": {"$nin": ["deleted", "banned"]}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_exists_and_is_null_combination() {
    // 测试 $exists 和 $is_null 的组合（顶层 $or）
    let filter = parse_filter(
        "$or",
        &json!({
            "$or": [
                {"field": {"$exists": true}},
                {"field": {"$is_null": true}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_size_and_all_combination() {
    // 测试 $size 和 $all 的组合（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"items": {"$size": 5}},
                {"tags": {"$all": ["tag1", "tag2"]}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_contains_and_type_combination() {
    // 测试 $contains 和 $type 的组合（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"text": {"$type": "string"}},
                {"text": {"$contains": "keyword"}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

// ========================================
// 边界值和特殊场景测试
// ========================================

#[test]
fn test_parse_filter_with_very_large_number() {
    // 测试非常大的数字（浮点精度边界）
    let filter = parse_filter("value", &json!({"$gt": 1.7976931348623157e308}));
    assert!(matches!(filter, FilterOp::Gt(_)));
}

#[test]
fn test_parse_filter_with_very_small_number() {
    // 测试非常小的数字
    let filter = parse_filter("value", &json!({"$lt": -1.7976931348623157e308}));
    assert!(matches!(filter, FilterOp::Lt(_)));
}

#[test]
fn test_parse_filter_with_nan_value() {
    // NaN：serde_json Number::from_f64 对非有限数返回 None，json! 宏降级为
    // Null → parse_numeric_op 走 A-82-2 Eq(Null) 降级（永不匹配）
    let filter = parse_filter("value", &json!({"$gt": f64::NAN}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_with_infinity_value() {
    // Infinity 同 NaN：json! 宏降级 Null → Eq(Null) 降级
    let filter = parse_filter("value", &json!({"$gt": f64::INFINITY}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_with_neg_infinity_value() {
    // 负 Infinity 同 NaN：json! 宏降级 Null → Eq(Null) 降级
    let filter = parse_filter("value", &json!({"$lt": f64::NEG_INFINITY}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_with_infinity() {
    // $between 含 Infinity：json! 宏对 inf 降级 Null → as_f64 None
    // → parse_between_op 降级 Eq(Null)
    let filter = parse_filter("value", &json!({"$between": [0.0, f64::INFINITY]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_between_with_neg_infinity() {
    // $between 含负 Infinity：同上降级 Eq(Null)
    let filter = parse_filter("value", &json!({"$between": [f64::NEG_INFINITY, 0.0]}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_empty_object() {
    // 测试空对象（默认为 Eq）
    let filter = parse_filter("status", &json!({}));
    assert!(matches!(filter, FilterOp::Eq(_)));
}

#[test]
fn test_parse_filter_with_very_long_string() {
    // 测试超长字符串（可能导致性能问题）
    let long_string = "a".repeat(100000);
    let filter = parse_filter(
        "description",
        &json!({"$like": format!("{}%", long_string)}),
    );
    assert!(matches!(filter, FilterOp::Like(_)));
}

#[test]
fn test_parse_filter_with_special_regex_chars() {
    // 测试特殊正则表达式字符（原 pattern 字符类内 `_-.` 是非法区间，
    // 编译期校验会降级 Eq(Null)——转义 - 与 . 后应正常构造）
    let filter = parse_filter("name", &json!({"$regex": "^[a-zA-Z0-9_\\-.]+$"}));
    assert!(matches!(filter, FilterOp::Regex(_)));
}

#[test]
fn test_parse_filter_with_invalid_regex() {
    // 无效正则（regex crate 不支持 lookbehind）：build_simple_op 编译期
    // 校验失败降级 Eq(Null)（防运行时 panic 的既定设计）
    let filter = parse_filter("name", &json!({"$regex": "(?<=abc"}));
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_with_unicode_characters() {
    // 测试 Unicode 字符
    let filter = parse_filter("name", &json!({"$regex": "^[\\p{L}\\p{N}]+$"}));
    assert!(matches!(filter, FilterOp::Regex(_)));
}

#[test]
fn test_parse_filter_like_with_wildcards() {
    // 测试 $like 中的通配符
    let filter = parse_filter("name", &json!({"$like": "%John%"}));
    assert!(matches!(filter, FilterOp::Like(_)));
}

#[test]
fn test_parse_filter_like_with_multiple_wildcards() {
    // 测试多个通配符
    let filter = parse_filter("text", &json!({"$like": "%start%middle%end%"}));
    assert!(matches!(filter, FilterOp::Like(_)));
}

#[test]
fn test_parse_filter_all_with_mixed_types() {
    // 测试 $all 包含混合类型
    let filter = parse_filter("tags", &json!({"$all": [1, "tag2", true]}));
    assert!(matches!(filter, FilterOp::All(_)));
}

#[test]
fn test_parse_filter_all_with_null_values() {
    // 测试 $all 包含 null 值
    let filter = parse_filter("data", &json!({"$all": [1, null, "three"]}));
    assert!(matches!(filter, FilterOp::All(_)));
}

#[test]
fn test_parse_filter_size_with_max_usize() {
    // 测试 $size 接近 usize::MAX
    let filter = parse_filter("data", &json!({"$size": usize::MAX - 1}));
    if let FilterOp::Size(size) = filter {
        assert_eq!(size, usize::MAX - 1);
    } else {
        panic!("Expected FilterOp::Size, got {:?}", filter);
    }
}

#[test]
fn test_parse_filter_multiple_operators_same_field() {
    // 测试同一字段多个操作符（顶层 $and 下同字段多条件 AND）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"age": {"$gt": 18}},
                {"age": {"$lt": 65}}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_conflicting_conditions() {
    // 测试冲突条件（顶层 $and 下同字段等值互斥，逻辑上永不匹配）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"status": "active"},
                {"status": "pending"}
            ]
        }),
    );
    // 应该能创建 FilterOp，虽然逻辑上永远不匹配
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_self_referential_condition() {
    // 测试自指条件（边界bug）
    let filter = parse_filter("value", &json!({"$gt": "$value"}));
    // 应该降级为 Eq(Null) 因为不是数字
    assert!(matches!(filter, FilterOp::Eq(json!(null))));
}

#[test]
fn test_parse_filter_deeply_nested_single_condition() {
    // 测试深度嵌套单个条件
    let mut nested = json!({"field": "value"});
    for _ in 0..31 {
        nested = json!({"$and": [nested]});
    }
    let filter = parse_filter("$and", &nested);
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_wide_and_shallow_tree() {
    // 测试宽而浅的树（可能超过条件数限制）
    let conditions: Vec<serde_json::Value> = (0..100)
        .map(|i| json!({format!("field{}", i): i}))
        .collect();

    let filter_value = json!({"$or": conditions});
    let filter = parse_filter("$or", &filter_value);
    assert!(matches!(filter, FilterOp::Or(_)));
}

#[test]
fn test_parse_filter_with_extreme_between_bounds() {
    // 测试 $between 极端边界值
    let filter = parse_filter("value", &json!({"$between": [-f64::MAX, f64::MAX]}));
    assert!(matches!(filter, FilterOp::Between(_, _)));
}

#[test]
fn test_parse_filter_zero_depth_conditions() {
    // 测试零深度但大量条件的场景（5000 < 10000 不触限）
    let conditions: Vec<serde_json::Value> = (0..5000).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_mixed_depth_and_conditions() {
    // 测试深度和条件数的组合边界（33 条 << 10000 上限，正常解析）
    let conditions: Vec<serde_json::Value> = (0..33).map(|i| json!({"field": i})).collect();

    let filter_value = json!({"$and": conditions});
    let filter = parse_filter("$and", &filter_value);
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn test_parse_filter_with_complex_realistic_scenario() {
    // 测试复杂现实场景（顶层 $and）
    let filter = parse_filter(
        "$and",
        &json!({
            "$and": [
                {"deleted_at": {"$is_null": true}},
                {"$or": [
                    {"age": {"$gte": 18}},
                    {"age": {"$lt": 65}}
                ]},
                {"status": {"$in": ["active", "pending"]}},
                {"$nor": [
                    {"banned": true},
                    {"role": {"$eq": "guest"}}
                ]}
            ]
        }),
    );
    assert!(matches!(filter, FilterOp::And(_)));
}

#[test]
fn probe_serde_json_infinity_is_null() {
    let j = serde_json::json!([0.0, f64::INFINITY]);
    let arr = j.as_array().unwrap();
    assert!(arr[1].is_null(), "expected Null, got {}", arr[1]);
}
