//! pks_backend/utils/filter.rs 覆盖率测试
//!
//! 覆盖 eval_filter_op 全部 20+ FilterOp 分支、filter_rows 组合逻辑前置分支
//! + regex_cache 路径 + 字段不存在 IsNull(true) 分支、wildcard_match SQL LIKE 通配符。

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::json;

use pks_db::protocol::FilterOp;
use pks_db::storage::pks_backend::types::{CompactValue, Row};
use pks_db::storage::pks_backend::{eval_filter_op, filter_rows};

// ---------------------------------------------------------------------------
// 辅助构造器
// ---------------------------------------------------------------------------

/// 构建一行数据：fields 与 values 按位置一一对应。
fn make_row(key: i64, fields: &[&str], values: &[CompactValue]) -> Row {
    Row {
        key,
        field_names: Arc::new(fields.iter().map(|s| s.to_string()).collect()),
        values: values.iter().cloned().collect(),
     system_values: std::collections::HashMap::new()}
}

// ========================================================================
// eval_filter_op — 各 FilterOp 分支
// ========================================================================

// --- Eq / Ne ---

/// Eq 在值相等时返回 true。
#[test]
fn eq_matches_equal_value() {
    let v = CompactValue::I64(42);
    assert!(eval_filter_op(&v, &FilterOp::Eq(json!(42))));
}

/// Eq 在值不等时返回 false。
#[test]
fn eq_rejects_different_value() {
    let v = CompactValue::I64(42);
    assert!(!eval_filter_op(&v, &FilterOp::Eq(json!(99))));
}

/// Ne 在值相等时返回 false。
#[test]
fn ne_rejects_equal_value() {
    let v = CompactValue::I64(42);
    assert!(!eval_filter_op(&v, &FilterOp::Ne(json!(42))));
}

/// Ne 在值不等时返回 true。
#[test]
fn ne_accepts_different_value() {
    let v = CompactValue::I64(42);
    assert!(eval_filter_op(&v, &FilterOp::Ne(json!(99))));
}

// --- Gt / Gte / Lt / Lte ---

/// Gt 在实际值大于阈值时返回 true，否则 false。
#[test]
fn gt_compares_greater() {
    let v = CompactValue::I64(5);
    assert!(eval_filter_op(&v, &FilterOp::Gt(3.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Gt(5.0)));
}

/// Gte 在等于阈值时也返回 true（边界）。
#[test]
fn gte_includes_boundary() {
    let v = CompactValue::F64(5.0);
    assert!(eval_filter_op(&v, &FilterOp::Gte(5.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Gte(5.1)));
}

/// Lt 在实际值小于阈值时返回 true。
#[test]
fn lt_compares_less() {
    let v = CompactValue::I64(3);
    assert!(eval_filter_op(&v, &FilterOp::Lt(5.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Lt(3.0)));
}

/// Lte 在等于阈值时也返回 true（边界）。
#[test]
fn lte_includes_boundary() {
    let v = CompactValue::F64(5.0);
    assert!(eval_filter_op(&v, &FilterOp::Lte(5.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Lte(4.9)));
}

/// 数值比较操作符对非数值类型返回 false。
#[test]
fn comparison_on_non_number_returns_false() {
    let v = CompactValue::from("hello");
    assert!(!eval_filter_op(&v, &FilterOp::Gt(0.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Lt(0.0)));
}

// --- In / Nin ---

/// In 在值属于集合时返回 true。
#[test]
fn in_matches_member() {
    let v = CompactValue::I64(2);
    assert!(eval_filter_op(
        &v,
        &FilterOp::In(vec![json!(1), json!(2), json!(3)])
    ));
}

/// In 在值不属于集合时返回 false。
#[test]
fn in_rejects_non_member() {
    let v = CompactValue::I64(9);
    assert!(!eval_filter_op(&v, &FilterOp::In(vec![json!(1), json!(2)])));
}

/// Nin 在值属于集合时返回 false。
#[test]
fn nin_rejects_member() {
    let v = CompactValue::I64(2);
    assert!(!eval_filter_op(
        &v,
        &FilterOp::Nin(vec![json!(1), json!(2)])
    ));
}

/// Nin 在值不属于集合时返回 true。
#[test]
fn nin_accepts_non_member() {
    let v = CompactValue::I64(9);
    assert!(eval_filter_op(&v, &FilterOp::Nin(vec![json!(1), json!(2)])));
}

// --- Like / NotLike ---

/// Like 使用 % 通配符匹配前缀。
#[test]
fn like_matches_prefix_wildcard() {
    let v = CompactValue::from("hello world");
    assert!(eval_filter_op(&v, &FilterOp::Like("hello%".to_string())));
}

/// Like 在不匹配时返回 false。
#[test]
fn like_rejects_non_match() {
    let v = CompactValue::from("world");
    assert!(!eval_filter_op(&v, &FilterOp::Like("hello%".to_string())));
}

/// NotLike 在匹配时返回 false。
#[test]
fn not_like_rejects_match() {
    let v = CompactValue::from("hello world");
    assert!(!eval_filter_op(
        &v,
        &FilterOp::NotLike("hello%".to_string())
    ));
}

/// NotLike 在不匹配时返回 true。
#[test]
fn not_like_accepts_non_match() {
    let v = CompactValue::from("world");
    assert!(eval_filter_op(&v, &FilterOp::NotLike("hello%".to_string())));
}

/// NotLike 对非字符串类型返回 true（is_none_or 语义）。
#[test]
fn not_like_on_non_string_returns_true() {
    let v = CompactValue::I64(42);
    assert!(eval_filter_op(&v, &FilterOp::NotLike("hello%".to_string())));
}

// --- IsNull / Exists ---

/// IsNull(true) 对 Null 返回 true。
#[test]
fn is_null_true_on_null() {
    assert!(eval_filter_op(&CompactValue::Null, &FilterOp::IsNull(true)));
}

/// IsNull(true) 对非 Null 返回 false。
#[test]
fn is_null_true_on_non_null() {
    assert!(!eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::IsNull(true)
    ));
}

/// IsNull(false) 对非 Null 返回 true。
#[test]
fn is_null_false_on_non_null() {
    assert!(eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::IsNull(false)
    ));
}

/// Exists(true) 始终返回 true。
#[test]
fn exists_true_always_true() {
    assert!(eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Exists(true)
    ));
    assert!(eval_filter_op(&CompactValue::Null, &FilterOp::Exists(true)));
}

/// Exists(false) 仅对 Null 返回 true。
#[test]
fn exists_false_on_null() {
    assert!(eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Exists(false)
    ));
    assert!(!eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Exists(false)
    ));
}

// --- Regex ---

/// Regex 在模式匹配时返回 true。
#[test]
fn regex_matches_pattern() {
    let v = CompactValue::from("hello");
    assert!(eval_filter_op(&v, &FilterOp::Regex("hel.o".to_string())));
}

/// Regex 在模式不匹配时返回 false。
#[test]
fn regex_rejects_non_match() {
    let v = CompactValue::from("world");
    assert!(!eval_filter_op(&v, &FilterOp::Regex("^hel".to_string())));
}

/// Regex 对非法模式返回 false（不 panic）。
#[test]
fn regex_invalid_pattern_returns_false() {
    let v = CompactValue::from("hello");
    // 非法正则：未闭合的括号
    assert!(!eval_filter_op(&v, &FilterOp::Regex("[".to_string())));
}

// --- Between ---

/// Between 是闭区间，包含边界。
#[test]
fn between_is_inclusive() {
    let v = CompactValue::I64(5);
    assert!(eval_filter_op(&v, &FilterOp::Between(1.0, 10.0)));
    assert!(eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Between(1.0, 10.0)
    ));
    assert!(eval_filter_op(
        &CompactValue::I64(10),
        &FilterOp::Between(1.0, 10.0)
    ));
}

/// Between 在区间外返回 false。
#[test]
fn between_rejects_outside() {
    assert!(!eval_filter_op(
        &CompactValue::I64(0),
        &FilterOp::Between(1.0, 10.0)
    ));
    assert!(!eval_filter_op(
        &CompactValue::I64(11),
        &FilterOp::Between(1.0, 10.0)
    ));
}

// --- Contains ---

/// Contains 在包含子串时返回 true。
#[test]
fn contains_matches_substring() {
    let v = CompactValue::from("hello world");
    assert!(eval_filter_op(&v, &FilterOp::Contains("lo wo".to_string())));
}

/// Contains 对非字符串返回 false。
#[test]
fn contains_on_non_string_returns_false() {
    let v = CompactValue::I64(42);
    assert!(!eval_filter_op(&v, &FilterOp::Contains("4".to_string())));
}

// --- Nor / Not / Or / And in eval_filter_op ---

/// eval_filter_op 对组合逻辑操作符（Nor/Not/Or/And）始终返回 false。
/// 这些操作符应在 filter_rows 的前置分支中由 eval_logical_op 处理。
#[test]
fn logical_ops_return_false_in_eval_filter_op() {
    let v = CompactValue::I64(1);
    assert!(!eval_filter_op(
        &v,
        &FilterOp::Nor(vec![vec![("x".to_string(), FilterOp::Eq(json!(1)))]])
    ));
    assert!(!eval_filter_op(
        &v,
        &FilterOp::Not(vec![("x".to_string(), FilterOp::Eq(json!(1)))])
    ));
    assert!(!eval_filter_op(
        &v,
        &FilterOp::Or(vec![vec![("x".to_string(), FilterOp::Eq(json!(1)))]])
    ));
    assert!(!eval_filter_op(
        &v,
        &FilterOp::And(vec![vec![("x".to_string(), FilterOp::Eq(json!(1)))]])
    ));
}

// --- Type ---

/// Type("string") 对字符串返回 true。
#[test]
fn type_string_matches() {
    assert!(eval_filter_op(
        &CompactValue::from("hi"),
        &FilterOp::Type("string".to_string())
    ));
}

/// Type("number") 对数值返回 true。
#[test]
fn type_number_matches() {
    assert!(eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Type("number".to_string())
    ));
    assert!(eval_filter_op(
        &CompactValue::F64(1.5),
        &FilterOp::Type("number".to_string())
    ));
}

/// Type("bool") 对布尔值返回 true。
#[test]
fn type_bool_matches() {
    assert!(eval_filter_op(
        &CompactValue::Bool(true),
        &FilterOp::Type("bool".to_string())
    ));
}

/// Type("null") 对 Null 返回 true。
#[test]
fn type_null_matches() {
    assert!(eval_filter_op(
        &CompactValue::Null,
        &FilterOp::Type("null".to_string())
    ));
}

/// Type("array") 始终返回 false（当前不支持数组类型检测）。
#[test]
fn type_array_always_false() {
    let v = CompactValue::Json(json!([1, 2]));
    assert!(!eval_filter_op(&v, &FilterOp::Type("array".to_string())));
}

/// Type 对未知类型名返回 false。
#[test]
fn type_unknown_returns_false() {
    assert!(!eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::Type("unknown".to_string())
    ));
}

// --- All / Size ---

/// All 在数组包含全部指定元素时返回 true。
#[test]
fn all_array_contains_all() {
    let v = CompactValue::Json(json!([1, 2, 3]));
    assert!(eval_filter_op(&v, &FilterOp::All(vec![json!(1), json!(2)])));
}

/// All 在数组缺少元素时返回 false。
#[test]
fn all_array_missing_element() {
    let v = CompactValue::Json(json!([1, 2]));
    assert!(!eval_filter_op(
        &v,
        &FilterOp::All(vec![json!(1), json!(9)])
    ));
}

/// All 对非数组返回 false。
#[test]
fn all_non_array_returns_false() {
    assert!(!eval_filter_op(
        &CompactValue::I64(1),
        &FilterOp::All(vec![json!(1)])
    ));
}

/// Size 在数组长度匹配时返回 true。
#[test]
fn size_matches_array_length() {
    let v = CompactValue::Json(json!([1, 2, 3]));
    assert!(eval_filter_op(&v, &FilterOp::Size(3)));
    assert!(!eval_filter_op(&v, &FilterOp::Size(2)));
}

/// Size 对非数组返回 false。
#[test]
fn size_non_array_returns_false() {
    assert!(!eval_filter_op(&CompactValue::I64(3), &FilterOp::Size(1)));
}

// ========================================================================
// wildcard_match — 通过 Like 间接覆盖（pub(crate)）
// ========================================================================

/// % 后缀通配符匹配。
#[test]
fn wildcard_suffix_match() {
    let v = CompactValue::from("hello");
    assert!(eval_filter_op(&v, &FilterOp::Like("%llo".to_string())));
}

/// % 中间通配符匹配。
#[test]
fn wildcard_middle_match() {
    let v = CompactValue::from("hello");
    assert!(eval_filter_op(&v, &FilterOp::Like("he%lo".to_string())));
}

/// _ 单字符通配符匹配。
#[test]
fn wildcard_single_char_match() {
    let v = CompactValue::from("hello");
    assert!(eval_filter_op(&v, &FilterOp::Like("h_llo".to_string())));
}

/// 多个 % 通配符组合匹配。
#[test]
fn wildcard_multiple_percent() {
    let v = CompactValue::from("axbxc");
    assert!(eval_filter_op(&v, &FilterOp::Like("%a%b%".to_string())));
}

/// 无通配符时退化为精确匹配。
#[test]
fn wildcard_no_wildcard_exact_match() {
    let v = CompactValue::from("hello");
    assert!(eval_filter_op(&v, &FilterOp::Like("hello".to_string())));
    assert!(!eval_filter_op(
        &CompactValue::from("helloo"),
        &FilterOp::Like("hello".to_string())
    ));
}

/// 尾部 % 匹配空后缀（"abc%" 匹配 "abc"）。
#[test]
fn wildcard_trailing_percent_matches_exact() {
    let v = CompactValue::from("abc");
    assert!(eval_filter_op(&v, &FilterOp::Like("abc%".to_string())));
}

/// UTF-8 多字节字符（中文）在字符串侧不 panic：wildcard_match 使用 char_indices
/// 收集字符边界，确保切片安全。pattern 侧用 ASCII 避免多字节 pattern 字节的逐字节比较问题。
#[test]
fn wildcard_utf8_multibyte_boundary() {
    let v = CompactValue::from("中文测试");
    // 4 个中文字符 = 4 个 underscore 匹配
    assert!(eval_filter_op(&v, &FilterOp::Like("____".to_string())));
    // 6 个 underscore ≠ 4 字符 → 不匹配
    assert!(!eval_filter_op(&v, &FilterOp::Like("______".to_string())));
}

// ========================================================================
// filter_rows — 组合逻辑 + regex_cache + 字段不存在分支
// ========================================================================

/// 空 filters 直接返回所有行。
#[test]
fn empty_filters_returns_all_rows() {
    let rows = vec![
        make_row(1, &["a"], &[CompactValue::I64(1)]),
        make_row(2, &["a"], &[CompactValue::I64(2)]),
    ];
    let filters = HashMap::new();
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2);
}

/// 单字段 Eq 过滤。
#[test]
fn single_eq_filter() {
    let rows = vec![
        make_row(1, &["a"], &[CompactValue::I64(1)]),
        make_row(2, &["a"], &[CompactValue::I64(2)]),
    ];
    let mut filters = HashMap::new();
    filters.insert("a".to_string(), json!(2));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 2);
}

/// 多字段 filter 是 AND 语义。
#[test]
fn multiple_filters_and_semantics() {
    let rows = vec![
        make_row(
            1,
            &["a", "b"],
            &[CompactValue::I64(1), CompactValue::from("x")],
        ),
        make_row(
            2,
            &["a", "b"],
            &[CompactValue::I64(2), CompactValue::from("x")],
        ),
        make_row(
            3,
            &["a", "b"],
            &[CompactValue::I64(1), CompactValue::from("y")],
        ),
    ];
    let mut filters = HashMap::new();
    filters.insert("a".to_string(), json!(1));
    filters.insert("b".to_string(), json!("x"));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 1);
}

/// 字段不存在时，IsNull(true) 匹配该行。
#[test]
fn field_not_exists_is_null_true_matches() {
    let rows = vec![make_row(1, &["a"], &[CompactValue::I64(1)])];
    let mut filters = HashMap::new();
    // b 字段不存在于行中 → IsNull(true) 应匹配
    filters.insert("b".to_string(), json!({"$is_null": true}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
}

/// 字段不存在时，非 IsNull(true) 操作符不匹配。
#[test]
fn field_not_exists_other_op_rejects() {
    let rows = vec![make_row(1, &["a"], &[CompactValue::I64(1)])];
    let mut filters = HashMap::new();
    filters.insert("b".to_string(), json!({"$eq": 1}));
    let result = filter_rows(rows, &filters);
    assert!(result.is_empty());
}

/// $or 组合：任一条件组满足即通过。
#[test]
fn or_combination() {
    let rows = vec![
        make_row(1, &["age"], &[CompactValue::I64(20)]),
        make_row(2, &["age"], &[CompactValue::I64(40)]),
        make_row(3, &["age"], &[CompactValue::I64(60)]),
    ];
    let mut filters = HashMap::new();
    filters.insert(
        "$or".to_string(),
        json!([
            {"age": {"$lt": 25}},
            {"age": {"$gt": 50}}
        ]),
    );
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2);
}

/// $and 组合：所有条件组都满足。
#[test]
fn and_combination() {
    let rows = vec![
        make_row(
            1,
            &["a", "b"],
            &[CompactValue::I64(5), CompactValue::from("x")],
        ),
        make_row(
            2,
            &["a", "b"],
            &[CompactValue::I64(5), CompactValue::from("y")],
        ),
        make_row(
            3,
            &["a", "b"],
            &[CompactValue::I64(10), CompactValue::from("x")],
        ),
    ];
    let mut filters = HashMap::new();
    // 注意：parse_filter 不支持 $eq 算子键，直接用值表示等值匹配
    filters.insert(
        "$and".to_string(),
        json!([
            {"a": {"$gte": 5}},
            {"b": "x"}
        ]),
    );
    let result = filter_rows(rows, &filters);
    // row 1 (a=5,b=x) ✓ 和 row 3 (a=10,b=x) ✓ 都满足
    assert_eq!(result.len(), 2);
}

/// $nor 组合：所有条件组都不满足时通过。
#[test]
fn nor_combination() {
    let rows = vec![
        make_row(1, &["age"], &[CompactValue::I64(20)]),
        make_row(2, &["age"], &[CompactValue::I64(40)]),
    ];
    let mut filters = HashMap::new();
    filters.insert(
        "$nor".to_string(),
        json!([
            {"age": {"$gt": 30}}
        ]),
    );
    let result = filter_rows(rows, &filters);
    // 只有 age=20 不满足 age>30 → 通过
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 1);
}

/// $not 组合：子条件全为真时排除该行。
#[test]
fn not_combination() {
    let rows = vec![
        make_row(1, &["a"], &[CompactValue::I64(5)]),
        make_row(2, &["a"], &[CompactValue::I64(10)]),
    ];
    let mut filters = HashMap::new();
    // parse_logical_object_op 要求 value 内嵌同名 $not 键
    filters.insert("$not".to_string(), json!({"$not": {"a": {"$lt": 8}}}));
    let result = filter_rows(rows, &filters);
    // a=5: $lt(8) 为 true → $not 排除；a=10: $lt(8) 为 false → $not 保留
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 2);
}

/// Regex 过滤通过 regex_cache 路径。
#[test]
fn regex_filter_uses_cache() {
    let rows = vec![
        make_row(1, &["s"], &[CompactValue::from("hello")]),
        make_row(2, &["s"], &[CompactValue::from("world")]),
        make_row(3, &["s"], &[CompactValue::from("help")]),
    ];
    let mut filters = HashMap::new();
    filters.insert("s".to_string(), json!({"$regex": "^hel"}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2); // hello + help
}

/// Between 在 filter_rows 中正确过滤。
#[test]
fn between_in_filter_rows() {
    let rows = vec![
        make_row(1, &["n"], &[CompactValue::I64(3)]),
        make_row(2, &["n"], &[CompactValue::I64(7)]),
        make_row(3, &["n"], &[CompactValue::I64(15)]),
    ];
    let mut filters = HashMap::new();
    filters.insert("n".to_string(), json!({"$between": [1, 10]}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2);
}

/// Like 在 filter_rows 中使用 wildcard_match。
#[test]
fn like_in_filter_rows() {
    let rows = vec![
        make_row(1, &["s"], &[CompactValue::from("Alice")]),
        make_row(2, &["s"], &[CompactValue::from("Bob")]),
        make_row(3, &["s"], &[CompactValue::from("Alice2")]),
    ];
    let mut filters = HashMap::new();
    filters.insert("s".to_string(), json!({"$like": "Alice%"}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2);
}

/// Contains 在 filter_rows 中匹配子串。
#[test]
fn contains_in_filter_rows() {
    let rows = vec![
        make_row(1, &["s"], &[CompactValue::from("hello world")]),
        make_row(2, &["s"], &[CompactValue::from("foo bar")]),
    ];
    let mut filters = HashMap::new();
    filters.insert("s".to_string(), json!({"$contains": "world"}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 1);
}

/// Type 在 filter_rows 中通过 eval_filter_op 委托求值。
#[test]
fn type_in_filter_rows() {
    let rows = vec![
        make_row(1, &["v"], &[CompactValue::I64(42)]),
        make_row(2, &["v"], &[CompactValue::from("text")]),
        make_row(3, &["v"], &[CompactValue::Bool(true)]),
    ];
    let mut filters = HashMap::new();
    filters.insert("v".to_string(), json!({"$type": "number"}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 1);
}

/// Exists(true) 对存在字段始终返回 true。
#[test]
fn exists_true_in_filter_rows() {
    let rows = vec![
        make_row(1, &["a"], &[CompactValue::I64(1)]),
        make_row(2, &["a"], &[CompactValue::Null]),
    ];
    let mut filters = HashMap::new();
    filters.insert("a".to_string(), json!({"$exists": true}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 2);
}

/// Size 在 filter_rows 中检查数组长度。
#[test]
fn size_in_filter_rows() {
    let rows = vec![
        make_row(1, &["arr"], &[CompactValue::Json(json!([1, 2, 3]))]),
        make_row(2, &["arr"], &[CompactValue::Json(json!([1]))]),
    ];
    let mut filters = HashMap::new();
    filters.insert("arr".to_string(), json!({"$size": 3}));
    let result = filter_rows(rows, &filters);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].key, 1);
}

/// U64 值通过 as_f64 路径参与数值比较。
#[test]
fn u64_value_numeric_comparison() {
    let v = CompactValue::U64(100);
    assert!(eval_filter_op(&v, &FilterOp::Gt(50.0)));
    assert!(!eval_filter_op(&v, &FilterOp::Lt(50.0)));
}

/// String（长字符串 >22 字节）参与 Like 匹配。
#[test]
fn long_string_like_match() {
    let long = "this_is_a_very_long_string_exceeding_22_bytes";
    let v = CompactValue::String(long.to_string());
    assert!(eval_filter_op(&v, &FilterOp::Like("this%".to_string())));
}
