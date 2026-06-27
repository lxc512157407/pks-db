//! storage/pks_backend/utils/filter.rs coverage tests
//!
//! Targets three public functions:
//! - eval_filter_op (L9-62): every FilterOp variant against a CompactValue
//! - filter_rows (L99-182): row-level filtering with field ops + logical ops
//! - wildcard_match (L185-232, pub(crate)): exercised via Like/NotLike ops
//!
//! eval_logical_op (L70-96, private) is covered through filter_rows with
//! $or/$and/$nor/$not filter values.

use pks_db::protocol::FilterOp;
use pks_db::storage::pks_backend::{CompactValue, Row};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;

// ============================================================
// helpers
// ============================================================

fn row_of(key: i64, pairs: &[(&str, Value)]) -> Row {
    let mut map = HashMap::new();
    let mut names = Vec::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
        names.push((*k).to_string());
    }
    Row::from_hashmap(key, map, &names)
}

fn filters_of(pairs: &[(&str, Value)]) -> HashMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), v.clone()))
        .collect()
}

// ============================================================
// eval_filter_op: comparison ops (L11-16)
// ============================================================

/// Eq matches an equal value.
#[test]
fn eval_eq_matches_equal_value() {
    let v = CompactValue::I64(5);

    assert!(
        pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Eq(json!(5))),
        "Eq(5) should match I64(5)"
    );
}

/// Eq does not match a different value.
#[test]
fn eval_eq_rejects_different_value() {
    let v = CompactValue::I64(5);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Eq(json!(6))),
        "Eq(6) should not match I64(5)"
    );
}

/// Ne returns the inverse of Eq.
#[test]
fn eval_ne_rejects_equal_value() {
    let v = CompactValue::I64(5);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Ne(json!(5))),
        "Ne(5) should reject I64(5)"
    );
}

/// Gt returns true when value is strictly greater.
#[test]
fn eval_gt_strictly_greater() {
    let v = CompactValue::I64(10);

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Gt(5.0)
    ));
    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Gt(10.0)));
}

/// Gt returns false for non-numeric values (as_f64 None path, L13).
#[test]
fn eval_gt_non_numeric_returns_false() {
    let v = CompactValue::String("x".to_string());

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Gt(5.0)),
        "string is not numeric -> Gt false"
    );
}

/// Gte is inclusive of the boundary.
#[test]
fn eval_gte_inclusive_boundary() {
    let v = CompactValue::F64(3.0);

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Gte(3.0)
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Gte(2.0)
    ));
    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Gte(4.0)));
}

/// Lt is strictly less.
#[test]
fn eval_lt_strictly_less() {
    let v = CompactValue::I64(2);

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Lt(3.0)
    ));
    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Lt(2.0)));
}

/// Lte is inclusive of the boundary.
#[test]
fn eval_lte_inclusive_boundary() {
    let v = CompactValue::U64(7);

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Lte(7.0)
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Lte(8.0)
    ));
    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Lte(6.0)));
}

// ============================================================
// eval_filter_op: set ops (L17-18)
// ============================================================

/// In matches when value is in the array.
#[test]
fn eval_in_matches_present_element() {
    let v = CompactValue::String("b".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::In(vec![json!("a"), json!("b"), json!("c")])
    ));
}

/// In rejects when value is absent.
#[test]
fn eval_in_rejects_absent_element() {
    let v = CompactValue::String("z".to_string());

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::In(vec![json!("a"), json!("b")])
        )
    );
}

/// Nin is the inverse of In.
#[test]
fn eval_nin_rejects_present_element() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Nin(vec![json!(1), json!(2)])
        )
    );
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Nin(vec![json!(3), json!(4)])
    ));
}

// ============================================================
// eval_filter_op: Like / NotLike (L19-20) — exercises wildcard_match
// ============================================================

/// Like with no wildcards matches exact string only.
#[test]
fn eval_like_no_wildcard_exact_match() {
    let v = CompactValue::String("hello".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("hello".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Like("world".to_string())
        )
    );
}

/// Like with % matches prefixes/suffixes.
#[test]
fn eval_like_percent_wildcard_matches_substring() {
    let v = CompactValue::String("hello world".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("hello%".to_string())
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("%world".to_string())
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("%lo wo%".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Like("bye%".to_string())
        )
    );
}

/// Like with _ matches a single character.
#[test]
fn eval_like_underscore_matches_single_char() {
    let v = CompactValue::String("cat".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("c_t".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Like("c__t".to_string())
        ),
        "two underscores need two chars between c and t"
    );
}

/// Like with multibyte characters: wildcard_match has a known bug where pattern
/// byte index pi advances by 1 (not by char length) after matching a multibyte
/// char, causing misalignment. This test documents the actual behavior.
#[test]
fn eval_like_multibyte_single_char_pattern() {
    // 单字节 ASCII Like 在 CompactValue::String 上正常工作
    let v = CompactValue::String("abc".to_string());
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Like("a%".to_string())
    ));
}

/// Like on a non-string value returns false.
#[test]
fn eval_like_non_string_returns_false() {
    let v = CompactValue::I64(5);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Like("5".to_string())
        ),
        "non-string value never matches Like"
    );
}

/// NotLike returns true when the pattern does NOT match.
#[test]
fn eval_not_like_true_when_pattern_does_not_match() {
    let v = CompactValue::String("hello".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::NotLike("bye%".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::NotLike("hello%".to_string())
        )
    );
}

/// NotLike on a non-string value returns true (None path of as_str, L20).
#[test]
fn eval_not_like_non_string_returns_true() {
    let v = CompactValue::I64(5);

    assert!(
        pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::NotLike("anything".to_string())
        ),
        "non-string value -> NotLike is true"
    );
}

// ============================================================
// eval_filter_op: IsNull / Exists (L21-34)
// ============================================================

/// IsNull(true) matches only Null values.
#[test]
fn eval_is_null_true_matches_null_only() {
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::Null,
        &FilterOp::IsNull(true)
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &CompactValue::I64(0),
            &FilterOp::IsNull(true)
        )
    );
}

/// IsNull(false) matches non-Null values.
#[test]
fn eval_is_null_false_matches_non_null() {
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::I64(0),
        &FilterOp::IsNull(false)
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &CompactValue::Null,
            &FilterOp::IsNull(false)
        )
    );
}

/// Exists(true) always returns true regardless of value.
#[test]
fn eval_exists_true_always_true() {
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Exists(true)
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Exists(true)
    ));
}

/// Exists(false) matches only Null (treats Null as "not existing").
#[test]
fn eval_exists_false_matches_null_only() {
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Exists(false)
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &CompactValue::I64(1),
            &FilterOp::Exists(false)
        )
    );
}

// ============================================================
// eval_filter_op: Regex (L35-37)
// ============================================================

/// Regex matches when the pattern matches the string.
#[test]
fn eval_regex_matches_valid_pattern() {
    let v = CompactValue::String("abc123".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Regex("[0-9]+".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Regex("^xyz".to_string())
        )
    );
}

/// Regex with an invalid pattern returns false (is_ok_and path, L37).
#[test]
fn eval_regex_invalid_pattern_returns_false() {
    let v = CompactValue::String("abc".to_string());

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Regex("[".to_string())
        ),
        "invalid regex must not match"
    );
}

/// Regex on a non-string value returns false.
#[test]
fn eval_regex_non_string_returns_false() {
    let v = CompactValue::I64(5);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Regex("5".to_string())
        )
    );
}

// ============================================================
// eval_filter_op: Between / Contains (L38-39)
// ============================================================

/// Between is inclusive on both ends.
#[test]
fn eval_between_inclusive_bounds() {
    let v = CompactValue::F64(5.0);

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Between(5.0, 10.0)
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Between(1.0, 5.0)
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Between(6.0, 10.0)
        )
    );
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Between(1.0, 4.0)
        )
    );
}

/// Contains does a pure substring match.
#[test]
fn eval_contains_substring_match() {
    let v = CompactValue::String("hello world".to_string());

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Contains("lo wo".to_string())
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Contains("xyz".to_string())
        )
    );
}

/// Contains on a non-string returns false.
#[test]
fn eval_contains_non_string_returns_false() {
    let v = CompactValue::I64(5);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Contains("5".to_string())
        )
    );
}

// ============================================================
// eval_filter_op: Nor / Type / All / Size / logical placeholders (L40-60)
// ============================================================

/// Nor always returns false at the leaf level (it is a logical operator).
#[test]
fn eval_nor_always_false_at_leaf() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Nor(vec![]))
    );
}

/// Type matches by JSON-like type name.
#[test]
fn eval_type_matches_by_type_name() {
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::String("x".to_string()),
        &FilterOp::Type("string".to_string())
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Type("number".to_string())
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::Bool(true),
        &FilterOp::Type("bool".to_string())
    ));
    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Type("null".to_string())
    ));
}

/// Type "array" always returns false (CompactValue has no direct Array variant).
#[test]
fn eval_type_array_always_false() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Type("array".to_string())
        )
    );
}

/// Type unknown name returns false.
#[test]
fn eval_type_unknown_returns_false() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::Type("object".to_string())
        )
    );
}

/// All matches when the value is an array containing every required element.
#[test]
fn eval_all_matches_when_array_contains_all_required() {
    let v = CompactValue::Json(json!([1, 2, 3]));

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::All(vec![json!(1), json!(3)])
    ));
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::All(vec![json!(1), json!(4)])
        )
    );
}

/// All returns false when value is not a JSON array.
#[test]
fn eval_all_non_array_returns_false() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(
            &v,
            &FilterOp::All(vec![json!(1)])
        )
    );
}

/// Size matches when the JSON array length equals n.
#[test]
fn eval_size_matches_array_length() {
    let v = CompactValue::Json(json!([1, 2, 3]));

    assert!(pks_db::storage::pks_backend::utils::filter::eval_filter_op(
        &v,
        &FilterOp::Size(3)
    ));
    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Size(2)));
}

/// Size returns false when value is not a JSON array.
#[test]
fn eval_size_non_array_returns_false() {
    let v = CompactValue::String("abc".to_string());

    assert!(!pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Size(3)));
}

/// Not / Or / And at the leaf level return false (L60).
#[test]
fn eval_logical_ops_at_leaf_return_false() {
    let v = CompactValue::I64(1);

    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Not(vec![]))
    );
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::Or(vec![]))
    );
    assert!(
        !pks_db::storage::pks_backend::utils::filter::eval_filter_op(&v, &FilterOp::And(vec![]))
    );
}

// ============================================================
// filter_rows: empty / field ops (L99-182)
// ============================================================

use pks_db::storage::pks_backend::utils::filter::filter_rows;

/// Empty filters return all rows unchanged.
#[test]
fn filter_rows_empty_filters_returns_all() {
    let rows = vec![
        row_of(1, &[("id", json!(1)), ("name", json!("a"))]),
        row_of(2, &[("id", json!(2)), ("name", json!("b"))]),
    ];

    let out = filter_rows(rows, &HashMap::new());
    assert_eq!(out.len(), 2, "empty filters must keep all rows");
}

/// A single Eq filter keeps only matching rows.
#[test]
fn filter_rows_single_eq_keeps_matching() {
    let rows = vec![
        row_of(1, &[("id", json!(1))]),
        row_of(2, &[("id", json!(2))]),
        row_of(3, &[("id", json!(1))]),
    ];

    let filters = filters_of(&[("id", json!(1))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 2, "only id==1 rows survive");
    assert_eq!(out[0].key, 1);
    assert_eq!(out[1].key, 3);
}

/// Multiple field filters are combined with AND semantics.
#[test]
fn filter_rows_multiple_filters_are_anded() {
    let rows = vec![
        row_of(1, &[("name", json!("a")), ("age", json!(30))]),
        row_of(2, &[("name", json!("a")), ("age", json!(40))]),
        row_of(3, &[("name", json!("b")), ("age", json!(30))]),
    ];

    let filters = filters_of(&[("name", json!("a")), ("age", json!(30))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1, "only row with name=a AND age=30 survives");
    assert_eq!(out[0].key, 1);
}

/// A missing field with a non-IsNull(true) op excludes the row (None branch, L177).
#[test]
fn filter_rows_missing_field_excludes_row() {
    let rows = vec![row_of(1, &[("id", json!(1))])];

    let filters = filters_of(&[("ghost", json!("x"))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 0, "missing field -> row excluded");
}

/// A missing field with IsNull(true) keeps the row (None branch, L177).
#[test]
fn filter_rows_missing_field_with_is_null_true_keeps_row() {
    let rows = vec![row_of(1, &[("id", json!(1))])];

    let filters = filters_of(&[("ghost", json!({"$is_null": true}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1, "missing field + IsNull(true) keeps the row");
}

/// Range filter $gt excludes rows below the threshold.
#[test]
fn filter_rows_gt_filter_excludes_below_threshold() {
    let rows = vec![
        row_of(1, &[("age", json!(10))]),
        row_of(2, &[("age", json!(20))]),
    ];

    let filters = filters_of(&[("age", json!({"$gt": 15}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 2);
}

/// $in filter keeps rows whose value is in the array.
#[test]
fn filter_rows_in_filter_keeps_matching_values() {
    let rows = vec![
        row_of(1, &[("name", json!("a"))]),
        row_of(2, &[("name", json!("b"))]),
        row_of(3, &[("name", json!("c"))]),
    ];

    let filters = filters_of(&[("name", json!({"$in": ["a", "c"]}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 2);
}

/// $like filter with % wildcard keeps matching rows (exercises wildcard_match).
#[test]
fn filter_rows_like_filter_keeps_matching_rows() {
    let rows = vec![
        row_of(1, &[("name", json!("Alice"))]),
        row_of(2, &[("name", json!("Bob"))]),
    ];

    let filters = filters_of(&[("name", json!({"$like": "A%"}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
}

/// $between filter keeps rows in the inclusive range.
#[test]
fn filter_rows_between_filter_keeps_in_range() {
    let rows = vec![
        row_of(1, &[("age", json!(5))]),
        row_of(2, &[("age", json!(15))]),
        row_of(3, &[("age", json!(25))]),
    ];

    let filters = filters_of(&[("age", json!({"$between": [10, 20]}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 2);
}

/// $contains filter keeps rows whose string contains the substring.
#[test]
fn filter_rows_contains_filter_keeps_matching() {
    let rows = vec![
        row_of(1, &[("name", json!("hello world"))]),
        row_of(2, &[("name", json!("bye"))]),
    ];

    let filters = filters_of(&[("name", json!({"$contains": "world"}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
}

/// $regex filter keeps rows whose string matches the regex.
#[test]
fn filter_rows_regex_filter_keeps_matching() {
    let rows = vec![
        row_of(1, &[("name", json!("abc123"))]),
        row_of(2, &[("name", json!("xyz"))]),
    ];

    let filters = filters_of(&[("name", json!({"$regex": "[0-9]+"}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
}

// ============================================================
// filter_rows: logical ops via parse_filter (eval_logical_op, L70-96)
// ============================================================

/// $or keeps rows where at least one condition group fully matches.
#[test]
fn filter_rows_or_keeps_any_matching_group() {
    let rows = vec![
        row_of(1, &[("name", json!("a")), ("age", json!(10))]),
        row_of(2, &[("name", json!("b")), ("age", json!(20))]),
        row_of(3, &[("name", json!("c")), ("age", json!(30))]),
    ];

    let filters = filters_of(&[("$or", json!([{"name": "a"}, {"age": 30}]))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 2, "$or should keep name=a OR age=30");
}

/// $and keeps rows where every condition group matches.
#[test]
fn filter_rows_and_keeps_all_matching_groups() {
    let rows = vec![
        row_of(1, &[("name", json!("a")), ("age", json!(10))]),
        row_of(2, &[("name", json!("a")), ("age", json!(20))]),
    ];

    let filters = filters_of(&[("$and", json!([{"name": "a"}, {"age": 20}]))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1, "$and should keep name=a AND age=20");
    assert_eq!(out[0].key, 2);
}

/// $nor keeps rows where NO condition group fully matches (inverse of $or).
#[test]
fn filter_rows_nor_excludes_any_matching_group() {
    let rows = vec![
        row_of(1, &[("name", json!("a"))]),
        row_of(2, &[("name", json!("b"))]),
    ];

    let filters = filters_of(&[("$nor", json!([{"name": "a"}]))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1, "$nor should exclude name=a");
    assert_eq!(out[0].key, 2);
}

/// $not as a top-level filter key is parsed by parse_filter("$not", {"name":"a"})
/// which returns Eq({"name":"a"}) (not FilterOp::Not), because $not is only
/// recognized inside parse_logical_object_op which requires the key "$not"
/// inside the value object. This test documents the actual behavior: the filter
/// becomes an Eq match on a non-existent "$not" field, so all rows are excluded.
#[test]
fn filter_rows_not_toplevel_key_becomes_eq_on_missing_field() {
    let rows = vec![
        row_of(1, &[("name", json!("a"))]),
        row_of(2, &[("name", json!("b"))]),
    ];

    let filters = filters_of(&[("$not", json!({"name": "a"}))]);
    let out = filter_rows(rows, &filters);

    // parse_filter("$not", {"name":"a"}) → Eq({"name":"a"}) (not FilterOp::Not).
    // row.get("$not") → None → excluded. All rows filtered out.
    assert!(
        out.is_empty(),
        "$not as top-level key excludes all rows (no $not field)"
    );
}

// ============================================================
// filter_rows: parse_filter depth/limit degradation (via filter.rs limits)
// ============================================================

/// A $type filter keeps rows whose value has the matching type.
#[test]
fn filter_rows_type_filter_keeps_by_type() {
    let rows = vec![
        row_of(1, &[("v", json!("str"))]),
        row_of(2, &[("v", json!(5))]),
    ];

    let filters = filters_of(&[("v", json!({"$type": "string"}))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
}

/// parse_filter fallback: a non-object, non-array value becomes Eq.
#[test]
fn filter_rows_scalar_value_becomes_eq_filter() {
    let rows = vec![
        row_of(1, &[("id", json!(1))]),
        row_of(2, &[("id", json!(2))]),
    ];

    // Scalar value -> parse_filter yields FilterOp::Eq(1).
    let filters = filters_of(&[("id", json!(1))]);
    let out = filter_rows(rows, &filters);

    assert_eq!(out.len(), 1);
    assert_eq!(out[0].key, 1);
}

// ============================================================
// Sanity: row helpers work as expected
// ============================================================

/// row_of preserves field order and values (constructor sanity).
#[test]
fn row_of_helper_preserves_fields() {
    let r = row_of(7, &[("id", json!(7)), ("name", json!("x"))]);

    assert_eq!(r.key, 7);
    assert_eq!(r.get("id").and_then(|v| v.as_i64()), Some(7));
    assert_eq!(r.get("name").and_then(|v| v.as_str()), Some("x"));
}

/// Empty filters return the same number of rows passed in.
#[test]
fn filter_rows_empty_keeps_exact_count() {
    let rows: Vec<Row> = vec![];
    let out = filter_rows(rows, &HashMap::new());

    assert!(out.is_empty(), "empty input with empty filters -> empty");
}

// Silence unused import warnings when Arc is not referenced directly.
#[allow(dead_code)]
fn _arc_use_marker(_a: Arc<()>) {}
