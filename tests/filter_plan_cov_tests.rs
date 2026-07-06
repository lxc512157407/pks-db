//! src/cache/filter_plan.rs 分支覆盖率集成测试（铁律 16/17）。
//!
//! 补既有 `filter_plan_tests.rs` 未覆盖的分支：
//! - `FilterPlan::to_filters_map` 全 5 分支（Eq/Range/Gt/Lt/In）—— 既有测试 0 覆盖
//! - `compile_single_filter`：Gt(仅 $gte) / Lt(仅 $lte) / In($in 数组) / Range 优先于 In /
//!   空对象(无 $gte/$lte/$in)→Eq(对象) / 非对象→Eq(值)
//! - `get_filter_plan` 未知 id → None
//! - `compute_filter_fingerprint`：与 HashMap 插入顺序无关（key 排序）
//! - `prepare_filter` cache hit 路径（重复调用同 id）
//!
//! **并行安全（铁律 17）**：本文件不调用 `clear_filter_plan_cache`。全局
//! `FILTER_PLAN_CACHE` 是按内容指纹寻址的，每个用例使用唯一 field 名 → 唯一 key，
//! 插入是叠加性的，互不覆盖；故并行线程下 prepare→get 无竞态。破坏性的 clear
//! 生命周期测试隔离在独立文件 `filter_plan_cache_clear_tests.rs`（独立进程）。

use pks_db::cache::filter_plan::{FilterOp, FilterPlan};
use pks_db::cache::CacheManager;
use serde_json::{Value, json};
use std::collections::HashMap;

// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。本文件原测全局缓存语义，
// 故用测试专用共享 CacheManager + 本地同名包装保持原语义（唯一 field 名隔离 key）。
static FILTER_COV_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(filters: &HashMap<String, Value>) -> String {
    FILTER_COV_CM.prepare_filter(filters)
}
fn get_filter_plan(filter_id: &str) -> Option<FilterPlan> {
    FILTER_COV_CM.get_filter_plan(filter_id)
}

// ------------------------------------------------------------------------
// 辅助：直接构造 FilterPlan，隔离测试 to_filters_map（不经全局缓存）
// ------------------------------------------------------------------------

/// 构造单字段 FilterPlan（指纹仅占位，to_filters_map 不依赖它）。
fn plan_with(field: &str, op: FilterOp) -> FilterPlan {
    FilterPlan {
        filters: vec![(field.to_string(), op)],
        fingerprint: format!("fp_{field}"),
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
    let m = plan.to_filters_map();
    // Assert
    assert_eq!(m.len(), 3, "字段数应保留");
    assert!(m.contains_key("a") && m.contains_key("b") && m.contains_key("c"));
}

// ------------------------------------------------------------------------
// 2. compile_single_filter 分支（经 prepare_filter + get_filter_plan）
// ------------------------------------------------------------------------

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
    assert_eq!(
        plan.filters[0].1,
        FilterOp::In(vec![Value::from(1), Value::from(2), Value::from(3)])
    );
}

/// $gte + $lte → Range（精确值，补强既有模糊测试）。
#[test]
fn compile_range_becomes_range_precise() {
    let filters = single_field_filter("score_fp_range", json!({"$gte": 10, "$lte": 20}));
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");
    assert_eq!(
        plan.filters[0].1,
        FilterOp::Range(Value::from(10), Value::from(20))
    );
}

/// 对象但无 $gte/$lte/$in → Eq(整个对象)。
#[test]
fn compile_object_without_ops_becomes_eq_object() {
    let obj = json!({"unknown": 1});
    let filters = single_field_filter("f_fp_emptyobj", obj.clone());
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
    assert_eq!(
        plan.filters[0].1,
        FilterOp::Range(Value::from(1), Value::from(2))
    );
}

// ------------------------------------------------------------------------
// 3. get_filter_plan None 路径
// ------------------------------------------------------------------------

/// 未知 filter_id → None。
#[test]
fn get_filter_plan_unknown_id_returns_none() {
    assert!(get_filter_plan("definitely_unknown_filter_id_xyz_001").is_none());
}

// ------------------------------------------------------------------------
// 4. 指纹顺序无关性（compute_filter_fingerprint 的 key 排序）
// ------------------------------------------------------------------------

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

// ------------------------------------------------------------------------
// 5. prepare_filter cache hit（重复调用同 id，第二次命中缓存）
// ------------------------------------------------------------------------

/// 同一 filters 两次 prepare → 同一 id（第二次走缓存命中分支）。
#[test]
fn prepare_filter_twice_returns_same_id_via_cache_hit() {
    let filters = single_field_filter("cache_hit_fp_unique_001", json!({"$gte": 7}));
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);
    assert_eq!(id1, id2, "重复 prepare 应返回相同 id（缓存命中）");
}

/// prepare 返回的 id 与 plan.fingerprint 一致（指纹即 cache key）。
#[test]
fn prepare_filter_id_equals_plan_fingerprint() {
    let filters = single_field_filter("fp_idcheck_001", json!({"$lte": 5}));
    let id = prepare_filter(&filters);
    let plan = get_filter_plan(&id).expect("plan 应命中");
    assert_eq!(
        id, plan.fingerprint,
        "prepare 返回值应等于 plan.fingerprint"
    );
}
