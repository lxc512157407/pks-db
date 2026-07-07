//! plan_cache 集成测试 — 从 src/cache/plan_cache.rs 迁移（铁律 16）
//!
//! 覆盖 PlanCache<CachedQueryPlan> 实例 API 与全局 PLAN_CACHE 快照。

use pks_db::cache::plan_cache::{CachedQueryPlan, PlanCache};
use pks_db::cache::CacheManager;
use std::collections::HashMap;

// F6: plan_cache 全局 free fn 已移除（实例化到 CacheManager）。
// 用测试专用共享 CacheManager + 同名本地包装函数保持调用不变。
static PC_CM: once_cell::sync::Lazy<CacheManager> =
    once_cell::sync::Lazy::new(CacheManager::with_defaults);
fn get_plan(fp: &str) -> Option<CachedQueryPlan> {
    PC_CM.get_plan(fp)
}
fn put_plan(fp: String, plan: CachedQueryPlan) {
    PC_CM.put_plan(fp, plan);
}

/// 构造一个最小可用的 CachedQueryPlan，避免每个测试重复字段
fn make_plan(tables: Vec<&str>, is_join: bool) -> CachedQueryPlan {
    CachedQueryPlan {
        join_paths: HashMap::new(),
        involved_tables: tables.into_iter().map(String::from).collect(),
        is_join,
        is_pk_equality: false,
        pk_value: None,
    }
}

#[test]
fn plan_cache_insert_and_get() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
    let plan = make_plan(vec!["users"], false);
    cache.insert_plan("fp1".to_string(), plan);
    let got = cache.get_plan("fp1").unwrap();
    assert_eq!(got.involved_tables, vec!["users"]);
    assert!(!got.is_join);
    assert!(cache.get_plan("nonexistent").is_none());
}

#[test]
fn plan_cache_overwrite() {
    let cache = PlanCache::new(64);
    cache.insert_plan("dup".to_string(), make_plan(vec!["t1"], false));
    cache.insert_plan("dup".to_string(), make_plan(vec!["t2"], true));
    let got = cache.get_plan("dup").unwrap();
    assert_eq!(got.involved_tables, vec!["t2"]);
    assert!(got.is_join);
}

#[test]
fn plan_cache_empty() {
    let cache: PlanCache<CachedQueryPlan> = PlanCache::new(64);
    assert_eq!(cache.len(), 0);
    assert!(cache.is_empty());
}

#[test]
fn plan_cache_len_and_is_empty() {
    let cache = PlanCache::new(128);
    assert!(cache.is_empty());
    cache.insert_plan("fp_len".to_string(), make_plan(vec![], false));
    assert!(cache.get_plan("fp_len").is_some());
}

#[test]
fn plan_cache_zero_capacity() {
    let cache = PlanCache::new(0);
    assert!(cache.is_empty());
    cache.insert_plan("zero".to_string(), make_plan(vec![], false));
    let _ = cache.get_plan("zero");
}

#[test]
fn plan_cache_global_put_and_get() {
    let plan = make_plan(vec!["users"], false);
    put_plan("gpc_test".to_string(), plan);
    let got = get_plan("gpc_test");
    assert!(got.is_some());
    assert_eq!(got.unwrap().involved_tables, vec!["users"]);
}
