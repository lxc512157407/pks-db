//! protocol::filter 覆盖率驱动集成测试
//!
//! 被测函数：`parse_filter`、`parse_update_operation`（`src/protocol/filter.rs`）。
//! 覆盖维度：15 种算子 / 逻辑组合 / 降级路径 / 深度/条件上限 / 更新操作。
//! 铁律 16/17：AAA + 精确断言 + 行为命名 + proptest 不变量。

use pks_db::protocol::{FilterOp, UpdateOperation, parse_filter, parse_update_operation};
use proptest::prelude::*;
use serde_json::json;

// ===========================================================================
// 简单等值（标量走 match_object_operator 默认分支 → Eq）
// ===========================================================================

/// 数值等值 → Eq
#[test]
fn parse_filter_scalar_number_yields_eq() {
    let op = parse_filter("age", &json!(18));
    match op {
        FilterOp::Eq(v) => assert_eq!(v, json!(18)),
        _ => panic!("期望 Eq, 得 {:?}", op),
    }
}

/// 字符串等值 → Eq
#[test]
fn parse_filter_scalar_string_yields_eq() {
    let op = parse_filter("name", &json!("john"));
    match op {
        FilterOp::Eq(ref v) => assert_eq!(v.as_str().unwrap(), "john"),
        _ => panic!("期望 Eq"),
    }
}

/// 布尔等值 → Eq
#[test]
fn parse_filter_scalar_bool_yields_eq() {
    let op = parse_filter("active", &json!(true));
    match op {
        FilterOp::Eq(ref v) => assert!(v.as_bool().unwrap()),
        _ => panic!("期望 Eq"),
    }
}

/// null 等值 → Eq
#[test]
fn parse_filter_scalar_null_yields_eq() {
    let op = parse_filter("field", &json!(null));
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null()),
        _ => panic!("期望 Eq"),
    }
}

/// 数组等值 → Eq
#[test]
fn parse_filter_scalar_array_yields_eq() {
    let op = parse_filter("tags", &json!([1, 2, 3]));
    match op {
        FilterOp::Eq(ref v) => assert_eq!(*v, json!([1, 2, 3])),
        _ => panic!("期望 Eq"),
    }
}

// ════════════════════════════════════════════════════════════════
// 数值比较算子（$gt / $gte / $lt / $lte）
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_gt() {
    let op = parse_filter("age", &json!({"$gt": 18}));
    match op {
        FilterOp::Gt(v) => assert!((v - 18.0).abs() < f64::EPSILON),
        _ => panic!("期望 Gt, 得 {:?}", op),
    }
}

#[test]
fn parse_filter_gte() {
    let op = parse_filter("age", &json!({"$gte": 18}));
    match op {
        FilterOp::Gte(v) => assert!((v - 18.0).abs() < f64::EPSILON),
        _ => panic!("期望 Gte"),
    }
}

#[test]
fn parse_filter_lt() {
    let op = parse_filter("age", &json!({"$lt": 65}));
    match op {
        FilterOp::Lt(v) => assert!((v - 65.0).abs() < f64::EPSILON),
        _ => panic!("期望 Lt"),
    }
}

#[test]
fn parse_filter_lte() {
    let op = parse_filter("age", &json!({"$lte": 65}));
    match op {
        FilterOp::Lte(v) => assert!((v - 65.0).abs() < f64::EPSILON),
        _ => panic!("期望 Lte"),
    }
}

/// $gt 值为非数字（字符串）→ 降级为 Eq(Null)
#[test]
fn parse_filter_gt_non_numeric_degrades_to_null() {
    let op = parse_filter("age", &json!({"$gt": "abc"}));
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null(), "非数字 $gt 应降级为 Eq(Null)"),
        _ => panic!("期望 Eq(Null)"),
    }
}

/// $gte 值为非数字 → 降级为 Eq(Null)
#[test]
fn parse_filter_gte_non_numeric_degrades_to_null() {
    let op = parse_filter("age", &json!({"$gte": true}));
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null()),
        _ => panic!("期望 Eq(Null)"),
    }
}

/// 数值算子支持负数（Gt(-100)）
#[test]
fn parse_filter_gt_negative_number() {
    let op = parse_filter("temp", &json!({"$gt": -50.5}));
    match op {
        FilterOp::Gt(v) => assert!((v + 50.5).abs() < f64::EPSILON),
        _ => panic!("期望 Gt(-50.5)"),
    }
}

/// 数值算子支持零
#[test]
fn parse_filter_lt_zero() {
    let op = parse_filter("val", &json!({"$lt": 0.0}));
    match op {
        FilterOp::Lt(v) => assert!((v - 0.0).abs() < f64::EPSILON),
        _ => panic!("期望 Lt(0)"),
    }
}

// ════════════════════════════════════════════════════════════════
// $between 算子
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_between_valid() {
    let op = parse_filter("age", &json!({"$between": [18, 65]}));
    match op {
        FilterOp::Between(lo, hi) => {
            assert!((lo - 18.0).abs() < f64::EPSILON);
            assert!((hi - 65.0).abs() < f64::EPSILON);
        }
        _ => panic!("期望 Between(18,65)"),
    }
}

/// $between 不是数组 → 回退到 Eq(Object)
#[test]
fn parse_filter_between_not_array_falls_back_to_eq_object() {
    let op = parse_filter("age", &json!({"$between": "invalid"}));
    match op {
        FilterOp::Eq(ref v) => {
            assert!(v.is_object(), "无匹配算子应回退到 Eq(Object)");
        }
        _ => panic!("期望 Eq"),
    }
}

/// $between 元素不足（单元素）→ 降级为 Eq(Null)
#[test]
fn parse_filter_between_single_element_degrades() {
    let op = parse_filter("age", &json!({"$between": [18]}));
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null(), "单元素 $between 降级为 Eq(Null)"),
        _ => panic!("期望 Eq(Null)"),
    }
}

/// $between 含非数字 → 降级为 Eq(Null)
#[test]
fn parse_filter_between_non_numeric_element_degrades() {
    let op = parse_filter("age", &json!({"$between": ["a", "b"]}));
    match op {
        FilterOp::Eq(ref v) => assert!(v.is_null()),
        _ => panic!("期望 Eq(Null)"),
    }
}

// ════════════════════════════════════════════════════════════════
// $ne / $in / $nin
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_ne() {
    let op = parse_filter("name", &json!({"$ne": "john"}));
    match op {
        FilterOp::Ne(ref v) => assert_eq!(v.as_str().unwrap(), "john"),
        _ => panic!("期望 Ne"),
    }
}

#[test]
fn parse_filter_in() {
    let op = parse_filter("status", &json!({"$in": [1, 2, 3]}));
    match op {
        FilterOp::In(ref v) => assert_eq!(v.len(), 3),
        _ => panic!("期望 In"),
    }
}

#[test]
fn parse_filter_in_empty_array() {
    let op = parse_filter("status", &json!({"$in": []}));
    match op {
        FilterOp::In(ref v) => assert!(v.is_empty()),
        _ => panic!("期望空 In"),
    }
}

#[test]
fn parse_filter_nin() {
    let op = parse_filter("status", &json!({"$nin": [4, 5]}));
    match op {
        FilterOp::Nin(ref v) => assert_eq!(v.len(), 2),
        _ => panic!("期望 Nin"),
    }
}

// ════════════════════════════════════════════════════════════════
// $like / $not_like / $regex / $contains
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_like() {
    let op = parse_filter("name", &json!({"$like": "%john%"}));
    match op {
        FilterOp::Like(ref s) => assert_eq!(s, "%john%"),
        _ => panic!("期望 Like"),
    }
}

#[test]
fn parse_filter_not_like() {
    let op = parse_filter("name", &json!({"$not_like": "%spam%"}));
    match op {
        FilterOp::NotLike(ref s) => assert_eq!(s, "%spam%"),
        _ => panic!("期望 NotLike"),
    }
}

#[test]
fn parse_filter_regex() {
    let op = parse_filter("email", &json!({"$regex": "^[a-z]+@.*"}));
    match op {
        FilterOp::Regex(ref s) => assert_eq!(s, "^[a-z]+@.*"),
        _ => panic!("期望 Regex"),
    }
}

#[test]
fn parse_filter_contains() {
    let op = parse_filter("desc", &json!({"$contains": "hello"}));
    match op {
        FilterOp::Contains(ref s) => assert_eq!(s, "hello"),
        _ => panic!("期望 Contains"),
    }
}

// ════════════════════════════════════════════════════════════════
// $is_null / $exists
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_is_null_true() {
    let op = parse_filter("deleted", &json!({"$is_null": true}));
    match op {
        FilterOp::IsNull(true) => {} // ok
        _ => panic!("期望 IsNull(true)"),
    }
}

#[test]
fn parse_filter_is_null_false() {
    let op = parse_filter("deleted", &json!({"$is_null": false}));
    match op {
        FilterOp::IsNull(false) => {} // ok
        _ => panic!("期望 IsNull(false)"),
    }
}

#[test]
fn parse_filter_exists_true() {
    let op = parse_filter("field", &json!({"$exists": true}));
    match op {
        FilterOp::Exists(true) => {} // ok
        _ => panic!("期望 Exists(true)"),
    }
}

#[test]
fn parse_filter_exists_false() {
    let op = parse_filter("field", &json!({"$exists": false}));
    match op {
        FilterOp::Exists(false) => {} // ok
        _ => panic!("期望 Exists(false)"),
    }
}

// ════════════════════════════════════════════════════════════════
// $type / $all / $size
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_type_string() {
    let op = parse_filter("age", &json!({"$type": "number"}));
    match op {
        FilterOp::Type(ref s) => assert_eq!(s, "number"),
        _ => panic!("期望 Type"),
    }
}

#[test]
fn parse_filter_all() {
    let op = parse_filter("tags", &json!({"$all": ["a", "b"]}));
    match op {
        FilterOp::All(ref v) => assert_eq!(v.len(), 2),
        _ => panic!("期望 All"),
    }
}

#[test]
fn parse_filter_size() {
    let op = parse_filter("tags", &json!({"$size": 3}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 3),
        _ => panic!("期望 Size(3)"),
    }
}

// ════════════════════════════════════════════════════════════════
// 逻辑算子（$or / $and / $nor 数组格式）
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_or_array_format() {
    let op = parse_filter(
        "$or",
        &json!([
            {"age": {"$gt": 65}},
            {"name": "admin"}
        ]),
    );
    match op {
        FilterOp::Or(ref groups) => {
            assert_eq!(groups.len(), 2, "$or 应有 2 组条件");
        }
        _ => panic!("期望 Or"),
    }
}

#[test]
fn parse_filter_and_array_format() {
    let op = parse_filter(
        "$and",
        &json!([
            {"age": {"$gt": 18}},
            {"age": {"$lt": 65}}
        ]),
    );
    match op {
        FilterOp::And(ref groups) => assert_eq!(groups.len(), 2),
        _ => panic!("期望 And"),
    }
}

#[test]
fn parse_filter_nor_array_format() {
    let op = parse_filter(
        "$nor",
        &json!([
            {"status": "deleted"},
            {"status": "expired"}
        ]),
    );
    match op {
        FilterOp::Nor(ref groups) => assert_eq!(groups.len(), 2),
        _ => panic!("期望 Nor"),
    }
}

/// $or 传入空数组
#[test]
fn parse_filter_or_empty_array() {
    let op = parse_filter("$or", &json!([]));
    match op {
        FilterOp::Or(ref groups) => assert!(groups.is_empty()),
        _ => panic!("期望空 Or"),
    }
}

// ════════════════════════════════════════════════════════════════
// 逻辑算子 Object 格式（$or/$and 内嵌 Object → 兼容路径）
// ════════════════════════════════════════════════════════════════

/// Object 内嵌同名 $or 键取值再解析
#[test]
fn parse_filter_or_object_format() {
    let op = parse_filter("$or", &json!({"$or": [{"age": 18}, {"age": 65}]}));
    match op {
        FilterOp::Or(ref groups) => assert_eq!(groups.len(), 2),
        _ => panic!("期望 Or"),
    }
}

/// $not Object 格式
#[test]
fn parse_filter_not_object_format() {
    let op = parse_filter("$not", &json!({"$not": {"name": "admin"}}));
    match op {
        FilterOp::Not(ref conditions) => {
            assert_eq!(conditions.len(), 1, "$not 应含 1 个 (k,v) 对");
            assert_eq!(conditions[0].0, "name");
        }
        _ => panic!("期望 Not"),
    }
}

/// $not Object 内多条条件
#[test]
fn parse_filter_not_multiple_conditions() {
    let op = parse_filter(
        "$not",
        &json!({"$not": {"age": {"$gt": 65}, "status": "active"}}),
    );
    match op {
        FilterOp::Not(ref conditions) => assert_eq!(conditions.len(), 2),
        _ => panic!("期望 Not（多条件）"),
    }
}

// ════════════════════════════════════════════════════════════════
// 深度嵌套上限（MAX_FILTER_DEPTH = 32）
// ════════════════════════════════════════════════════════════════

/// 深度 33 层不应栈溢出；外层正常构建，超深叶子降级为 Eq(Null)
#[test]
fn parse_filter_excessive_depth_no_stack_overflow() {
    let mut v = json!("leaf");
    for _ in 0..33 {
        v = json!({"$not": {"$not": v}});
    }
    // 不应 panic；深度保护（check_filter_limits）逐条件降级，非全局
    let op = parse_filter("$not", &v);
    // 顶层不是 Eq(Null)，而是正常嵌套的 Not 结构
    assert!(
        !matches!(op, FilterOp::Eq(ref v) if v.is_null()),
        "顶层不应为 Eq(Null)；降级是逐叶子的"
    );
}

/// 合法深度 31（<32）正常解析
#[test]
fn parse_filter_valid_depth_31_parses_normally() {
    let mut v = json!({"a": 1});
    for _ in 0..15 {
        v = json!({"$not": {"$not": v}});
    }
    // 总共约 31 层 $not
    let op = parse_filter("$not", &v);
    assert!(!matches!(op, FilterOp::Eq(_)), "深度 31 不应触发降级");
}

// ════════════════════════════════════════════════════════════════
// 总条件数上限（MAX_TOTAL_CONDITIONS = 10_000）
// ════════════════════════════════════════════════════════════════

/// 超过 10000 个条件 → 外层仍是 Or，但超限叶子降级为 Eq(Null)
#[test]
fn parse_filter_excessive_conditions_returns_or_with_degraded_leaves() {
    let mut items = Vec::with_capacity(10001);
    for i in 0..10001u32 {
        items.push(json!({format!("k{}", i): i}));
    }
    let v = json!({"$or": items});
    let op = parse_filter("$or", &v);
    match op {
        FilterOp::Or(ref groups) => {
            assert_eq!(groups.len(), 10001, "应保留所有分组");
            // 前 9999 个分组正常（1 个初始条件 + 9999 个子条件 = 10000，刚好不超）
            // 第 10000 个分组（索引 9999）起，子条件降级为 Eq(Null)
            let has_null_leaf = groups.iter().skip(9999).any(|g| {
                g.iter()
                    .any(|(_, op)| matches!(op, FilterOp::Eq(v) if v.is_null()))
            });
            assert!(has_null_leaf, "超限叶子应为 Eq(Null)");
        }
        _ => panic!("期望 Or"),
    }
}

/// 9999 个条件（含初始 = 10000，= MAX）不应触发降级
#[test]
fn parse_filter_at_max_conditions_not_degraded() {
    let mut items = Vec::with_capacity(9999);
    for i in 0..9999u32 {
        items.push(json!({format!("k{}", i): i}));
    }
    let v = json!({"$or": items});
    let op = parse_filter("$or", &v);
    match op {
        FilterOp::Or(ref groups) => {
            assert_eq!(groups.len(), 9999);
            // 所有子条件都应正常（无 Eq(Null)）
            let any_null = groups.iter().any(|g| {
                g.iter()
                    .any(|(_, op)| matches!(op, FilterOp::Eq(v) if v.is_null()))
            });
            assert!(!any_null, "9999 条件不应触发降级");
        }
        _ => panic!("期望 Or(9999)"),
    }
}

// ════════════════════════════════════════════════════════════════
// build_simple_op 类型不匹配 unwrap_or 降级路径
// ════════════════════════════════════════════════════════════════

/// $is_null 传非 bool → unwrap_or(true)
#[test]
fn parse_filter_is_null_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$is_null": 42}));
    match op {
        FilterOp::IsNull(true) => {}
        other => panic!("期望 IsNull(true)，实际 {:?}", other),
    }
}

/// $exists 传非 bool → unwrap_or(true)
#[test]
fn parse_filter_exists_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$exists": "yes"}));
    match op {
        FilterOp::Exists(true) => {}
        other => panic!("期望 Exists(true)，实际 {:?}", other),
    }
}

/// $like 传非字符串 → unwrap_or("")
#[test]
fn parse_filter_like_non_string_defaults_empty() {
    let op = parse_filter("f", &json!({"$like": 123}));
    match op {
        FilterOp::Like(ref s) => assert!(s.is_empty()),
        other => panic!("期望 Like(\"\")，实际 {:?}", other),
    }
}

/// $type 传非字符串 → unwrap_or("string")
#[test]
fn parse_filter_type_non_string_defaults_string() {
    let op = parse_filter("f", &json!({"$type": true}));
    match op {
        FilterOp::Type(ref s) => assert_eq!(s, "string"),
        other => panic!("期望 Type(\"string\")，实际 {:?}", other),
    }
}

/// $all 传非数组 → unwrap_or_default() ≡ []
#[test]
fn parse_filter_all_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$all": "not-an-array"}));
    match op {
        FilterOp::All(ref v) => assert!(v.is_empty()),
        other => panic!("期望 All([])，实际 {:?}", other),
    }
}

/// $in 传非数组 → unwrap_or_default() ≡ []
#[test]
fn parse_filter_in_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$in": 999}));
    match op {
        FilterOp::In(ref v) => assert!(v.is_empty()),
        other => panic!("期望 In([])，实际 {:?}", other),
    }
}

/// $size 传非数字 → unwrap_or(0)
#[test]
fn parse_filter_size_non_numeric_defaults_zero() {
    let op = parse_filter("f", &json!({"$size": "big"}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 0),
        other => panic!("期望 Size(0)，实际 {:?}", other),
    }
}

/// $nor Object 格式（从 Object 内取数组）
#[test]
fn parse_filter_nor_object_format() {
    let op = parse_filter(
        "$nor",
        &json!({"$nor": [{"status": "deleted"}, {"status": "expired"}]}),
    );
    match op {
        FilterOp::Nor(ref groups) => assert_eq!(groups.len(), 2),
        _ => panic!("期望 Nor(2) via Object"),
    }
}

// ════════════════════════════════════════════════════════════════
// 复合嵌套（逻辑算子 + 数值算子）
// ════════════════════════════════════════════════════════════════

#[test]
fn parse_filter_and_with_mixed_operators() {
    let v = json!([
        {"age": {"$gte": 18}},
        {"age": {"$lte": 65}},
        {"status": {"$in": ["active", "pending"]}}
    ]);
    let op = parse_filter("$and", &v);
    match op {
        FilterOp::And(ref groups) => assert_eq!(groups.len(), 3),
        _ => panic!("期望 And(3)"),
    }
}

/// $or 嵌套 $or（递归组合）
#[test]
fn parse_filter_or_nested_or() {
    let v = json!([
        {"age": {"$lt": 18}},
        {"$or": [{"status": "student"}, {"vip": true}]}
    ]);
    let op = parse_filter("$or", &v);
    match op {
        FilterOp::Or(ref groups) => {
            assert_eq!(groups.len(), 2);
            match &groups[1][0].1 {
                FilterOp::Or(_) => {} // 嵌套 $or 正确递归
                other => panic!("嵌套 $or 应递归为 Or, 实际 {:?}", other),
            }
        }
        _ => panic!("期望 Or"),
    }
}

// ════════════════════════════════════════════════════════════════
// parse_update_operation — 更新操作解析
// ════════════════════════════════════════════════════════════════

#[test]
fn update_operation_set() {
    let op = parse_update_operation(&json!({"$set": 100})).expect("应成功");
    match op {
        UpdateOperation::Set(ref v) => assert_eq!(*v, json!(100)),
        _ => panic!("期望 Set(100)"),
    }
}

#[test]
fn update_operation_set_string() {
    let op = parse_update_operation(&json!({"$set": "hello"})).expect("应成功");
    match op {
        UpdateOperation::Set(ref v) => assert_eq!(v.as_str().unwrap(), "hello"),
        _ => panic!("期望 Set"),
    }
}

#[test]
fn update_operation_unset() {
    let op = parse_update_operation(&json!({"$unset": null})).expect("应成功");
    match op {
        UpdateOperation::Unset => {}
        _ => panic!("期望 Unset"),
    }
}

#[test]
fn update_operation_add() {
    let op = parse_update_operation(&json!({"$add": 5})).expect("应成功");
    match op {
        UpdateOperation::Add(v) => assert!((v - 5.0).abs() < f64::EPSILON),
        _ => panic!("期望 Add(5)"),
    }
}

#[test]
fn update_operation_sub() {
    let op = parse_update_operation(&json!({"$sub": 3.5})).expect("应成功");
    match op {
        UpdateOperation::Sub(v) => assert!((v - 3.5).abs() < f64::EPSILON),
        _ => panic!("期望 Sub(3.5)"),
    }
}

#[test]
fn update_operation_mul() {
    let op = parse_update_operation(&json!({"$mul": 2})).expect("应成功");
    match op {
        UpdateOperation::Mul(v) => assert!((v - 2.0).abs() < f64::EPSILON),
        _ => panic!("期望 Mul"),
    }
}

#[test]
fn update_operation_div() {
    let op = parse_update_operation(&json!({"$div": 10})).expect("应成功");
    match op {
        UpdateOperation::Div(v) => assert!((v - 10.0).abs() < f64::EPSILON),
        _ => panic!("期望 Div"),
    }
}

#[test]
fn update_operation_inc() {
    let op = parse_update_operation(&json!({"$inc": true})).expect("应成功");
    match op {
        UpdateOperation::Inc => {}
        _ => panic!("期望 Inc"),
    }
}

#[test]
fn update_operation_dec() {
    let op = parse_update_operation(&json!({"$dec": null})).expect("应成功");
    match op {
        UpdateOperation::Dec => {}
        _ => panic!("期望 Dec"),
    }
}

/// 数值算子传非数字 → None
#[test]
fn update_operation_add_non_numeric_returns_none() {
    let op = parse_update_operation(&json!({"$add": "abc"}));
    assert!(op.is_none(), "$add 传字符串应返回 None");
}

#[test]
fn update_operation_sub_non_numeric_returns_none() {
    let op = parse_update_operation(&json!({"$sub": true}));
    assert!(op.is_none(), "$sub 传 bool 应返回 None");
}

#[test]
fn update_operation_mul_non_numeric_returns_none() {
    let op = parse_update_operation(&json!({"$mul": null}));
    assert!(op.is_none());
}

/// 非 Object 输入 → None
#[test]
fn update_operation_non_object_returns_none() {
    assert!(parse_update_operation(&json!(42)).is_none());
    assert!(parse_update_operation(&json!("str")).is_none());
    assert!(parse_update_operation(&json!([1, 2, 3])).is_none());
    assert!(parse_update_operation(&json!(null)).is_none());
}

/// 空 Object → None（无已知 key）
#[test]
fn update_operation_empty_object_returns_none() {
    assert!(parse_update_operation(&json!({})).is_none());
}

/// 无已知算子键 → None
#[test]
fn update_operation_unknown_key_returns_none() {
    assert!(parse_update_operation(&json!({"$foo": 1})).is_none());
}

/// 多键同时存在时，按 UPDATE_OP_KEYS 优先级取第一个
#[test]
fn update_operation_priority_first_match() {
    let op = parse_update_operation(&json!({"$set": 100, "$add": 5})).expect("应成功");
    match op {
        UpdateOperation::Set(ref v) => assert_eq!(*v, json!(100)),
        other => panic!("期望 Set(100)，实际 {:?}", other),
    }
}

/// $add 优先级 > $sub
#[test]
fn update_operation_add_before_sub() {
    let op = parse_update_operation(&json!({"$add": 3, "$sub": 2})).expect("应成功");
    match op {
        UpdateOperation::Add(v) => assert!((v - 3.0).abs() < f64::EPSILON),
        _ => panic!("期望 Add(3)"),
    }
}

/// 浮点数值正确传递
#[test]
fn update_operation_mul_float_precision() {
    let op = parse_update_operation(&json!({"$mul": 0.1})).expect("应成功");
    match op {
        UpdateOperation::Mul(v) => assert!((v - 0.1).abs() < 1e-15),
        _ => panic!("期望 Mul(0.1)"),
    }
}

// ════════════════════════════════════════════════════════════════
// proptest 不变量
// ════════════════════════════════════════════════════════════════

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// 不变量 A：任何标量 f64 → Eq
    #[test]
    fn prop_scalar_value_yields_eq(val: f64) {
        let v = json!(val);
        let op = parse_filter("key", &v);
        match op {
            FilterOp::Eq(ref eq_val) => {
                prop_assert!(eq_val.is_f64());
                prop_assert!((eq_val.as_f64().unwrap() - val).abs() < f64::EPSILON);
            }
            _ => prop_assert!(false, "标量值应生成 Eq"),
        }
    }

    /// 不变量 B：$gt/$gte/$lt/$lte 正常数值 → 对应 variant
    #[test]
    fn prop_numeric_op_constructs_correct_variant(val in -1e6f64..1e6) {
        let op = parse_filter("k", &json!({"$gt": val}));
        match op {
            FilterOp::Gt(v) => prop_assert!((v - val).abs() < 1e-6, "Gt 值不匹配"),
            _ => prop_assert!(false, "期望 Gt"),
        }
    }

    /// 不变量 C：parse_update_operation $set → Some(Set)
    #[test]
    fn prop_update_set_roundtrip(val: f64) {
        let op = parse_update_operation(&json!({"$set": val}));
        prop_assert!(op.is_some());
        match op.unwrap() {
            UpdateOperation::Set(v) => prop_assert!(v.is_f64()),
            _ => prop_assert!(false, "期望 Set"),
        }
    }

    /// 不变量 D：$between 两个数字 → Between(lo, hi)
    #[test]
    fn prop_between_valid(lo in -1e6f64..0.0, hi in 0.0f64..1e6) {
        let op = parse_filter("k", &json!({"$between": [lo, hi]}));
        match op {
            FilterOp::Between(l, h) => {
                prop_assert!((l - lo).abs() < 1e-6);
                prop_assert!((h - hi).abs() < 1e-6);
            }
            _ => prop_assert!(false, "期望 Between"),
        }
    }

    /// 不变量 E：$in 非空数组 → In 包含所有元素
    #[test]
    fn prop_in_preserves_all_elements(elements in prop::collection::vec(-100i64..100, 1..20)) {
        let arr: Vec<serde_json::Value> = elements.iter().map(|&x| json!(x)).collect();
        let expected_len = arr.len();
        let op = parse_filter("k", &json!({"$in": arr}));
        match op {
            FilterOp::In(ref items) => prop_assert_eq!(items.len(), expected_len),
            _ => prop_assert!(false, "期望 In"),
        }
    }

    /// 不变量 F：$all 非空数组 → All 包含所有元素
    #[test]
    fn prop_all_preserves_all_elements(values in prop::collection::vec("[a-z]{1,8}", 1..10)) {
        let arr: Vec<serde_json::Value> = values.iter().map(|s| json!(s)).collect();
        let expected_len = arr.len();
        let op = parse_filter("k", &json!({"$all": arr}));
        match op {
            FilterOp::All(ref items) => prop_assert_eq!(items.len(), expected_len),
            _ => prop_assert!(false, "期望 All"),
        }
    }
}

// ==================== 从 protocol_filter_cov_tests.rs 合并的测试 ====================

/// 断言解析结果恰好是 Eq(Value::Null)（降级标记），否则给出实际值。
fn assert_eq_null(op: &FilterOp) {
    match op {
        FilterOp::Eq(v) => assert_eq!(v, &Value::Null, "应降级为 Eq(Null)"),
        other => panic!("期望 Eq(Null)，实际得到 {:?}", other),
    }
}

/// 断言解析结果为 Eq 且内部值等于 expected。
fn assert_eq_value(op: &FilterOp, expected: &Value) {
    match op {
        FilterOp::Eq(v) => assert_eq!(v, expected, "Eq 内部值不符"),
        other => panic!("期望 Eq({:?})，实际 {:?}", expected, other),
    }
}

/// 构造 `depth` 层嵌套的 $and：`{"$and":[{"$and":[...{"leaf":1}...]}]}`。
fn nested_and(depth: usize) -> Value {
    let mut v = json!({"leaf": 1});
    for _ in 0..depth {
        v = json!({"$and": [v]});
    }
    v
}

/// 构造 `{"$and": [ {k0:0, k1:0, ... k(n-1):0} ]}` —— 单组 n 个等值条件。
fn wide_and(n: usize) -> Value {
    let mut m = Map::new();
    for i in 0..n {
        m.insert(format!("k{i}"), json!(i));
    }
    json!({ "$and": [Value::Object(m)] })
}

// ------------------------------------------------------------------------
// 1. 数值算子：精确值断言（补强现有模糊 matches! 测试）
// ------------------------------------------------------------------------

/// $gt 解析为 Gt，且保留精确浮点值（非模糊 _ 匹配）。
#[test]
fn parse_gt_preserves_exact_value() {
    // Arrange
    let v = json!({"$gt": 18}

/// $lte 解析为 Lte 并保留精确值（覆盖 line 213/214 调用点）。
#[test]
fn parse_lte_preserves_exact_value() {
    let op = parse_filter("age", &json!({"$lte": 60}

/// $gt 的值非数字时降级为 Eq(Null)，而非 Eq(整个对象)。
#[test]
fn parse_gt_non_numeric_degrades_to_eq_null() {
    // Arrange — 字符串不是合法数值
    let v = json!({"$gt": "not-a-number"}

/// $lt 的值是布尔时同样降级为 Eq(Null)（覆盖 line 211/214 调用点 + None 分支）。
#[test]
fn parse_lt_bool_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$lt": true}

/// $between 两个数字 → Between(lo, hi)，精确值。
#[test]
fn parse_between_two_numbers() {
    let op = parse_filter("age", &json!({"$between": [18, 65]}

/// $between 超过 2 个元素时降级为 Eq(Null)。
///
/// B25 修复后：`$between` 需要恰好两个数字参数，多余元素不再被静默忽略，
/// 而是降级为永不匹配的 Eq(Null)，避免静默错误。
#[test]
fn parse_between_takes_first_two_elements() {
    let op = parse_filter("age", &json!({"$between": [18, 65, 99]}

/// $between 仅 1 个元素 → hi=None → 降级 Eq(Null)。
#[test]
fn parse_between_single_element_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": [18]}

/// $between 元素非数字 → 降级 Eq(Null)。
#[test]
fn parse_between_non_numeric_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": ["a", "b"]}

/// $between 空数组 → 降级 Eq(Null)。
#[test]
fn parse_between_empty_array_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": []}

/// $ne 解析为 Ne，保留原值。
#[test]
fn parse_ne_preserves_value() {
    let op = parse_filter("status", &json!({"$ne": "del"}

/// $in 解析为 In，保留数组。
#[test]
fn parse_in_preserves_array() {
    let op = parse_filter("role", &json!({"$in": ["a", "b"]}

/// $contains 解析为 Contains（纯子串，非正则）。
#[test]
fn parse_contains_into_contains_variant() {
    let op = parse_filter("bio", &json!({"$contains": "rust"}

/// $type 解析为 Type。
#[test]
fn parse_type_into_type_variant() {
    let op = parse_filter("v", &json!({"$type": "number"}

/// $all 解析为 All，保留数组。
#[test]
fn parse_all_preserves_array() {
    let op = parse_filter("tags", &json!({"$all": [1, 2, 3]}

/// $size 解析为 Size，整数值。
#[test]
fn parse_size_into_size_variant() {
    let op = parse_filter("tags", &json!({"$size": 3}

/// $is_null 非布尔 → 默认 true。
#[test]
fn parse_is_null_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$is_null": "yes"}

/// $exists 非布尔 → 默认 true。
#[test]
fn parse_exists_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$exists": 1}

/// $like 非字符串 → 默认空串。
#[test]
fn parse_like_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$like": 123}

/// $not_like 非字符串 → 默认空串。
#[test]
fn parse_not_like_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$not_like": true}

/// $regex 非字符串 → 默认空串。
#[test]
fn parse_regex_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$regex": 5}

/// $contains 非字符串 → 默认空串。
#[test]
fn parse_contains_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$contains": false}

/// $type 非字符串 → 默认 "string"。
#[test]
fn parse_type_non_str_defaults_string() {
    let op = parse_filter("f", &json!({"$type": 9}

/// $in 非数组 → 默认空数组。
#[test]
fn parse_in_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$in": "x"}

/// $nin 非数组 → 默认空数组。
#[test]
fn parse_nin_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$nin": 1}

/// $all 非数组 → 默认空数组。
#[test]
fn parse_all_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$all": "x"}

/// $size 非无符号整数 → 默认 0。
#[test]
fn parse_size_non_u64_defaults_zero() {
    let op = parse_filter("f", &json!({"$size": "x"}

/// $size 浮点数 → as_u64 失败 → 默认 0。
#[test]
fn parse_size_float_defaults_zero() {
    let op = parse_filter("f", &json!({"$size": 3.5}

/// $nor 顶层数组 → Nor（覆盖 parse_logical_array_op 的 "$nor" 分支）。
#[test]
fn parse_nor_array_into_nor_variant() {
    let v = json!([{"a": 1}

/// Object 形式 $or：value={"$or":[...]} → Or（覆盖 parse_logical_object_op "$or"）。
#[test]
fn parse_or_object_form_into_or_variant() {
    let v = json!({"$or": [{"a": 1}

/// Object 形式 $and：value={"$and":[...]} → And（覆盖 parse_logical_object_op "$and"）。
#[test]
fn parse_and_object_form_into_and_variant() {
    let v = json!({"$and": [{"a": 1}

/// Object 形式 $not：value={"$not":{...}} → Not（覆盖 parse_logical_object_op "$not"）。
#[test]
fn parse_not_object_form_into_not_variant() {
    let v = json!({"$not": {"a": 1, "b": 2}

/// Object 内嵌 $nor 数组（非逻辑键）→ match_object_operator 的 $nor 分支。
#[test]
fn parse_object_nor_into_nor_variant() {
    // key 不是 $or/$and/$not，但对象内含 "$nor" 数组
    let v = json!({"$nor": [{"a": 1}

/// 对象仅含未知算子键 → 整体作为 Eq(对象)（match_object_operator 兜底）。
#[test]
fn parse_unknown_operator_key_falls_back_to_eq_object() {
    let v = json!({"$unknown_op": 1, "x": 2}

/// 非逻辑键 + 数组值 → Eq(数组)（parse_logical_array_op 返回 None + 末尾 Eq 回退）。
#[test]
fn parse_non_logical_key_with_array_falls_back_to_eq_array() {
    let v = json!(["a", "b", "c"]);
    let op = parse_filter("tags", &v);
    assert_eq_value(&op, &v);
}

/// 40 层嵌套 $and：被深度上限（32）安全截断，不爆栈，顶层仍是 And。
#[test]
fn parse_deeply_nested_filter_does_not_overflow() {
    // Arrange — 远超 MAX_FILTER_DEPTH(32) 的嵌套
    let v = nested_and(40);
    // Act
    let op = parse_filter("$and", &v);
    // Assert — 顶层正常解析为 And，且全程无栈溢出
    match op {
        FilterOp::And(groups) => assert_eq!(groups.len(), 1, "顶层应为单组 And"),
        other => panic!("期望 And(_)，实际 {:?}

/// 10050 个条件的 $and：超过 MAX_TOTAL_CONDITIONS(10000) 上限，但结构完整、不死循环。
/// 超限条件被降级为 Eq(Null)，但不会被丢弃（条件数仍为 10050）。
#[test]
fn parse_oversized_filter_respects_condition_cap() {
    // Arrange — 单组 10050 个等值条件
    let v = wide_and(10050);
    // Act
    let op = parse_filter("$and", &v);
    // Assert — 解析完成、无 panic，且全部 10050 个条件都被保留
    match op {
        FilterOp::And(groups) => {
            assert_eq!(groups.len(), 1, "应为单组");
            assert_eq!(
                groups[0].len(),
                10050,
                "条件上限不应丢弃条件，仅降级超限条件的值"
            );
        }

/// $sub 解析为 Sub（覆盖 build_update_op 的 $sub 分支）。
#[test]
fn update_sub_into_sub_variant() {
    let op = parse_update_operation(&json!({"$sub": 5.0}

/// $div 解析为 Div（覆盖 build_update_op 的 $div 分支）。
#[test]
fn update_div_into_div_variant() {
    let op = parse_update_operation(&json!({"$div": 2.0}

/// $dec 解析为 Dec（覆盖 build_update_op 的 $dec 分支）。
#[test]
fn update_dec_into_dec_variant() {
    let op = parse_update_operation(&json!({"$dec": true}

/// $add 值非数字 → None（as_f64()? 失败）。
#[test]
fn update_add_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$add": "x"}

/// $sub 值非数字 → None。
#[test]
fn update_sub_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$sub": "x"}

/// $mul 值非数字 → None。
#[test]
fn update_mul_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$mul": false}

/// $div 值非数字 → None。
#[test]
fn update_div_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$div": null}

/// 对象仅含未知键 → None（无已知更新算子）。
#[test]
fn update_unknown_key_returns_none() {
    assert!(parse_update_operation(&json!({"$unknown": 1}

/// 数值型更新算子的优先级：第一个匹配键胜出（UPDATE_OP_KEYS 顺序）。
#[test]
fn update_first_known_key_wins_by_priority() {
    // $set 排在 $inc 之前，应优先返回 Set
    let op = parse_update_operation(&json!({"$set": "v", "$inc": 1}

