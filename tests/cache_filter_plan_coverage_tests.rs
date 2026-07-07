//! src/cache/filter_plan.rs 覆盖率驱动测试（增量）
//!
//! 既有测试文件（4 个）已覆盖绝大多数分支：
//! - `filter_plan_tests.rs` / `cache_filter_plan_tests.rs`：基础 + compile + map + cache
//! - `filter_plan_cov_tests.rs`：分支补全 + 顺序无关 + cache hit
//! - `filter_plan_invariant_tests.rs`：proptest 不变量
//!
//! 本文件补全剩余未覆盖的边界分支：
//! - `prepare_filter` 对空 HashMap 的处理（`compute_filter_fingerprint` 在 0 key 时的输出）
//! - `compile_single_filter` 中 `$in` 非 Array 时 `as_array()` 返回 None → 落入 Eq 分支
//! - `compile_single_filter` 中空 `$in` 数组 → In(vec![])
//! - `compile_single_filter` 中 `$in` 混合 `$gte`（`$gte` 优先）已覆盖，但纯 `$in` +
//!   其他无关 key（如 `$ne`）的 fallthrough 行为
//! - `compute_filter_fingerprint`：键内含特殊字符（`=` 和 `|`）时不影响程序运行（Display 序列化）

use pks_db::cache::filter_plan::{FilterOp, FilterPlan};
use pks_db::cache::CacheManager;
use serde_json::{Value, json};
use std::collections::HashMap;

// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
static FP_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(f: &HashMap<String, serde_json::Value>) -> String {
    FP_CM.prepare_filter(f)
}
fn get_filter_plan(id: &str) -> Option<FilterPlan> {
    FP_CM.get_filter_plan(id)
}

// =========================================================================
// 构造器
// =========================================================================

fn single_field(field: &str, v: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(field.into(), v);
    m
}

// =========================================================================
// 边界 1：空 HashMap（compute_filter_fingerprint 0 个 key）
// =========================================================================

/// 空 filters map 经 prepare_filter 后指纹应为 `"filter:"`（无 parts）。
///
/// 这覆盖 `compute_filter_fingerprint` 的 `parts.join("|")` 在空 Vec 时返回空字符串，
/// 以及 `format!("filter:{}", "")` = `"filter:"`。
#[test]
fn prepare_filter_with_empty_map_produces_bare_prefix_fingerprint() {
    // Arrange — 空filters map
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let id = prepare_filter(&filters);

    // Assert — 指纹仅 "filter:" 前缀，无任何 key=value
    assert_eq!(
        id, "filter:",
        "空 filters map 应产生纯 'filter:' 指纹, 实际: {id}",
    );

    // Assert — 即便空 plan 也可被缓存命中
    let plan = get_filter_plan(&id).expect("空 plan 也应缓存命中");
    assert!(
        plan.filters.is_empty(),
        "空 filters map 编译后应无 filter 条目",
    );
}

/// 空 filters map 重复 prepare 返回同一 id（确定性 + 缓存命中）。
#[test]
fn prepare_filter_empty_map_twice_returns_same_id() {
    // Arrange
    let filters: HashMap<String, Value> = HashMap::new();

    // Act
    let id1 = prepare_filter(&filters);
    let id2 = prepare_filter(&filters);

    // Assert
    assert_eq!(id1, id2, "空 map 重复 prepare 应返回相同 id");
}

// =========================================================================
// 边界 2：compile_single_filter 中 $in 非 Array
// =========================================================================

/// `$in` 字段为非 Array（标量）时，`as_array()` 返回 None，
/// 程序应落入 fallthrough 路径返回 `Eq(整个对象)`。
#[test]
fn compile_in_with_scalar_value_falls_back_to_eq() {
    // Arrange — $in 为标量字符串而非数组
    let filters = single_field("fp_in_scalar", json!({"$in": "not_an_array"}));

    // Act
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");

    // Assert — 因 $in 非数组，落回 Eq 分支，值是整个原对象
    assert_eq!(
        plan.filters[0].1,
        FilterOp::Eq(json!({"$in": "not_an_array"})),
        "$in 非数组时应落入 Eq(原对象)",
    );
}

/// `$in` 字段为 Object（非 Array）时同样落入 Eq。
#[test]
fn compile_in_with_object_value_falls_back_to_eq() {
    // Arrange
    let filters = single_field("fp_in_obj", json!({"$in": {"a": 1}}));

    // Act
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");

    // Assert
    assert_eq!(
        plan.filters[0].1,
        FilterOp::Eq(json!({"$in": {"a": 1}})),
        "$in 为 Object 时应落入 Eq(原对象)",
    );
}

// =========================================================================
// 边界 3：$in 为空数组
// =========================================================================

/// `$in` 为空数组 → 编译为 `In(vec![])`。
#[test]
fn compile_in_empty_array_becomes_in_empty_vec() {
    // Arrange
    let filters = single_field("fp_in_empty", json!({"$in": []}));

    // Act
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");

    // Assert — 空数组合法，编译为 In(empty)
    assert_eq!(
        plan.filters[0].1,
        FilterOp::In(vec![]),
        "空 $in 数组应编译为 In(empty vec)",
    );
}

// =========================================================================
// 边界 4：$in 混合其他无关 key（非 $gte/$lte）
// =========================================================================

/// 对象含 `$in`（数组）和无关 key（如 `$ne`）时，`$in` 仍生效（因 gte/lte 均为 None）。
#[test]
fn compile_in_with_unrelated_key_still_uses_in() {
    // Arrange — $in 数组 + 无关 $ne 字段
    let filters = single_field("fp_in_and_ne", json!({"$in": [1, 2], "$ne": 3}));

    // Act
    let plan = get_filter_plan(&prepare_filter(&filters)).expect("plan 应命中");

    // Assert — $gte/$lte 均缺失 → 进入 $in 分支
    assert_eq!(
        plan.filters[0].1,
        FilterOp::In(vec![Value::from(1), Value::from(2)]),
        "对象含 $in 数组 + 无关 key 时应使用 In",
    );
}

// =========================================================================
// 边界 5：compute_filter_fingerprint 特殊字符
// =========================================================================

/// 字段名/值含 `=` 或 `|` 字符时指纹仍可生成（不影响程序运行）。
/// 这同时覆盖 `format!("{}={}", k, v)` 中 Value Display 对包含特殊字符字符串的处理。
#[test]
fn fingerprint_handles_special_chars_in_keys_and_values() {
    // Arrange — 键值都含 `=` 和 `|`
    let mut filters = HashMap::new();
    filters.insert("a=b|c".into(), json!("x=y|z"));

    // Act
    let id = prepare_filter(&filters);

    // Assert — 指纹可正常生成且唯一标识该 filter（含特殊字符）
    assert!(
        id.starts_with("filter:") && id.contains("a=b|c"),
        "指纹应保留键的特殊字符, 实际: {id}",
    );

    // Assert — 同内容再次 prepare 返回相同指纹（确定性）
    let id2 = prepare_filter(&filters);
    assert_eq!(id, id2, "含特殊字符的指纹应保持确定性");
}

// =========================================================================
// 边界 6：FilterPlan::to_filters_map 单字段 In 空数组
// =========================================================================

/// `to_filters_map` 对 `In(vec![])` 输出空数组 `Value::Array(vec![])`。
#[test]
fn to_filters_map_in_empty_vec_emits_empty_array() {
    // Arrange
    let plan = FilterPlan {
        filters: vec![("role".into(), FilterOp::In(vec![]))],
        fingerprint: "fp_empty_in".into(),
    };

    // Act
    let m = plan.to_filters_map();

    // Assert — 空数组仍为数组类型，长度 0
    let val = m.get("role").expect("role 应存在");
    assert!(
        val.is_array() && val.as_array().unwrap().is_empty(),
        "In(vec![]) 应输出空 Array, 实际: {val}",
    );
}

// =========================================================================
// 注：clear_filter_plan_cache 生命周期测试在 filter_plan_cache_clear_tests.rs
// （独立进程）中已完整覆盖。本文件不调用 clear 以避免并行测试间缓存污染
// （铁律 17：禁止测试间共享可变状态）。
