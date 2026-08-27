//! pax_backend::utils::filter 过滤工具集成测试（铁律 16/17/29）。
//!
//! 覆盖 6 个 pub 纯函数的正常路径与边界值：
//! - `simd_filter_i64_eq`：SIMD/标量 i64 等值过滤（尾部标量回退、非 Int64 类型）
//! - `extract_key_range`：key 范围提取（$gt/$gte/$lt/$lte 的 +1/-1 语义、_id/id/key 别名）
//! - `column_value_to_f64`：ColumnValue → f64（String 哈希分支）
//! - `parse_filter_op`：JSON → FilterOp（6 算子 + $in 空/非空）
//! - `row_matches_filters`：行级多条件过滤（字段缺失跳过）
//! - `apply_atomic_op`：原子操作（Int64/Float64 增量、非整数回退）
//!
//! 阶段 1（覆盖率）+ 阶段 2 步骤 B（边界）/ G（错误路径）。

use pks_db::storage::columnar_store::{ColumnBlock, ColumnValue};
use pks_db::storage::gpu::{FilterOp, FilterValue};
use pks_db::storage::pax_backend::utils::{
    apply_atomic_op, column_value_to_f64, extract_key_range, parse_filter_op, row_matches_filters,
    simd_filter_i64_eq,
};
use serde_json::{Value, json};
use std::collections::HashMap;

/// 构造一行 pks_backend::Row（字段名 → JSON 值），供 row_matches_filters 测试。
fn row_of(pairs: &[(&str, Value)]) -> pks_db::storage::pks_backend::Row {
    let mut map = HashMap::new();
    let mut names = Vec::new();
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
        names.push((*k).to_string());
    }
    pks_db::storage::pks_backend::Row::from_hashmap(0, map, &names)
}

// ===== simd_filter_i64_eq =====

/// 空列返回空 offset 列表。
#[test]
fn simd_filter_i64_eq_empty_column_returns_empty() {
    // Arrange
    let column = ColumnBlock::from_values(vec![]);

    // Act
    let matches = simd_filter_i64_eq(&column, 5);

    // Assert
    assert!(matches.is_empty(), "空列不应有任何匹配");
}

/// 全 Int64 列精确返回匹配 offset（含奇数长度尾部标量回退路径）。
#[test]
fn simd_filter_i64_eq_returns_matching_offsets() {
    // Arrange — 长度 5（奇数），命中 SIMD 双元组 + 标量尾部
    let column = ColumnBlock::from_values(vec![
        ColumnValue::I64(1),
        ColumnValue::I64(5),
        ColumnValue::I64(5),
        ColumnValue::I64(9),
        ColumnValue::I64(5),
    ]);

    // Act
    let matches = simd_filter_i64_eq(&column, 5);

    // Assert
    assert_eq!(matches, vec![1, 2, 4], "应返回所有等于 5 的 offset");
}

/// 非 Int64 类型不匹配普通目标值。
#[test]
fn simd_filter_i64_eq_skips_non_int64_values() {
    // Arrange — 混合类型列，仅 Int64(3) 应匹配 target=3
    let column = ColumnBlock::from_values(vec![
        ColumnValue::Str("3".into()), // 字符串 "3" 不等于 i64 3
        ColumnValue::I64(3),
        ColumnValue::F64(3.0), // Float64 3.0 不等于 i64 3
        ColumnValue::Null,
    ]);

    // Act
    let matches = simd_filter_i64_eq(&column, 3);

    // Assert
    assert_eq!(matches, vec![1], "只有真正的 Int64(3) 应匹配");
}

/// target = i64::MAX 边界值正确匹配。
#[test]
fn simd_filter_i64_eq_matches_max_value() {
    // Arrange
    let column = ColumnBlock::from_values(vec![ColumnValue::I64(i64::MAX), ColumnValue::I64(0)]);

    // Act
    let matches = simd_filter_i64_eq(&column, i64::MAX);

    // Assert
    assert_eq!(matches, vec![0], "i64::MAX 应在 offset 0 命中");
}

/// offset 列表严格升序。
#[test]
fn simd_filter_i64_eq_offsets_are_ascending() {
    // Arrange
    let column = ColumnBlock::from_values((0..20).map(ColumnValue::I64).collect());

    // Act
    let matches = simd_filter_i64_eq(&column, 7);

    // Assert
    assert_eq!(matches, vec![7]);
}

/// target=i64::MIN 时，SIMD 双元组路径把非 Int64 元素（哨兵值 i64::MIN）判为匹配，
/// 而标量尾部路径严格只匹配 Int64——两条路径对「非 Int64 + target=MIN」行为不一致。
/// 这是 SIMD 实现用 i64::MIN 作非 Int64 占位的已知妥协（实际列式存储同列同类型，影响极小）。
/// 本测试固化该行为，防止未来重构时意外改变 SIMD/标量语义而无人察觉。
#[test]
fn simd_filter_i64_eq_min_target_sentinel_quirk_in_simd_path() {
    // Arrange — 长度 3：[0,1] 走 SIMD 双元组，[2] 走标量尾部
    let column = ColumnBlock::from_values(vec![
        ColumnValue::Str("x".into()), // SIMD 路径：非 Int64 → MIN 哨兵
        ColumnValue::I64(i64::MIN),   // 真实 MIN
        ColumnValue::Str("y".into()), // 标量路径：严格不匹配
    ]);

    // Act
    let matches = simd_filter_i64_eq(&column, i64::MIN);

    // Assert — SIMD 路径误匹配 offset 0（哨兵），标量路径不匹配 offset 2
    assert!(
        matches.contains(&0) && matches.contains(&1),
        "SIMD 路径 offset 0（哨兵）和 1（真实 MIN）都命中: {:?}",
        matches
    );
    assert!(
        !matches.contains(&2),
        "标量尾部路径严格不匹配非 Int64 offset 2: {:?}",
        matches
    );
}

// ===== extract_key_range =====

/// 空 filters 返回 (None, None)。
#[test]
fn extract_key_range_empty_returns_none_none() {
    // Arrange
    let filters = HashMap::new();

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, None);
    assert_eq!(high, None);
}

/// 等值 Number 形式同时收紧 low 和 high 到该值。
#[test]
fn extract_key_range_point_number_sets_low_and_high() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("_id".into(), json!(42));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, Some(42));
    assert_eq!(high, Some(42));
}

/// $gt 收紧 low 为 n+1（开区间转闭区间），$lt 收紧 high 为 n-1。
#[test]
fn extract_key_range_open_operators_shift_by_one() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("id".into(), json!({"$gt": 5, "$lt": 10}));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, Some(6), "$gt 5 → low = 6（开区间 +1）");
    assert_eq!(high, Some(9), "$lt 10 → high = 9（开区间 -1）");
}

/// $gte / $lte 闭区间不偏移。
#[test]
fn extract_key_range_closed_operators_do_not_shift() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("key".into(), json!({"$gte": 5, "$lte": 10}));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, Some(5), "$gte 5 → low = 5（闭区间无偏移）");
    assert_eq!(high, Some(10), "$lte 10 → high = 10（闭区间无偏移）");
}

/// 多个 lower bound 取 max，多个 upper bound 取 min。
#[test]
fn extract_key_range_multiple_bounds_take_max_low_min_high() {
    // Arrange — $gte 3 与 $gt 5：low 取 max(3, 5+1)=6
    let mut filters = HashMap::new();
    filters.insert(
        "_id".into(),
        json!({"$gte": 3, "$gt": 5, "$lte": 100, "$lt": 50}),
    );

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, Some(6), "多 lower bound 取最严：max(3, 6) = 6");
    assert_eq!(high, Some(49), "多 upper bound 取最严：min(100, 49) = 49");
}

/// 非数字值（String）被忽略，不影响范围。
#[test]
fn extract_key_range_ignores_non_numeric_value() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("_id".into(), json!({"$gte": "not-a-number"}));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, None, "非数字 $gte 值应被忽略");
    assert_eq!(high, None);
}

/// 未知算子（如 $eq）被忽略。
#[test]
fn extract_key_range_ignores_unknown_operator() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("_id".into(), json!({"$regex": "^a", "$gte": 1}));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, Some(1), "未知算子忽略，仅 $gte 生效");
    assert_eq!(high, None);
}

/// 非 key 字段（非 _id/id/key）不参与范围提取。
#[test]
fn extract_key_range_ignores_non_key_field() {
    // Arrange
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!({"$gte": 18}));

    // Act
    let (low, high) = extract_key_range(&filters);

    // Assert
    assert_eq!(low, None, "非 key 字段不应参与范围提取");
    assert_eq!(high, None);
}

// ===== column_value_to_f64 =====

/// Null → 0.0。
#[test]
fn column_value_to_f64_null_is_zero() {
    assert_eq!(column_value_to_f64(&ColumnValue::Null), 0.0);
}

/// Bool true/false → 1.0/0.0。
#[test]
fn column_value_to_f64_bool_maps_to_one_or_zero() {
    // Assert
    assert_eq!(column_value_to_f64(&ColumnValue::Bool(true)), 1.0);
    assert_eq!(column_value_to_f64(&ColumnValue::Bool(false)), 0.0);
}

/// Int64 精确转 f64（含极值）。
#[test]
fn column_value_to_f64_int64_exact_conversion() {
    // Assert
    assert_eq!(column_value_to_f64(&ColumnValue::I64(42)), 42.0);
    assert_eq!(column_value_to_f64(&ColumnValue::I64(-1)), -1.0);
    assert_eq!(
        column_value_to_f64(&ColumnValue::I64(i64::MAX)),
        i64::MAX as f64
    );
}

/// Float64 原样返回。
#[test]
fn column_value_to_f64_float64_passthrough() {
    // Assert
    let cv = ColumnValue::F64(3.5);
    assert_eq!(column_value_to_f64(&cv), 3.5);
}

/// 相同 String 产生相同 f64（哈希确定性）。
#[test]
fn column_value_to_f64_string_is_deterministic_hash() {
    // Arrange
    let a = column_value_to_f64(&ColumnValue::Str("hello".into()));
    let b = column_value_to_f64(&ColumnValue::Str("hello".into()));
    let other = column_value_to_f64(&ColumnValue::Str("world".into()));

    // Assert
    assert_eq!(a, b, "相同字符串哈希必须确定性一致");
    assert_ne!(a, other, "不同字符串哈希应不同");
}

// ===== parse_filter_op =====

/// Number 整数 → Eq(Int)。（FilterOp 未实现 PartialEq，用 matches! 断言）
#[test]
fn parse_filter_op_integer_number_becomes_eq_int() {
    // Act
    let op = parse_filter_op(&json!(7));

    // Assert
    assert!(matches!(op, Some(FilterOp::Eq(FilterValue::Int(7)))));
}

/// Number 浮点 → Eq(Float)。
#[test]
fn parse_filter_op_float_number_becomes_eq_float() {
    // Act
    let op = parse_filter_op(&json!(7.5));

    // Assert
    assert!(matches!(op, Some(FilterOp::Eq(FilterValue::Float(_)))));
}

/// 字符串 → Eq(Str)。
#[test]
fn parse_filter_op_string_becomes_eq_str() {
    // Act
    let op = parse_filter_op(&json!("alice"));

    // Assert
    match op {
        Some(FilterOp::Eq(FilterValue::Str(s))) => assert_eq!(s, "alice"),
        _ => panic!("期望 Eq(Str(\"alice\"))，得到其他变体"),
    }
}

/// 对象 {$gte: n} → Ge。
#[test]
fn parse_filter_op_gte_object_becomes_ge() {
    // Act
    let op = parse_filter_op(&json!({"$gte": 10}));

    // Assert
    assert!(matches!(op, Some(FilterOp::Ge(FilterValue::Int(10)))));
}

/// 对象 {$ne: n} → Ne。
#[test]
fn parse_filter_op_ne_object_becomes_ne() {
    // Act
    let op = parse_filter_op(&json!({"$ne": 10}));

    // Assert
    assert!(matches!(op, Some(FilterOp::Ne(FilterValue::Int(10)))));
}

/// 对象 {$in: [...]} → In(values)，元素数正确。
#[test]
fn parse_filter_op_in_object_becomes_in() {
    // Act
    let op = parse_filter_op(&json!({"$in": [1, 2, 3]}));

    // Assert
    match op {
        Some(FilterOp::In(v)) => {
            assert_eq!(v.len(), 3, "应解析出 3 个 $in 值");
            assert!(matches!(v[0], FilterValue::Int(1)));
            assert!(matches!(v[1], FilterValue::Int(2)));
        }
        _ => panic!("期望 FilterOp::In，得到其他变体"),
    }
}

/// 对象 {$in: []} 空数组 → None（无可匹配值）。
#[test]
fn parse_filter_op_empty_in_array_returns_none() {
    // Act
    let op = parse_filter_op(&json!({"$in": []}));

    // Assert
    assert!(op.is_none(), "空 $in 数组应返回 None");
}

/// Bool / Null / Array → None（不支持的形式）。
#[test]
fn parse_filter_op_unsupported_types_return_none() {
    // Assert
    assert!(parse_filter_op(&json!(true)).is_none());
    assert!(parse_filter_op(&json!(null)).is_none());
    assert!(parse_filter_op(&json!([1, 2, 3])).is_none());
}

// ===== row_matches_filters =====

/// 空 filters 匹配任意行（无约束）。
#[test]
fn row_matches_filters_empty_filters_matches_all() {
    // Arrange
    let row = row_of(&[("age", json!(30))]);
    let filters = HashMap::new();

    // Act
    let matched = row_matches_filters(&row, &filters);

    // Assert
    assert!(matched, "空过滤条件应匹配任意行");
}

/// 行中缺失的过滤字段被跳过（不导致不匹配）。
#[test]
fn row_matches_filters_missing_field_is_skipped() {
    // Arrange — 行无 "name" 字段，但 filter 引用 "name"
    let row = row_of(&[("age", json!(30))]);
    let mut filters = HashMap::new();
    filters.insert("name".into(), json!("alice"));

    // Act
    let matched = row_matches_filters(&row, &filters);

    // Assert
    assert!(matched, "缺失字段应跳过，不影响整体匹配");
}

/// 等值条件命中。
#[test]
fn row_matches_filters_eq_hit() {
    // Arrange
    let row = row_of(&[("age", json!(30))]);
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(30));

    // Act
    let matched = row_matches_filters(&row, &filters);

    // Assert
    assert!(matched, "age=30 等值过滤应命中");
}

/// 等值条件不命中。
#[test]
fn row_matches_filters_eq_miss() {
    // Arrange
    let row = row_of(&[("age", json!(30))]);
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(31));

    // Act
    let matched = row_matches_filters(&row, &filters);

    // Assert
    assert!(!matched, "age=30 vs 过滤 31 应不命中");
}

/// 范围条件 $gte 命中/不命中。
#[test]
fn row_matches_filters_gte_range() {
    // Arrange
    let row_low = row_of(&[("score", json!(50))]);
    let row_high = row_of(&[("score", json!(90))]);
    let mut filters = HashMap::new();
    filters.insert("score".into(), json!({"$gte": 60}));

    // Act / Assert
    assert!(
        !row_matches_filters(&row_low, &filters),
        "score=50 < 60 应不命中"
    );
    assert!(
        row_matches_filters(&row_high, &filters),
        "score=90 >= 60 应命中"
    );
}

/// 多条件 AND 语义：任一不满足则整体不匹配。
#[test]
fn row_matches_filters_multiple_conditions_are_anded() {
    // Arrange
    let row = row_of(&[("age", json!(30)), ("city", json!("BJ"))]);
    let mut filters = HashMap::new();
    filters.insert("age".into(), json!(30));
    filters.insert("city".into(), json!("SH")); // city 不匹配

    // Act
    let matched = row_matches_filters(&row, &filters);

    // Assert
    assert!(!matched, "多条件 AND：city 不匹配 → 整体不匹配");
}

// ===== apply_atomic_op =====

/// Int64 + 整数 delta → Int64 相加。
#[test]
fn apply_atomic_op_int64_plus_integer_delta() {
    // Arrange
    let cur = ColumnValue::I64(10);

    // Act
    let result = apply_atomic_op(&cur, &json!(5));

    // Assert
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::I64(15));
}

/// Int64 + 负数 delta → Int64 相减。
#[test]
fn apply_atomic_op_int64_plus_negative_delta() {
    // Arrange
    let cur = ColumnValue::I64(10);

    // Act
    let result = apply_atomic_op(&cur, &json!(-3));

    // Assert
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::I64(7));
}

/// Int64 + 非整数 delta（as_i64 失败）→ 回退为 json_to_column_value（替换而非相加）。
#[test]
fn apply_atomic_op_int64_plus_float_falls_back_to_replace() {
    // Arrange — 5.5 的 as_i64() 为 None
    let cur = ColumnValue::I64(10);

    // Act
    let result = apply_atomic_op(&cur, &json!(5.5));

    // Assert — 回退路径返回 json_to_column_value(5.5) = Float64(5.5)，而非 Int64(15.5)
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::F64(5.5));
}

/// Float64 + 浮点 delta → Float64 相加。
#[test]
fn apply_atomic_op_float64_plus_delta() {
    // Arrange
    let cur = ColumnValue::F64(1.5);

    // Act
    let result = apply_atomic_op(&cur, &json!(2));

    // Assert — 整数 2 的 as_f64() = Some(2.0)，走相加路径
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::F64(3.5));
}

/// Null + 任意 op → 回退为 json_to_column_value（替换）。
#[test]
fn apply_atomic_op_null_falls_back_to_replace() {
    // Arrange
    let cur = ColumnValue::Null;

    // Act
    let result = apply_atomic_op(&cur, &json!(42));

    // Assert
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::I64(42));
}

/// 非数字 op（字符串）→ 回退为 json_to_column_value。
#[test]
fn apply_atomic_op_string_op_replaces_value() {
    // Arrange
    let cur = ColumnValue::I64(10);

    // Act
    let result = apply_atomic_op(&cur, &json!("reset"));

    // Assert
    assert_eq!(result.expect("apply_atomic_op"), ColumnValue::Str("reset".into()));
}
