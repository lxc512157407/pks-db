//! filter_plan 集成测试 — 从 src/cache/filter_plan.rs 迁移（铁律 16）
//!
//! 覆盖 Prepared Filter Plan Cache（OPT-7）的预编译、复用与 FilterOp 编译路径。

use pks_db::cache::filter_plan::FilterOp;
use pks_db::cache::filter_plan::FilterPlan;
use pks_db::cache::CacheManager;
use serde_json::Value;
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
