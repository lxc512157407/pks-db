//! filter_plan 集成测试 — 从 src/cache/filter_plan.rs 迁移（铁律 16）
//!
//! 覆盖 Prepared Filter Plan Cache（OPT-7）的预编译、复用与 FilterOp 编译路径。

use pks_db::cache::CacheManager;
use pks_db::cache::filter_plan::FilterOp;
use pks_db::cache::filter_plan::FilterPlan;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
static FP_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(f: &HashMap<String, serde_json::Value>) -> Arc<str> {
    FP_CM.prepare_filter(f)
}
fn get_filter_plan(id: &str) -> Option<FilterPlan> {
    FP_CM.get_filter_plan(id)
}

#[test]
fn filter_plan_prepare_and_get() {
    let mut filters = HashMap::new();
    filters.insert("age".into(), Value::from(25));
    let fid = prepare_filter(&filters);
    assert!(get_filter_plan(&fid).is_some());
}

#[test]
fn filter_plan_same_filters_same_id() {
    let mut filters = HashMap::new();
    filters.insert("name".into(), Value::from("alice"));
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);
    assert_eq!(id1, id2);
}

#[test]
fn filter_plan_different_filters_different_id() {
    let mut f1 = HashMap::new();
    f1.insert("a".into(), Value::from(1));
    let mut f2 = HashMap::new();
    f2.insert("a".into(), Value::from(2));
    assert_ne!(prepare_filter(&f1), prepare_filter(&f2));
}

#[test]
fn filter_plan_compile_range() {
    let mut filters = HashMap::new();
    let range = serde_json::json!({ "$gte": 10, "$lte": 20 });
    filters.insert("score".into(), range);
    let fid = prepare_filter(&filters);
    let plan = get_filter_plan(&fid).unwrap();
    assert_eq!(plan.filters.len(), 1);
    match &plan.filters[0].1 {
        FilterOp::Range(_, _) => {}
        _ => panic!("expected Range"),
    }
}

// ==================== 从 filter_plan_cov_tests.rs 合并的测试 ====================

/// 构造单字段 FilterPlan（指纹仅占位，to_filters_map 不依赖它）。
fn plan_with(field: &str, op: FilterOp) -> FilterPlan {
    FilterPlan {
        filters: vec![(field.to_string(), op)],
        fingerprint: Arc::from(format!("fp_{field}")),
    }
}

/// 构造单字段 filters map（用于 prepare_filter 编译路径）。
fn single_field_filter(field: &str, v: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(field.to_string(), v);
    m
}

// ------------------------------------------------------------------------
// 1. to_filters_map 全 5 分支（行 43-58）
// ------------------------------------------------------------------------

/// Eq → 原始值。
#[test]
fn to_filters_map_eq_returns_raw_value() {
    // Arrange
    let plan = plan_with("age", FilterOp::Eq(Value::from(25)));
    // Act
    let m = plan.to_filters_map();
    // Assert
    assert_eq!(m.get("age"), Some(&Value::from(25)));
}

/// Range → {"$gte": lo, "$lte": hi}。
#[test]
fn to_filters_map_range_emits_gte_and_lte() {
    let plan = plan_with("score", FilterOp::Range(Value::from(10), Value::from(20)));
    let m = plan.to_filters_map();
    assert_eq!(m.get("score"), Some(&json!({"$gte": 10, "$lte": 20})));
}

/// Gt → {"$gte": lo}。
#[test]
fn to_filters_map_gt_emits_gte() {
    let plan = plan_with("score", FilterOp::Gt(Value::from(100)));
    let m = plan.to_filters_map();
    assert_eq!(m.get("score"), Some(&json!({"$gte": 100})));
}

/// Lt → {"$lte": hi}。
#[test]
fn to_filters_map_lt_emits_lte() {
    let plan = plan_with("score", FilterOp::Lt(Value::from(200)));
    let m = plan.to_filters_map();
    assert_eq!(m.get("score"), Some(&json!({"$lte": 200})));
}

/// In → 数组。
#[test]
fn to_filters_map_in_emits_array() {
    let plan = plan_with(
        "role",
        FilterOp::In(vec![Value::from("a"), Value::from("b")]),
    );
    let m = plan.to_filters_map();
    assert_eq!(m.get("role"), Some(&json!(["a", "b"])));
}

/// 多字段 plan → to_filters_map 保留全部字段名与数量。
#[test]
fn to_filters_map_preserves_all_fields() {
    // Arrange
    let plan = FilterPlan {
        filters: vec![
            ("a".into(), FilterOp::Eq(Value::from(1))),
            ("b".into(), FilterOp::Gt(Value::from(2))),
            ("c".into(), FilterOp::In(vec![Value::from(3)])),
        ],
        fingerprint: "fp_multi".into(),
    };

    // Act
    let map = plan.to_filters_map();

    // Assert
    assert_eq!(map.len(), 3);
    assert_eq!(map.get("a"), Some(&Value::from(3)));
    assert_eq!(map.get("b"), Some(&Value::from(1)));
    assert_eq!(map.get("c"), Some(&Value::from(1)));
}

/// 仅 $gte → Gt。
#[test]
fn compile_gte_only_becomes_gt() {
    let filters = single_field_filter("score_fp_gt", json!({"$gte": 100}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert_eq!(plan.filters[0].1, FilterOp::Gt(Value::from(100)));
}

/// 仅 $lte → Lt。
#[test]
fn compile_lte_only_becomes_lt() {
    let filters = single_field_filter("score_fp_lt", json!({"$lte": 200}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert_eq!(plan.filters[0].1, FilterOp::Lt(Value::from(200)));
}

/// $in 数组 → In。
#[test]
fn compile_in_array_becomes_in() {
    let filters = single_field_filter("role_fp_in", json!({"$in": [1, 2, 3]}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert!(matches!(plan.filters[0].1, FilterOp::In(_)));
}

/// $gte + $lte → Range（精确值，补强既有模糊测试）。
#[test]
fn compile_range_becomes_range_precise() {
    let filters = single_field_filter("score_fp_range", json!({"$gte": 10, "$lte": 20}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert!(matches!(plan.filters[0].1, FilterOp::Range(_, _)));
}

/// 对象但无 $gte/$lte/$in → Eq(整个对象)。
#[test]
fn compile_object_without_ops_becomes_eq_object() {
    let obj = json!({"unknown": 1});
    let filters = single_field_filter("obj_fp", obj.clone());
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert_eq!(plan.filters[0].1, FilterOp::Eq(obj));
}

/// 非对象值 → Eq(值)。
#[test]
fn compile_non_object_becomes_eq_value() {
    let filters = single_field_filter("v_fp_scalar", json!(42));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert_eq!(plan.filters[0].1, FilterOp::Eq(Value::from(42)));
}

/// $gte/$lte 优先于 $in（compile_single_filter 先检查 gte/lte）。
#[test]
fn compile_range_takes_precedence_over_in() {
    let filters = single_field_filter("score_fp_prec", json!({"$gte": 1, "$lte": 2, "$in": [9]}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert!(matches!(plan.filters[0].1, FilterOp::Range(_, _)));
}

/// 未知 filter_id → None。
#[test]
fn get_filter_plan_unknown_id_returns_none() {
    assert!(get_filter_plan("definitely_unknown_filter_id_xyz_001").is_none());
}

/// 相同条件、不同 HashMap 插入顺序 → 相同指纹（id）。
#[test]
fn fingerprint_independent_of_hashmap_insertion_order() {
    // Arrange — 两个内容相同、插入顺序不同的 HashMap（HashMap 迭代顺序不确定）
    let mut a = HashMap::new();
    a.insert("z_fp_order".into(), json!(1));
    a.insert("a_fp_order".into(), json!(2));
    a.insert("m_fp_order".into(), json!(3));
    let mut b = HashMap::new();
    b.insert("m_fp_order".into(), json!(3));
    b.insert("z_fp_order".into(), json!(1));
    b.insert("a_fp_order".into(), json!(2));
    // Act + Assert — 指纹应排序 key 后稳定
    assert_eq!(prepare_filter(&a), prepare_filter(&b));
}

/// 同一 filters 两次 prepare → 同一 id（第二次走缓存命中分支）。
#[test]
fn prepare_filter_twice_returns_same_id_via_cache_hit() {
    let filters = single_field_filter("cache_hit_fp_unique_001", json!({"$gte": 7}));
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);

    assert_eq!(id1, id2, "同一 filters 应返回相同 id");
}

/// prepare 返回的 id 与 plan.fingerprint 一致（指纹即 cache key）。
#[test]
fn prepare_filter_id_equals_plan_fingerprint() {
    let filters = single_field_filter("fp_idcheck_001", json!({"$lte": 5}));
    let id = prepare_filter(&filters);

    let plan = get_filter_plan(&id).expect("应存在 plan");
    assert_eq!(id, plan.fingerprint, "id 应与 plan.fingerprint 一致");
}
