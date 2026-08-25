//! src/cache/filter_plan.rs 的 proptest 不变量测试（铁律 16/17）。
//!
//! 与 `filter_plan_cov_tests.rs` 互补：用属性测试验证跨输入的不变量：
//! - 标量值经 prepare_filter 编译为 Eq，且 to_filters_map 原样还原
//! - $gte/$lte 编译为 Range，且 to_filters_map 还原为 {"$gte","$lte"}
//! - 指纹确定性（相同条件两次 prepare 返回相同 id）
//! - to_filters_map 保留字段数
//!
//! 全局缓存按内容指纹寻址，固定 field 名安全（相同内容→相同 plan，无竞态）。

use pks_db::cache::CacheManager;
use pks_db::cache::filter_plan::{FilterOp, FilterPlan};
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;

// F6: filter_plan 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
// P1 优化：更新为返回 Arc<str> 与系统类型一致。
static FP_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn prepare_filter(f: &HashMap<String, serde_json::Value>) -> Arc<str> {
    FP_CM.prepare_filter(f)
}
fn get_filter_plan(id: &str) -> Option<FilterPlan> {
    FP_CM.get_filter_plan(id)
}

// ------------------------------------------------------------------------

fn arb_str() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("a".to_string()),
        Just("hello".to_string()),
        Just("".to_string()),
        Just("zz".to_string()),
    ]
}

/// JSON 标量叶子（非对象）—— 编译路径应落到 Eq(v)。
fn arb_leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i16>().prop_map(|i| Value::from(i as i64)),
        (-1e4f64..1e4f64).prop_map(Value::from),
        arb_str().prop_map(Value::String),
    ]
}

fn single_field_filter(field: &str, v: Value) -> HashMap<String, Value> {
    let mut m = HashMap::new();
    m.insert(field.to_string(), v);
    m
}

// ------------------------------------------------------------------------
// 不变量 1：标量值编译为 Eq，to_filters_map 原样还原
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn scalar_compiles_to_eq_and_round_trips(v in arb_leaf()) {
        // Act
        let id = prepare_filter(&single_field_filter("f_scalar", v.clone()));
        let plan = get_filter_plan(&id).expect("plan 应命中");
        // Assert — 编译为 Eq(自身)
        prop_assert_eq!(
            &plan.filters[0].1,
            &FilterOp::Eq(v.clone()),
            "标量应编译为 Eq(自身)"
        );
        // Assert — to_filters_map 原样还原
        let m = plan.to_filters_map();
        prop_assert_eq!(m.get("f_scalar"), Some(&v), "Eq 应原样还原值");
    }
}

// ------------------------------------------------------------------------
// 不变量 2：$gte/$lte 编译为 Range，且还原为 {"$gte","$lte"}
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn range_compiles_and_round_trips(lo in -1e4f64..1e4f64, hi in -1e4f64..1e4f64) {
        let filters = single_field_filter("f_range", json!({"$gte": lo, "$lte": hi}));
        let id = prepare_filter(&filters);
        let plan = get_filter_plan(&id).expect("plan 应命中");
        prop_assert_eq!(
            &plan.filters[0].1,
            &FilterOp::Range(Value::from(lo), Value::from(hi)),
            "应编译为 Range(lo, hi)"
        );
        let m = plan.to_filters_map();
        prop_assert_eq!(
            m.get("f_range"),
            Some(&json!({"$gte": lo, "$lte": hi})),
            "Range 应还原为 {{$gte,$lte}}"
        );
    }
}

// ------------------------------------------------------------------------
// 不变量 3：指纹确定性 —— 相同条件两次 prepare 返回相同 id
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn prepare_filter_is_deterministic(v in arb_leaf()) {
        let filters = single_field_filter("f_det", v);
        let id1 = prepare_filter(&filters);
        let id2 = prepare_filter(&filters);
        prop_assert_eq!(id1, id2, "相同条件应产生相同指纹");
    }
}

// ------------------------------------------------------------------------
// 不变量 4：to_filters_map 保留字段数
// ------------------------------------------------------------------------

proptest! {
    #[test]
    fn to_filters_map_preserves_field_count(n in 1usize..8) {
        // Arrange — n 个 Eq 字段
        let filters: Vec<(String, FilterOp)> = (0..n)
            .map(|i| (format!("k{i}"), FilterOp::Eq(Value::from(i as i64))))
            .collect();
        let plan = FilterPlan {
            filters,
            fingerprint: "fp_count".into(),
        };
        // Act
        let m = plan.to_filters_map();
        // Assert
        prop_assert_eq!(m.len(), n, "字段数应一致");
    }
}
