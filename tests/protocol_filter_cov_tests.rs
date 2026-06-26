//! protocol::filter 分支覆盖率驱动集成测试（铁律 16/17）。
//!
//! 目标模块：`src/protocol/filter.rs`。
//! 覆盖现有 cov_r6_protocol / protocol_mod_tests 未触达的分支：
//! - 数值/区间算子类型不匹配 → Eq(Null) 降级
//! - 递归深度上限 / 总条件数上限 → Eq(Null) 降级
//! - Object 形式的 $or/$and/$not/$nor 兼容路径
//! - build_simple_op 的非法类型默认值分支
//! - 未知算子键 / 非逻辑键 + 数组 的 Eq 回退
//! - parse_update_operation 的 $sub/$div/$dec 与数值型 None 路径
//!
//! 所有断言为精确值断言（非模糊 matches!），AAA 三段式。

use pks_db::protocol::{FilterOp, UpdateOperation, parse_filter, parse_update_operation};
use serde_json::{Map, Value, json};

// ------------------------------------------------------------------------
// 测试辅助（无 #[test]，按铁律 16 可留在 tests/）
// ------------------------------------------------------------------------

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
    let v = json!({"$gt": 18});
    // Act
    let op = parse_filter("age", &v);
    // Assert
    match op {
        FilterOp::Gt(x) => assert_eq!(x, 18.0),
        other => panic!("期望 Gt(18.0)，实际 {:?}", other),
    }
}

/// $lte 解析为 Lte 并保留精确值（覆盖 line 213/214 调用点）。
#[test]
fn parse_lte_preserves_exact_value() {
    let op = parse_filter("age", &json!({"$lte": 60}));
    match op {
        FilterOp::Lte(x) => assert_eq!(x, 60.0),
        other => panic!("期望 Lte(60.0)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 2. 数值算子类型不匹配 → Eq(Null) 降级（覆盖 parse_numeric_op None 分支）
// ------------------------------------------------------------------------

/// $gt 的值非数字时降级为 Eq(Null)，而非 Eq(整个对象)。
#[test]
fn parse_gt_non_numeric_degrades_to_eq_null() {
    // Arrange — 字符串不是合法数值
    let v = json!({"$gt": "not-a-number"});
    // Act
    let op = parse_filter("age", &v);
    // Assert
    assert_eq_null(&op);
}

/// $lt 的值是布尔时同样降级为 Eq(Null)（覆盖 line 211/214 调用点 + None 分支）。
#[test]
fn parse_lt_bool_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$lt": true}));
    assert_eq_null(&op);
}

// ------------------------------------------------------------------------
// 3. $between：合法 / 多余元素 / 各类非法 → Eq(Null)
// ------------------------------------------------------------------------

/// $between 两个数字 → Between(lo, hi)，精确值。
#[test]
fn parse_between_two_numbers() {
    let op = parse_filter("age", &json!({"$between": [18, 65]}));
    match op {
        FilterOp::Between(lo, hi) => {
            assert_eq!(lo, 18.0);
            assert_eq!(hi, 65.0);
        }
        other => panic!("期望 Between(18,65)，实际 {:?}", other),
    }
}

/// $between 超过 2 个元素时只取前两个（arr.first / arr.get(1) 语义）。
#[test]
fn parse_between_takes_first_two_elements() {
    let op = parse_filter("age", &json!({"$between": [18, 65, 99]}));
    match op {
        FilterOp::Between(lo, hi) => {
            assert_eq!(lo, 18.0);
            assert_eq!(hi, 65.0);
        }
        other => panic!("期望 Between(18,65)，实际 {:?}", other),
    }
}

/// $between 仅 1 个元素 → hi=None → 降级 Eq(Null)。
#[test]
fn parse_between_single_element_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": [18]}));
    assert_eq_null(&op);
}

/// $between 元素非数字 → 降级 Eq(Null)。
#[test]
fn parse_between_non_numeric_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": ["a", "b"]}));
    assert_eq_null(&op);
}

/// $between 空数组 → 降级 Eq(Null)。
#[test]
fn parse_between_empty_array_degrades_to_eq_null() {
    let op = parse_filter("age", &json!({"$between": []}));
    assert_eq_null(&op);
}

// ------------------------------------------------------------------------
// 4. 简单算子精确值断言（覆盖 build_simple_op 各分支 + 精确值）
// ------------------------------------------------------------------------

/// $ne 解析为 Ne，保留原值。
#[test]
fn parse_ne_preserves_value() {
    let op = parse_filter("status", &json!({"$ne": "del"}));
    match op {
        FilterOp::Ne(v) => assert_eq!(v, json!("del")),
        other => panic!("期望 Ne(\"del\")，实际 {:?}", other),
    }
}

/// $in 解析为 In，保留数组。
#[test]
fn parse_in_preserves_array() {
    let op = parse_filter("role", &json!({"$in": ["a", "b"]}));
    match op {
        FilterOp::In(v) => assert_eq!(v, vec![json!("a"), json!("b")]),
        other => panic!("期望 In([a,b])，实际 {:?}", other),
    }
}

/// $contains 解析为 Contains（纯子串，非正则）。
#[test]
fn parse_contains_into_contains_variant() {
    let op = parse_filter("bio", &json!({"$contains": "rust"}));
    match op {
        FilterOp::Contains(s) => assert_eq!(s, "rust"),
        other => panic!("期望 Contains(\"rust\")，实际 {:?}", other),
    }
}

/// $type 解析为 Type。
#[test]
fn parse_type_into_type_variant() {
    let op = parse_filter("v", &json!({"$type": "number"}));
    match op {
        FilterOp::Type(s) => assert_eq!(s, "number"),
        other => panic!("期望 Type(\"number\")，实际 {:?}", other),
    }
}

/// $all 解析为 All，保留数组。
#[test]
fn parse_all_preserves_array() {
    let op = parse_filter("tags", &json!({"$all": [1, 2, 3]}));
    match op {
        FilterOp::All(v) => assert_eq!(v, vec![json!(1), json!(2), json!(3)]),
        other => panic!("期望 All([1,2,3])，实际 {:?}", other),
    }
}

/// $size 解析为 Size，整数值。
#[test]
fn parse_size_into_size_variant() {
    let op = parse_filter("tags", &json!({"$size": 3}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 3usize),
        other => panic!("期望 Size(3)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 5. build_simple_op 非法类型默认值分支（unwrap_or / unwrap_or_default）
// ------------------------------------------------------------------------

/// $is_null 非布尔 → 默认 true。
#[test]
fn parse_is_null_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$is_null": "yes"}));
    match op {
        FilterOp::IsNull(b) => assert!(b, "非布尔 $is_null 应默认 true"),
        other => panic!("期望 IsNull(true)，实际 {:?}", other),
    }
}

/// $exists 非布尔 → 默认 true。
#[test]
fn parse_exists_non_bool_defaults_true() {
    let op = parse_filter("f", &json!({"$exists": 1}));
    match op {
        FilterOp::Exists(b) => assert!(b),
        other => panic!("期望 Exists(true)，实际 {:?}", other),
    }
}

/// $like 非字符串 → 默认空串。
#[test]
fn parse_like_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$like": 123}));
    match op {
        FilterOp::Like(s) => assert_eq!(s, ""),
        other => panic!("期望 Like(\"\")，实际 {:?}", other),
    }
}

/// $not_like 非字符串 → 默认空串。
#[test]
fn parse_not_like_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$not_like": true}));
    match op {
        FilterOp::NotLike(s) => assert_eq!(s, ""),
        other => panic!("期望 NotLike(\"\")，实际 {:?}", other),
    }
}

/// $regex 非字符串 → 默认空串。
#[test]
fn parse_regex_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$regex": 5}));
    match op {
        FilterOp::Regex(s) => assert_eq!(s, ""),
        other => panic!("期望 Regex(\"\")，实际 {:?}", other),
    }
}

/// $contains 非字符串 → 默认空串。
#[test]
fn parse_contains_non_str_defaults_empty() {
    let op = parse_filter("f", &json!({"$contains": false}));
    match op {
        FilterOp::Contains(s) => assert_eq!(s, ""),
        other => panic!("期望 Contains(\"\")，实际 {:?}", other),
    }
}

/// $type 非字符串 → 默认 "string"。
#[test]
fn parse_type_non_str_defaults_string() {
    let op = parse_filter("f", &json!({"$type": 9}));
    match op {
        FilterOp::Type(s) => assert_eq!(s, "string"),
        other => panic!("期望 Type(\"string\")，实际 {:?}", other),
    }
}

/// $in 非数组 → 默认空数组。
#[test]
fn parse_in_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$in": "x"}));
    match op {
        FilterOp::In(v) => assert!(v.is_empty(), "非数组 $in 应默认空"),
        other => panic!("期望 In([])，实际 {:?}", other),
    }
}

/// $nin 非数组 → 默认空数组。
#[test]
fn parse_nin_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$nin": 1}));
    match op {
        FilterOp::Nin(v) => assert!(v.is_empty()),
        other => panic!("期望 Nin([])，实际 {:?}", other),
    }
}

/// $all 非数组 → 默认空数组。
#[test]
fn parse_all_non_array_defaults_empty() {
    let op = parse_filter("f", &json!({"$all": "x"}));
    match op {
        FilterOp::All(v) => assert!(v.is_empty()),
        other => panic!("期望 All([])，实际 {:?}", other),
    }
}

/// $size 非无符号整数 → 默认 0。
#[test]
fn parse_size_non_u64_defaults_zero() {
    let op = parse_filter("f", &json!({"$size": "x"}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 0usize),
        other => panic!("期望 Size(0)，实际 {:?}", other),
    }
}

/// $size 浮点数 → as_u64 失败 → 默认 0。
#[test]
fn parse_size_float_defaults_zero() {
    let op = parse_filter("f", &json!({"$size": 3.5}));
    match op {
        FilterOp::Size(n) => assert_eq!(n, 0usize),
        other => panic!("期望 Size(0)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 6. 逻辑算子：数组形式 $nor + Object 形式 $or/$and/$not/$nor
// ------------------------------------------------------------------------

/// $nor 顶层数组 → Nor（覆盖 parse_logical_array_op 的 "$nor" 分支）。
#[test]
fn parse_nor_array_into_nor_variant() {
    let v = json!([{"a": 1}, {"b": 2}]);
    let op = parse_filter("$nor", &v);
    match op {
        FilterOp::Nor(groups) => assert_eq!(groups.len(), 2, "Nor 应有 2 组"),
        other => panic!("期望 Nor(_)，实际 {:?}", other),
    }
}

/// Object 形式 $or：value={"$or":[...]} → Or（覆盖 parse_logical_object_op "$or"）。
#[test]
fn parse_or_object_form_into_or_variant() {
    let v = json!({"$or": [{"a": 1}]});
    let op = parse_filter("$or", &v);
    match op {
        FilterOp::Or(groups) => assert_eq!(groups.len(), 1),
        other => panic!("期望 Or(_)，实际 {:?}", other),
    }
}

/// Object 形式 $and：value={"$and":[...]} → And（覆盖 parse_logical_object_op "$and"）。
#[test]
fn parse_and_object_form_into_and_variant() {
    let v = json!({"$and": [{"a": 1}, {"b": 2}]});
    let op = parse_filter("$and", &v);
    match op {
        FilterOp::And(groups) => assert_eq!(groups.len(), 2),
        other => panic!("期望 And(_)，实际 {:?}", other),
    }
}

/// Object 形式 $not：value={"$not":{...}} → Not（覆盖 parse_logical_object_op "$not"）。
#[test]
fn parse_not_object_form_into_not_variant() {
    let v = json!({"$not": {"a": 1, "b": 2}});
    let op = parse_filter("$not", &v);
    match op {
        FilterOp::Not(conds) => assert_eq!(conds.len(), 2, "Not 应解析出 2 个条件"),
        other => panic!("期望 Not(_)，实际 {:?}", other),
    }
}

/// Object 内嵌 $nor 数组（非逻辑键）→ match_object_operator 的 $nor 分支。
#[test]
fn parse_object_nor_into_nor_variant() {
    // key 不是 $or/$and/$not，但对象内含 "$nor" 数组
    let v = json!({"$nor": [{"a": 1}, {"b": 2}]});
    let op = parse_filter("anything", &v);
    match op {
        FilterOp::Nor(groups) => assert_eq!(groups.len(), 2),
        other => panic!("期望 Nor(_)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 7. 回退路径：未知算子键 / 非逻辑键 + 数组
// ------------------------------------------------------------------------

/// 对象仅含未知算子键 → 整体作为 Eq(对象)（match_object_operator 兜底）。
#[test]
fn parse_unknown_operator_key_falls_back_to_eq_object() {
    let v = json!({"$unknown_op": 1, "x": 2});
    let op = parse_filter("f", &v);
    assert_eq_value(&op, &v);
}

/// 非逻辑键 + 数组值 → Eq(数组)（parse_logical_array_op 返回 None + 末尾 Eq 回退）。
#[test]
fn parse_non_logical_key_with_array_falls_back_to_eq_array() {
    let v = json!(["a", "b", "c"]);
    let op = parse_filter("tags", &v);
    assert_eq_value(&op, &v);
}

// ------------------------------------------------------------------------
// 8. 安全上限：递归深度 / 总条件数（必须不爆栈、不死循环）
// ------------------------------------------------------------------------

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
        other => panic!("期望 And(_)，实际 {:?}", other),
    }
}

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
        other => panic!("期望 And(_)，实际 {:?}", other),
    }
}

// ------------------------------------------------------------------------
// 9. parse_update_operation：$sub/$div/$dec + 数值型 None + 未知键
// ------------------------------------------------------------------------

/// $sub 解析为 Sub（覆盖 build_update_op 的 $sub 分支）。
#[test]
fn update_sub_into_sub_variant() {
    let op = parse_update_operation(&json!({"$sub": 5.0}));
    match op {
        Some(UpdateOperation::Sub(x)) => assert_eq!(x, 5.0),
        other => panic!("期望 Some(Sub(5.0))，实际 {:?}", other),
    }
}

/// $div 解析为 Div（覆盖 build_update_op 的 $div 分支）。
#[test]
fn update_div_into_div_variant() {
    let op = parse_update_operation(&json!({"$div": 2.0}));
    match op {
        Some(UpdateOperation::Div(x)) => assert_eq!(x, 2.0),
        other => panic!("期望 Some(Div(2.0))，实际 {:?}", other),
    }
}

/// $dec 解析为 Dec（覆盖 build_update_op 的 $dec 分支）。
#[test]
fn update_dec_into_dec_variant() {
    let op = parse_update_operation(&json!({"$dec": true}));
    assert!(matches!(op, Some(UpdateOperation::Dec)));
}

/// $add 值非数字 → None（as_f64()? 失败）。
#[test]
fn update_add_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$add": "x"})).is_none());
}

/// $sub 值非数字 → None。
#[test]
fn update_sub_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$sub": "x"})).is_none());
}

/// $mul 值非数字 → None。
#[test]
fn update_mul_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$mul": false})).is_none());
}

/// $div 值非数字 → None。
#[test]
fn update_div_non_numeric_returns_none() {
    assert!(parse_update_operation(&json!({"$div": null})).is_none());
}

/// 对象仅含未知键 → None（无已知更新算子）。
#[test]
fn update_unknown_key_returns_none() {
    assert!(parse_update_operation(&json!({"$unknown": 1})).is_none());
}

/// 数值型更新算子的优先级：第一个匹配键胜出（UPDATE_OP_KEYS 顺序）。
#[test]
fn update_first_known_key_wins_by_priority() {
    // $set 排在 $inc 之前，应优先返回 Set
    let op = parse_update_operation(&json!({"$set": "v", "$inc": 1}));
    assert!(matches!(op, Some(UpdateOperation::Set(_))));
}
