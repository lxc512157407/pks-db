//! Filter 解析安全降级回归测试 — 锁定 build_simple_op 类型错误降级修复
//!
//! 背景：旧实现对 `$like/$regex/$is_null/$exists/$in/$nin/$size/$type` 使用
//! unwrap_or()/unwrap_or_default() 静默降级，导致类型错误的查询意外匹配全部行
//! （数据泄露 / 全表扫描）。修复后类型不匹配降级为 Eq(Null)（只匹配 null 值）。

use pks_db::protocol::filter::{FilterOp, parse_filter};
use serde_json::{Value, json};

/// 辅助：解析 `{"field": {op_key: value}}` 形式的过滤器
fn parse_field_op(op_key: &str, value: Value) -> FilterOp {
    let inner = json!({ op_key: value });
    parse_filter("test_field", &inner)
}

// ==================== $like 类型错误降级 ====================

#[test]
fn like_null_value_does_not_match_all() {
    // 旧 bug: $like:null → Like("") 匹配所有字符串
    let op = parse_field_op("$like", Value::Null);
    match op {
        FilterOp::Like(s) => panic!("$like:null 不应降级为 Like({:?})（会匹配所有行）", s),
        FilterOp::Eq(Value::Null) => { /* 正确：安全降级 */ }
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn like_number_value_does_not_match_all() {
    let op = parse_field_op("$like", json!(42));
    match op {
        FilterOp::Like(_) => panic!("$like:42 不应降级为 Like（会匹配所有行）"),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn like_string_value_still_works() {
    let op = parse_field_op("$like", json!("%pattern%"));
    assert!(matches!(op, FilterOp::Like(_)));
}

// ==================== $regex 类型错误降级 ====================

#[test]
fn regex_null_value_does_not_match_all() {
    let op = parse_field_op("$regex", Value::Null);
    match op {
        FilterOp::Regex(s) => panic!("$regex:null 不应降级为 Regex({:?})", s),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn regex_number_value_does_not_match_all() {
    let op = parse_field_op("$regex", json!(123));
    assert!(matches!(op, FilterOp::Eq(Value::Null)));
}

// ==================== $is_null / $exists 类型错误降级 ====================

#[test]
fn is_null_string_value_does_not_become_true() {
    // 旧 bug: $is_null:"yes" → IsNull(true)
    let op = parse_field_op("$is_null", json!("yes"));
    match op {
        FilterOp::IsNull(true) => panic!("$is_null:\"yes\" 不应降级为 IsNull(true)"),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn exists_number_value_does_not_become_true() {
    // 旧 bug: $exists:42 → Exists(true)
    let op = parse_field_op("$exists", json!(42));
    match op {
        FilterOp::Exists(true) => panic!("$exists:42 不应降级为 Exists(true)"),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn is_null_bool_value_still_works() {
    let op_true = parse_field_op("$is_null", json!(true));
    let op_false = parse_field_op("$is_null", json!(false));
    assert!(matches!(op_true, FilterOp::IsNull(true)));
    assert!(matches!(op_false, FilterOp::IsNull(false)));
}

// ==================== $in / $nin / $all 类型错误降级 ====================

#[test]
fn nin_null_does_not_match_all() {
    // 旧 bug: $nin:null → Nin(vec![])（空 nin 匹配所有行）
    let op = parse_field_op("$nin", Value::Null);
    match op {
        FilterOp::Nin(v) if v.is_empty() => {
            panic!("$nin:null 不应降级为 Nin([])（空 nin 匹配所有行）")
        }
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn in_string_does_not_become_empty() {
    // $in:"foo"（非数组）应降级，而不是 In(["foo"]) 或 In([])
    let op = parse_field_op("$in", json!("foo"));
    match op {
        FilterOp::In(_) => panic!("$in:\"foo\" 非数组不应降级为 In"),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn all_null_does_not_match_all() {
    let op = parse_field_op("$all", Value::Null);
    match op {
        FilterOp::All(v) if v.is_empty() => {
            panic!("$all:null 不应降级为 All([])（空 all 匹配所有数组）")
        }
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn in_array_still_works() {
    let op = parse_field_op("$in", json!([1, 2, 3]));
    assert!(matches!(op, FilterOp::In(_)));
}

// ==================== $size / $type 类型错误降级 ====================

#[test]
fn size_string_does_not_become_zero() {
    // 旧 bug: $size:"abc" → Size(0)
    let op = parse_field_op("$size", json!("abc"));
    match op {
        FilterOp::Size(0) => panic!("$size:\"abc\" 不应降级为 Size(0)"),
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn type_number_does_not_become_string() {
    // 旧 bug: $type:42 → Type("string")
    let op = parse_field_op("$type", json!(42));
    match op {
        FilterOp::Type(t) if t == "string" => {
            panic!("$type:42 不应降级为 Type(\"string\")")
        }
        FilterOp::Eq(Value::Null) => {}
        other => panic!("意外降级: {:?}", other),
    }
}

#[test]
fn size_integer_still_works() {
    let op = parse_field_op("$size", json!(3));
    assert!(matches!(op, FilterOp::Size(3)));
}

// ==================== $not_like / $contains 类型错误降级 ====================

#[test]
fn not_like_null_does_not_match_all() {
    let op = parse_field_op("$not_like", Value::Null);
    assert!(matches!(op, FilterOp::Eq(Value::Null)));
}

#[test]
fn contains_null_does_not_match_all() {
    let op = parse_field_op("$contains", Value::Null);
    assert!(matches!(op, FilterOp::Eq(Value::Null)));
}

#[test]
fn contains_string_still_works() {
    let op = parse_field_op("$contains", json!("substring"));
    assert!(matches!(op, FilterOp::Contains(_)));
}

// ==================== $ne 不受影响（接受任意值）====================

#[test]
fn ne_accepts_any_value_type() {
    // $ne 设计上接受任意值，不应降级
    let op_null = parse_field_op("$ne", Value::Null);
    let op_num = parse_field_op("$ne", json!(42));
    let op_str = parse_field_op("$ne", json!("x"));
    assert!(matches!(op_null, FilterOp::Ne(_)));
    assert!(matches!(op_num, FilterOp::Ne(_)));
    assert!(matches!(op_str, FilterOp::Ne(_)));
}
