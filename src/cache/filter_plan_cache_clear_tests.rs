//! src/cache/filter_plan.rs 的 clear_filter_plan_cache 生命周期测试。
//!
//! **为何独立成文件**：`clear_filter_plan_cache()` 清空全局 `FILTER_PLAN_CACHE`，
//! 是破坏性全局操作。每个 tests/*.rs 是独立进程、独立的全局静态缓存，故把 clear
//! 测试隔离在此文件，绝不会污染 `filter_plan_cov_tests.rs` 等并行测试（铁律 17）。
//! 本文件仅 1 个测试，进程内无并行 peer，亦无 clear 竞态。

use crate::cache::CacheManager;
use crate::cache::filter_plan::FilterPlan;
use serde_json::json;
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
fn clear_filter_plan_cache() {
    FP_CM.clear_filter_plans();
}

/// clear 移除已 prepare 的 plan；重新 prepare 后可再次命中（id 不变）。
#[test]
fn clear_filter_plan_cache_lifecycle() {
    // Arrange — 清空起点，prepare 一个唯一 plan
    clear_filter_plan_cache();
    let mut filters = HashMap::new();
    filters.insert("clear_lifecycle_unique_001".into(), json!({"$gte": 1}));
    let id = prepare_filter(&filters);

    // Assert-1 — prepare 后应命中
    assert!(get_filter_plan(&id).is_some(), "prepare 后 plan 应可获取");

    // Act — 清空全部过滤计划缓存
    clear_filter_plan_cache();

    // Assert-2 — 清空后该 plan 应缺失
    assert!(get_filter_plan(&id).is_none(), "clear 后 plan 应被移除");

    // Act-2 — 重新 prepare（验证 clear 后缓存可重新填充）
    let id2 = prepare_filter(&filters);

    // Assert-3 — 重新 prepare 返回相同 id（指纹确定性），且再次命中
    assert_eq!(id, id2, "重新 prepare 应返回相同 id");
    assert!(get_filter_plan(&id2).is_some(), "重新 prepare 后应再次命中");
}
