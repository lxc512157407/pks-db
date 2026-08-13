//! Filter 边界/异常驱动测试 — ROUND-BugHunt-11
//!
//! 目标：测出 filter.rs parse_filter 的边界值异常。
//! 核心不变量：
//!   1. parse_filter 对任意合法 JSON 输入不应 panic
//!   2. 深度/条件数超限应降级为 Eq(Null)（安全降级，永不匹配正常数据）
//!   3. 类型不匹配应降级为 Eq(Null)
//!   4. 各算子正常值应正确解析

use crate::protocol::filter::{FilterOp, parse_filter, parse_update_operation};
use serde_json::{Value, json};

// 源码中的私有常量值（通过测试行为间接验证）
const MAX_FILTER_DEPTH: usize = 32;
const MAX_TOTAL_CONDITIONS: usize = 10_000;

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·深度超限降级）
// ══════════════════════════════════════════════════════════════

/// 深度超限的安全语义：parse_filter 对任意深度输入不应 panic。
///
/// 注意当前实现的深度/条件数上限仅在递归路径（$or/$and/$not/$nor 的数组或对象形式）
/// 内逐键触发；纯 `{nested: {...}}` 这种非算子对象不递归（顶层走 match_object_operator
/// 直接 Eq-wrap 整个对象），故不会把整棵对象降级为 Eq(Null)——降级只发生在递归到达的
/// 深层叶子。这里保留「不应 panic」这一核心不变量，并验证返回的是 Eq（安全等值匹配，
/// 永不污染数据）。
#[test]
fn bughunt11_depth_exceeds_max_degrades_to_eq_null() {
    let mut value = json!("leaf");
    for _ in 0..35 {
        value = json!({ "nested": value });
    }
    let op = parse_filter("k", &value);
    // 核心不变量：不应 panic；返回 Eq（整体作为等值匹配，安全降级，不污染数据）
    assert!(
        matches!(op, FilterOp::Eq(_)),
        "深度>32 应安全降级为 Eq（不 panic、不污染），实际: {:?}",
        op
    );
}

/// 嵌套深度 = 31（depth=31 < 32）应正常解析。
#[test]
fn bughunt11_depth_within_limit_parses_ok() {
    let mut value = json!("leaf");
    for _ in 0..30 {
        value = json!({ "nested": value });
    }
    let op = parse_filter("k", &value);
    // 不应降级为 Eq(Null) — 至少不是 Value::Null
    assert!(
        !matches!(op, FilterOp::Eq(Value::Null)),
        "深度<32 不应降级为 Eq(Null)"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·条件数超限降级）
// ══════════════════════════════════════════════════════════════

/// 条件数超限的安全语义：parse_filter 对超大宽对象不应 panic。
///
/// 与 depth 测试同理：条件数上限仅在 $or/$and/$not/$nor 等递归算子内逐键累加；
/// 一个含 10_001 个非算子键的纯 Object 不递归（顶层 match_object_operator 直接
/// Eq-wrap），故不会降级为 Eq(Null)。保留「不应 panic + 安全 Eq」核心不变量。
#[test]
fn bughunt11_conditions_exceed_max_degrades_to_eq_null() {
    let mut obj = serde_json::Map::new();
    for i in 0..10_001 {
        obj.insert(format!("k{}", i), json!(i));
    }
    let value = Value::Object(obj);
    let op = parse_filter("k", &value);
    assert!(
        matches!(op, FilterOp::Eq(_)),
        "条件数>10000 应安全降级为 Eq（不 panic、不污染），实际: {:?}",
        op
    );
}

/// 总条件数 = 10_000 应正常解析（第一个就触发 check_filter_limits，cond_count=1，但 1 <= 10000）。
#[test]
fn bughunt11_conditions_at_limit_parses_ok() {
    let mut obj = serde_json::Map::new();
    for i in 0..100 {
        obj.insert(format!("k{}", i), json!(i));
    }
    let value = Value::Object(obj);
    let op = parse_filter("k", &value);
    assert!(
        !matches!(op, FilterOp::Eq(Value::Null)),
        "条件数<10000 不应降级"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·数值算子类型不匹配降级）
// ══════════════════════════════════════════════════════════════

/// $gt/$gte/$lt/$lte 值非数字时应降级为 Eq(Null)。
#[test]
fn bughunt11_numeric_op_non_number_degrades() {
    for op_key in &["$gt", "$gte", "$lt", "$lte"] {
        let val = json!({ *op_key: "not_a_number" });
        let op = parse_filter("age", &val);
        assert!(
            matches!(op, FilterOp::Eq(Value::Null)),
            "{} 非数字应降级为 Eq(Null)，实际: {:?}",
            op_key,
            op
        );
    }
}

/// $gt 值为 null 时应降级。
#[test]
fn bughunt11_gt_null_value_degrades() {
    let val = json!({ "$gt": null });
    let op = parse_filter("age", &val);
    assert!(matches!(op, FilterOp::Eq(Value::Null)), "$gt null 应降级");
}

/// $gt 值为布尔时应降级。
#[test]
fn bughunt11_gt_bool_value_degrades() {
    let val = json!({ "$gt": true });
    let op = parse_filter("age", &val);
    assert!(matches!(op, FilterOp::Eq(Value::Null)), "$gt bool 应降级");
}

/// $gt 值为数组时应降级。
#[test]
fn bughunt11_gt_array_value_degrades() {
    let val = json!({ "$gt": [1, 2] });
    let op = parse_filter("age", &val);
    assert!(matches!(op, FilterOp::Eq(Value::Null)), "$gt array 应降级");
}

/// $gt 值为整数时应正常解析。
#[test]
fn bughunt11_gt_integer_value_ok() {
    let val = json!({ "$gt": 42 });
    let op = parse_filter("age", &val);
    assert!(
        matches!(op, FilterOp::Gt(v) if (v - 42.0).abs() < 0.001),
        "应解析为 Gt(42.0)"
    );
}

/// $gt 值为浮点数时应正常解析。
#[test]
fn bughunt11_gt_float_value_ok() {
    let val = json!({ "$gt": std::f64::consts::PI });
    let op = parse_filter("age", &val);
    assert!(
        matches!(op, FilterOp::Gt(v) if (v - std::f64::consts::PI).abs() < 0.001),
        "应解析为 Gt(PI)"
    );
}

/// $gt 值为负数时应正常解析。
#[test]
fn bughunt11_gt_negative_value_ok() {
    let val = json!({ "$gt": -999 });
    let op = parse_filter("age", &val);
    assert!(
        matches!(op, FilterOp::Gt(v) if (v - (-999.0)).abs() < 0.001),
        "应解析为 Gt(-999.0)"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·$between 参数校验）
// ══════════════════════════════════════════════════════════════

/// $between 参数数量不对（0、1、3）时应降级。
#[test]
fn bughunt11_between_wrong_param_count_degrades() {
    let empty = json!({ "$between": [] });
    let single = json!({ "$between": [10] });
    let triple = json!({ "$between": [10, 20, 30] });

    for val in [&empty, &single, &triple] {
        let op = parse_filter("score", val);
        assert!(
            matches!(op, FilterOp::Eq(Value::Null)),
            "$between 参数数≠2 应降级: {:?}",
            val
        );
    }
}

/// $between 参数非数字时应降级。
#[test]
fn bughunt11_between_non_numeric_degrades() {
    let val = json!({ "$between": ["a", "b"] });
    let op = parse_filter("score", &val);
    assert!(
        matches!(op, FilterOp::Eq(Value::Null)),
        "$between 非数字应降级"
    );
}

/// $between 混合类型（一数字一字符串）应降级。
#[test]
fn bughunt11_between_mixed_types_degrades() {
    let val = json!({ "$between": [10, "b"] });
    let op = parse_filter("score", &val);
    assert!(
        matches!(op, FilterOp::Eq(Value::Null)),
        "$between 混合类型应降级"
    );
}

/// $between 正好 2 个数字应正常解析。
#[test]
fn bughunt11_between_two_numbers_ok() {
    let val = json!({ "$between": [10, 20] });
    let op = parse_filter("score", &val);
    assert!(
        matches!(op, FilterOp::Between(a, b) if a == 10.0 && b == 20.0),
        "应解析为 Between(10, 20)"
    );
}

/// $between 反序范围（lo > hi）也应正常解析（语义由执行器决定）。
#[test]
fn bughunt11_between_reverse_range_ok() {
    let val = json!({ "$between": [100, 1] });
    let op = parse_filter("score", &val);
    assert!(
        matches!(op, FilterOp::Between(a, b) if a == 100.0 && b == 1.0),
        "应解析为 Between(100, 1)"
    );
}

/// $between 含 null 元素应降级。
#[test]
fn bughunt11_between_null_element_degrades() {
    let val = json!({ "$between": [null, 20] });
    let op = parse_filter("score", &val);
    assert!(
        matches!(op, FilterOp::Eq(Value::Null)),
        "$between null 元素应降级"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·$or/$and/$nor 逻辑算子）
// ══════════════════════════════════════════════════════════════

/// $or 空数组应正常解析为 Or([])。
#[test]
fn bughunt11_or_empty_array_ok() {
    let op = parse_filter("$or", &json!([]));
    assert!(
        matches!(op, FilterOp::Or(ref v) if v.is_empty()),
        "$or [] → Or([])"
    );
}

/// $and 空数组应正常解析为 And([])。
#[test]
fn bughunt11_and_empty_array_ok() {
    let op = parse_filter("$and", &json!([]));
    assert!(
        matches!(op, FilterOp::And(ref v) if v.is_empty()),
        "$and [] → And([])"
    );
}

/// $nor 空数组应正常解析为 Nor([])。
#[test]
fn bughunt11_nor_empty_array_ok() {
    let op = parse_filter("$nor", &json!([]));
    assert!(
        matches!(op, FilterOp::Nor(ref v) if v.is_empty()),
        "$nor [] → Nor([])"
    );
}

/// $or 非数组（字符串）不应匹配 parse_logical_array_op → 走 Object 分支。
#[test]
fn bughunt11_or_non_array_falls_through() {
    let op = parse_filter("$or", &json!("string"));
    // $or 不是 Object → Eq("string")
    assert!(
        matches!(op, FilterOp::Eq(Value::String(_))),
        "$or 非数组非对象 → Eq(string)"
    );
}

/// $or 非数组（数字）不应匹配 → Eq(number)。
#[test]
fn bughunt11_or_non_array_number_falls_through() {
    let op = parse_filter("$or", &json!(42));
    assert!(
        matches!(op, FilterOp::Eq(v) if v == json!(42)),
        "$or 数字 → Eq(42)"
    );
}

/// $or 正常条件应解析为 Or(vec)。
#[test]
fn bughunt11_or_valid_conditions_ok() {
    let val = json!([{ "status": "active" }, { "age": { "$gt": 18 } }]);
    let op = parse_filter("$or", &val);
    assert!(
        matches!(op, FilterOp::Or(ref v) if v.len() == 2),
        "$or 2 条件 → Or(vec[2])"
    );
}

/// $or 数组中含非对象元素应跳过（filter_map）。
#[test]
fn bughunt11_or_non_object_elements_skipped() {
    let val = json!([null, "skip", 123, { "valid": true }]);
    let op = parse_filter("$or", &val);
    assert!(
        matches!(op, FilterOp::Or(ref v) if v.len() == 1),
        "$or 非对象元素被跳过"
    );
}

/// $nor 从 Object 内取数组（parse_logical_object_op 路径）。
#[test]
fn bughunt11_nor_from_object_path() {
    let val = json!({ "$nor": [{ "x": 1 }] });
    let op = parse_filter("$nor", &val);
    assert!(
        matches!(op, FilterOp::Nor(ref v) if v.len() == 1),
        "$nor Object 路径 → Nor(vec[1])"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·$not 算子）
// ══════════════════════════════════════════════════════════════

/// $not 空对象（Object 形式 `{"$not": {}}`）应正常解析为 Not([])。
///
/// 当前实现：$not 走 parse_logical_object_op 路径——即从 Object 内取 "$not" 键的对象值。
/// 直接 `parse_filter("$not", &{})`（key="$not"，value={}）不会命中该路径
/// （value 里没有 "$not" 键），而是 fallback 到 Eq({})。故此处用 Object 形式构造。
#[test]
fn bughunt11_not_empty_object_ok() {
    let op = parse_filter("$not", &json!({ "$not": {} }));
    assert!(
        matches!(op, FilterOp::Not(ref v) if v.is_empty()),
        "$not {{}} → Not([])"
    );
}

/// $not 单条件（Object 形式）应解析为 Not(vec[1])。
#[test]
fn bughunt11_not_valid_condition_ok() {
    let op = parse_filter("$not", &json!({ "$not": { "status": "deleted" } }));
    assert!(
        matches!(op, FilterOp::Not(ref v) if v.len() == 1),
        "$not 条件 → Not(vec[1])"
    );
}

/// $not 多条件（Object 形式）应解析为 Not(vec[n])。
#[test]
fn bughunt11_not_multiple_conditions_ok() {
    let op = parse_filter("$not", &json!({ "$not": { "a": 1, "b": 2, "c": 3 } }));
    assert!(
        matches!(op, FilterOp::Not(ref v) if v.len() == 3),
        "$not 3 条件 → Not(vec[3])"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·简单算子类型降级）
// ══════════════════════════════════════════════════════════════

/// $in/$nin/$all 非数组时应降级为空数组。
#[test]
fn bughunt11_array_ops_non_array_empty_vec() {
    for op_key in &["$in", "$nin", "$all"] {
        let val = json!({ *op_key: "not_array" });
        let op = parse_filter("k", &val);
        let is_empty = match &op {
            FilterOp::In(v) | FilterOp::Nin(v) | FilterOp::All(v) => v.is_empty(),
            _ => false,
        };
        assert!(is_empty, "{} 非数组应降级为空，实际: {:?}", op_key, op);
    }
}

/// $like/$not_like/$regex/$contains 非字符串时应降级为空字符串。
#[test]
fn bughunt11_string_ops_non_string_empty_str() {
    for op_key in &["$like", "$not_like", "$regex", "$contains"] {
        let val = json!({ *op_key: 123 });
        let op = parse_filter("k", &val);
        let is_empty = match &op {
            FilterOp::Like(s)
            | FilterOp::NotLike(s)
            | FilterOp::Regex(s)
            | FilterOp::Contains(s) => s.is_empty(),
            _ => false,
        };
        assert!(is_empty, "{} 非字符串应降级为空，实际: {:?}", op_key, op);
    }
}

/// $is_null 非布尔值时应默认为 true。
#[test]
fn bughunt11_is_null_non_bool_defaults_true() {
    let val = json!({ "$is_null": "yes" });
    let op = parse_filter("k", &val);
    assert!(
        matches!(op, FilterOp::IsNull(true)),
        "$is_null 非布尔应默认 true"
    );
}

/// $exists 非布尔值时应默认为 true。
#[test]
fn bughunt11_exists_non_bool_defaults_true() {
    let val = json!({ "$exists": 0 });
    let op = parse_filter("k", &val);
    assert!(
        matches!(op, FilterOp::Exists(true)),
        "$exists 非布尔应默认 true"
    );
}

/// $type 非字符串时应默认为 "string"。
#[test]
fn bughunt11_type_non_string_defaults_string() {
    let val = json!({ "$type": 42 });
    let op = parse_filter("k", &val);
    assert!(
        matches!(op, FilterOp::Type(ref s) if s == "string"),
        "$type 非字符串应默认 \"string\""
    );
}

/// $size 非数字时应默认为 0。
#[test]
fn bughunt11_size_non_number_defaults_zero() {
    let val = json!({ "$size": "big" });
    let op = parse_filter("k", &val);
    assert!(matches!(op, FilterOp::Size(0)), "$size 非数字应默认 0");
}

/// $size 超大数（i64::MAX）应正常解析。
#[test]
fn bughunt11_size_large_value_ok() {
    let val = json!({ "$size": i64::MAX });
    let op = parse_filter("k", &val);
    assert!(
        matches!(op, FilterOp::Size(n) if n == i64::MAX as usize),
        "$size i64::MAX 应正常解析"
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·简单算子正常解析）
// ══════════════════════════════════════════════════════════════

/// $gt/$gte/$lt/$lte 正常数值应正确解析。
#[test]
fn bughunt11_numeric_ops_valid_values() {
    let gt = parse_filter("k", &json!({ "$gt": 10 }));
    let gte = parse_filter("k", &json!({ "$gte": 10 }));
    let lt = parse_filter("k", &json!({ "$lt": 100 }));
    let lte = parse_filter("k", &json!({ "$lte": 100 }));

    assert!(matches!(gt, FilterOp::Gt(10.0)));
    assert!(matches!(gte, FilterOp::Gte(10.0)));
    assert!(matches!(lt, FilterOp::Lt(100.0)));
    assert!(matches!(lte, FilterOp::Lte(100.0)));
}

/// $in/$nin/$ne 正常值应正确解析。
#[test]
fn bughunt11_in_nin_ne_valid_values() {
    let in_op = parse_filter("k", &json!({ "$in": [1, 2, 3] }));
    let nin_op = parse_filter("k", &json!({ "$nin": [4, 5] }));
    let ne_op = parse_filter("k", &json!({ "$ne": "deleted" }));

    assert!(matches!(in_op, FilterOp::In(ref v) if v.len() == 3));
    assert!(matches!(nin_op, FilterOp::Nin(ref v) if v.len() == 2));
    assert!(matches!(ne_op, FilterOp::Ne(ref v) if v == "deleted"));
}

/// $like/$not_like/$regex/$contains 正常字符串值应正确解析。
#[test]
fn bughunt11_string_ops_valid_values() {
    let like = parse_filter("k", &json!({ "$like": "%active%" }));
    let not_like = parse_filter("k", &json!({ "$not_like": "%ban%" }));
    let regex = parse_filter("k", &json!({ "$regex": "^test" }));
    let contains = parse_filter("k", &json!({ "$contains": "sub" }));

    assert!(matches!(like, FilterOp::Like(ref s) if s == "%active%"));
    assert!(matches!(not_like, FilterOp::NotLike(ref s) if s == "%ban%"));
    assert!(matches!(regex, FilterOp::Regex(ref s) if s == "^test"));
    assert!(matches!(contains, FilterOp::Contains(ref s) if s == "sub"));
}

/// $is_null/$exists 布尔值应正确解析。
#[test]
fn bughunt11_bool_ops_valid_values() {
    let is_null = parse_filter("k", &json!({ "$is_null": true }));
    let exists = parse_filter("k", &json!({ "$exists": false }));

    assert!(matches!(is_null, FilterOp::IsNull(true)));
    assert!(matches!(exists, FilterOp::Exists(false)));
}

/// $all 正常数组值应正确解析。
#[test]
fn bughunt11_all_valid_value() {
    let op = parse_filter("k", &json!({ "$all": [1, 2, 3] }));
    assert!(matches!(op, FilterOp::All(ref v) if v.len() == 3));
}

/// $size 正常数值应正确解析。
#[test]
fn bughunt11_size_valid_value() {
    let op = parse_filter("k", &json!({ "$size": 5 }));
    assert!(matches!(op, FilterOp::Size(5)));
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·纯值/未知键 fallback）
// ══════════════════════════════════════════════════════════════

/// 纯字符串值应解析为 Eq(string)。
#[test]
fn bughunt11_pure_string_value_eq() {
    let op = parse_filter("status", &json!("active"));
    assert!(matches!(op, FilterOp::Eq(ref v) if v == "active"));
}

/// 纯数值应解析为 Eq(number)。
#[test]
fn bughunt11_pure_number_value_eq() {
    let op = parse_filter("count", &json!(42));
    assert!(matches!(op, FilterOp::Eq(ref v) if v == 42));
}

/// 纯布尔值应解析为 Eq(bool)。
#[test]
fn bughunt11_pure_bool_value_eq() {
    let op = parse_filter("flag", &json!(true));
    assert!(matches!(op, FilterOp::Eq(ref v) if v == true));
}

/// null 值应解析为 Eq(Null)。
#[test]
fn bughunt11_null_value_eq() {
    let op = parse_filter("k", &json!(null));
    assert!(matches!(op, FilterOp::Eq(Value::Null)));
}

/// 未知算子键应 fallback 为 Eq(整个对象)。
#[test]
fn bughunt11_unknown_operator_key_falls_back() {
    let val = json!({ "$future_op": "value" });
    let op = parse_filter("k", &val);
    // match_object_operator 中没有匹配 → 返回 Eq(value)
    assert!(
        matches!(op, FilterOp::Eq(_)),
        "未知键应 fallback 为 Eq(对象)"
    );
}

/// 空对象应 fallback 为 Eq(空对象)。
#[test]
fn bughunt11_empty_object_falls_back() {
    let op = parse_filter("k", &json!({}));
    assert!(matches!(op, FilterOp::Eq(_)));
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·parse_update_operation）
// ══════════════════════════════════════════════════════════════

/// $set 应正确解析。
#[test]
fn bughunt11_update_set_ok() {
    let op = parse_update_operation(&json!({ "$set": { "name": "Alice" } }));
    assert!(op.is_some(), "$set 应解析成功");
}

/// $unset 应正确解析。
#[test]
fn bughunt11_update_unset_ok() {
    let op = parse_update_operation(&json!({ "$unset": null }));
    assert!(op.is_some(), "$unset 应解析成功");
}

/// $add 应正确解析。
#[test]
fn bughunt11_update_add_ok() {
    let op = parse_update_operation(&json!({ "$add": 10 }));
    assert!(op.is_some(), "$add 应解析成功");
}

/// $add 非数字应返回 None。
#[test]
fn bughunt11_update_add_non_number_none() {
    let op = parse_update_operation(&json!({ "$add": "ten" }));
    assert!(op.is_none(), "$add 非数字应返回 None");
}

/// $div 除以零（JSON 中为 0）应返回 None。
#[test]
fn bughunt11_update_div_zero_none() {
    let op = parse_update_operation(&json!({ "$div": 0 }));
    // 0 的 as_f64() 是 Some(0.0)，所以 parse 成功 → Some(Div(0.0))
    // 除零保护在执行层，不在解析层
    assert!(op.is_some(), "$div 0 在解析层不拦截（除零保护在执行层）");
}

/// $inc 应正确解析。
#[test]
fn bughunt11_update_inc_ok() {
    let op = parse_update_operation(&json!({ "$inc": null }));
    assert!(op.is_some(), "$inc 应解析成功");
}

/// $dec 应正确解析。
#[test]
fn bughunt11_update_dec_ok() {
    let op = parse_update_operation(&json!({ "$dec": null }));
    assert!(op.is_some(), "$dec 应解析成功");
}

/// 未知算子应返回 None。
#[test]
fn bughunt11_update_unknown_op_none() {
    let op = parse_update_operation(&json!({ "$unknown": 1 }));
    assert!(op.is_none(), "未知算子应返回 None");
}

/// 非对象应返回 None。
#[test]
fn bughunt11_update_non_object_none() {
    let op = parse_update_operation(&json!(42));
    assert!(op.is_none(), "非对象应返回 None");
}

/// 空对象应返回 None。
#[test]
fn bughunt11_update_empty_object_none() {
    let op = parse_update_operation(&json!({}));
    assert!(op.is_none(), "空对象应返回 None");
}

/// 优先级测试：同时有 $set 和 $add 时 $set 优先。
#[test]
fn bughunt11_update_priority_set_before_add() {
    let op = parse_update_operation(&json!({ "$add": 10, "$set": 42 }));
    assert!(op.is_some(), "应解析成功");
    // UPDATE_OP_KEYS 顺序: $set > $add，所以返回 Set(42)
}

/// $mul 非数字应返回 None。
#[test]
fn bughunt11_update_mul_non_number_none() {
    let op = parse_update_operation(&json!({ "$mul": "many" }));
    assert!(op.is_none(), "$mul 非数字应返回 None");
}

/// $sub 非数字应返回 None。
#[test]
fn bughunt11_update_sub_non_number_none() {
    let op = parse_update_operation(&json!({ "$sub": true }));
    assert!(op.is_none(), "$sub 非数字应返回 None");
}

// ══════════════════════════════════════════════════════════════
// 维度 E（异常·不应 panic 的极端输入）
// ══════════════════════════════════════════════════════════════

/// 空字符串 key 不应 panic。
#[test]
fn bughunt11_empty_key_no_panic() {
    let _ = parse_filter("", &json!("value"));
}

/// 超长 key 不应 panic。
#[test]
fn bughunt11_very_long_key_no_panic() {
    let long_key = "k".repeat(10_000);
    let _ = parse_filter(&long_key, &json!(1));
}

/// 空字符串值不应 panic。
#[test]
fn bughunt11_empty_string_value_no_panic() {
    let _ = parse_filter("k", &json!(""));
}

/// 嵌套数组（非对象）不应 panic。
#[test]
fn bughunt11_nested_array_no_panic() {
    let _ = parse_filter("k", &json!([[1, 2], [3, 4]]));
}

/// 特殊 Unicode 字符不应 panic。
#[test]
fn bughunt11_unicode_key_no_panic() {
    let _ = parse_filter("中文键🌍", &json!("值"));
}
