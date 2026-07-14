//! executor::compound::helpers FilterOp 匹配集成测试（铁律 16/17/29）。
//!
//! 覆盖 `DsqpExecutor::value_matches_filter_op`（经 #[doc(hidden)] pub 暴露）——
//! 13 种 FilterOp 语义的纯函数，含 Like 的 ReDoS 防护（regex::escape）和 Contains 双语义。
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界：null/非数值/非法模式）/ G（错误路径）。

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::FilterOp;
use serde_json::{Value, json};

/// 断言 val 在 op 下匹配。
fn matches(val: &Value, op: &FilterOp) -> bool {
    DsqpExecutor::value_matches_filter_op(val, op)
}

// ===== Eq / Ne =====

#[test]
fn eq_matches_equal_value() {
    assert!(matches(&json!(5), &FilterOp::Eq(json!(5))));
    assert!(!matches(&json!(5), &FilterOp::Eq(json!(6))));
}

#[test]
fn ne_matches_different_value() {
    assert!(matches(&json!(5), &FilterOp::Ne(json!(6))));
    assert!(!matches(&json!(5), &FilterOp::Ne(json!(5))));
}

// ===== Gt / Gte / Lt / Lte =====

#[test]
fn gt_strictly_greater() {
    assert!(matches(&json!(10), &FilterOp::Gt(5.0)));
    assert!(!matches(&json!(5), &FilterOp::Gt(5.0)), "Gt 应严格大于");
    assert!(!matches(&json!(4), &FilterOp::Gt(5.0)));
}

#[test]
fn gte_inclusive_lower_bound() {
    assert!(matches(&json!(5), &FilterOp::Gte(5.0)));
    assert!(matches(&json!(6), &FilterOp::Gte(5.0)));
    assert!(!matches(&json!(4), &FilterOp::Gte(5.0)));
}

#[test]
fn lt_strictly_less() {
    assert!(matches(&json!(4), &FilterOp::Lt(5.0)));
    assert!(!matches(&json!(5), &FilterOp::Lt(5.0)), "Lt 应严格小于");
}

#[test]
fn lte_inclusive_upper_bound() {
    assert!(matches(&json!(5), &FilterOp::Lte(5.0)));
    assert!(matches(&json!(4), &FilterOp::Lte(5.0)));
    assert!(!matches(&json!(6), &FilterOp::Lte(5.0)));
}

/// 数值算子作用于非数值（as_f64 None）返回 false。
#[test]
fn numeric_op_on_non_number_returns_false() {
    assert!(!matches(&json!("str"), &FilterOp::Gt(5.0)));
    assert!(!matches(&json!(null), &FilterOp::Lt(5.0)));
    assert!(!matches(&json!(true), &FilterOp::Gte(5.0)));
}

// ===== In / Nin =====

#[test]
fn in_matches_present_value() {
    let op = FilterOp::In(vec![json!(1), json!(2), json!(3)]);
    assert!(matches(&json!(2), &op));
    assert!(!matches(&json!(9), &op));
}

#[test]
fn nin_matches_absent_value() {
    let op = FilterOp::Nin(vec![json!(1), json!(2)]);
    assert!(matches(&json!(9), &op));
    assert!(!matches(&json!(1), &op));
}

// ===== Like / NotLike =====

/// % 通配任意字符序列。
#[test]
fn like_percent_wildcard_matches_prefix() {
    assert!(matches(&json!("hello"), &FilterOp::Like("hel%".into())));
    assert!(!matches(&json!("world"), &FilterOp::Like("hel%".into())));
}

/// _ 通配单个字符。
#[test]
fn like_underscore_wildcard_matches_single_char() {
    assert!(matches(&json!("cat"), &FilterOp::Like("c_t".into())));
    assert!(
        !matches(&json!("cart"), &FilterOp::Like("c_t".into())),
        "_ 仅匹配单字符"
    );
}

/// LIKE 模式中的正则元字符（.）被转义为字面量（H76 ReDoS 防护）。
#[test]
fn like_regex_metachar_is_literal() {
    // pattern "x.y" 含字面点；转义后 . 不再通配
    assert!(
        matches(&json!("x.y"), &FilterOp::Like("x.y".into())),
        "字面点应匹配"
    );
    assert!(
        !matches(&json!("xay"), &FilterOp::Like("x.y".into())),
        "转义后点不通配"
    );
}

#[test]
fn notlike_inverts_match() {
    assert!(matches(&json!("world"), &FilterOp::NotLike("hel%".into())));
    assert!(!matches(&json!("hello"), &FilterOp::NotLike("hel%".into())));
}

// ===== IsNull / Exists =====

#[test]
fn is_null_true_matches_only_null() {
    assert!(matches(&json!(null), &FilterOp::IsNull(true)));
    assert!(!matches(&json!(5), &FilterOp::IsNull(true)));
}

#[test]
fn is_null_false_matches_only_non_null() {
    assert!(matches(&json!(5), &FilterOp::IsNull(false)));
    assert!(matches(&json!("x"), &FilterOp::IsNull(false)));
    assert!(!matches(&json!(null), &FilterOp::IsNull(false)));
}

#[test]
fn exists_true_matches_non_null() {
    assert!(matches(&json!(5), &FilterOp::Exists(true)));
    assert!(!matches(&json!(null), &FilterOp::Exists(true)));
}

#[test]
fn exists_false_matches_null() {
    assert!(matches(&json!(null), &FilterOp::Exists(false)));
    assert!(!matches(&json!(5), &FilterOp::Exists(false)));
}

// ===== Regex =====

#[test]
fn regex_matches_valid_pattern() {
    assert!(matches(&json!("hello123"), &FilterOp::Regex(r"\d+".into())));
    assert!(!matches(&json!("hello"), &FilterOp::Regex(r"^\d+$".into())));
}

/// 非法正则模式返回 false（不 panic）。
#[test]
fn regex_invalid_pattern_returns_false() {
    assert!(
        !matches(&json!("x"), &FilterOp::Regex("(".into())),
        "非法模式应返回 false"
    );
}

/// Regex 作用于非字符串返回 false。
#[test]
fn regex_on_non_string_returns_false() {
    assert!(!matches(&json!(5), &FilterOp::Regex(r"\d".into())));
}

// ===== Between =====

#[test]
fn between_inclusive_bounds() {
    let op = FilterOp::Between(1.0, 10.0);
    assert!(matches(&json!(5), &op));
    assert!(matches(&json!(1), &op), "下界闭区间");
    assert!(matches(&json!(10), &op), "上界闭区间");
    assert!(!matches(&json!(0), &op), "低于下界");
    assert!(!matches(&json!(11), &op), "高于上界");
}

// ===== Contains =====

/// Contains 字符串子串匹配。
#[test]
fn contains_string_substring() {
    assert!(matches(
        &json!("hello world"),
        &FilterOp::Contains("world".into())
    ));
    assert!(!matches(
        &json!("hello"),
        &FilterOp::Contains("world".into())
    ));
}

/// Contains 数组元素匹配。
#[test]
fn contains_array_element() {
    let val = json!(["a", "b", "c"]);
    assert!(matches(&val, &FilterOp::Contains("b".into())));
    assert!(!matches(&val, &FilterOp::Contains("z".into())));
}

/// Contains 作用于非字符串/数组返回 false。
#[test]
fn contains_non_string_array_returns_false() {
    assert!(!matches(&json!(5), &FilterOp::Contains("a".into())));
    assert!(!matches(&json!(null), &FilterOp::Contains("a".into())));
}
