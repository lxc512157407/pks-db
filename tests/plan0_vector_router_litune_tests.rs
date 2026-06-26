//! Plan 0 S0.12 — EngineRouter + DotKnobSelector 补测试
//!
//! 覆盖功能点 #81-91（引擎切换/路由策略）+ #152-155（DotKnobSelector）
//! 基准来源：baseline/original/src/storage/vector/engine_router.rs + litune.rs
use pks_db::storage::vector::{
    DistanceMetric, DotKnobSelector, EngineType, RouterConfig, TunableParam, VectorEngineRouter,
};

/// 构造小型测试路由器（dim=16）
fn make_router() -> VectorEngineRouter {
    let config = RouterConfig {
        dim: 16,
        metric: DistanceMetric::L2,
        ivf_pq_threshold: 100,
        gpu_batch_threshold: 32,
        auto_pq_threshold: 50,
        favor_threshold: 20,
        ..Default::default()
    };
    VectorEngineRouter::new(config)
}

// ═══════════════════════════════════════════════════════════
//  EngineRouter 功能点 (#81-91)
// ═══════════════════════════════════════════════════════════

/// 默认引擎为 HNSW
#[test]
fn router_default_engine_is_hnsw() {
    let router = make_router();
    assert_eq!(
        router.active_engine(),
        EngineType::Hnsw,
        "默认引擎应为 Hnsw"
    );
    assert_eq!(
        router.current_engine(),
        EngineType::Hnsw,
        "current_engine 应与 active_engine 一致"
    );
}

/// set_engine 手动切换到 IVF-PQ
#[test]
fn router_set_engine_to_ivfpq() {
    let mut router = make_router();
    router.set_engine(EngineType::IvfPq);
    assert_eq!(
        router.active_engine(),
        EngineType::IvfPq,
        "切换后应为 IvfPq"
    );
}

/// set_engine 切换回 HNSW
#[test]
fn router_set_engine_back_to_hnsw() {
    let mut router = make_router();
    router.set_engine(EngineType::IvfPq);
    router.set_engine(EngineType::Hnsw);
    assert_eq!(router.active_engine(), EngineType::Hnsw);
}

/// hnsw_index() 返回 HNSW 引擎引用
#[test]
fn router_hnsw_index_accessible() {
    let router = make_router();
    let hnsw = router.hnsw_index();
    assert!(hnsw.is_empty(), "新路由器 HNSW 应为空");
}

/// ivf_pq_index() 初始返回 Some（惰性训练）
#[test]
fn router_ivf_pq_index_accessible() {
    let router = make_router();
    let ivf_pq = router.ivf_pq_index();
    assert!(ivf_pq.is_some(), "IVF-PQ 引擎应存在");
}

/// compact() 对空索引不 panic
#[test]
fn router_compact_empty_no_panic() {
    let mut router = make_router();
    let _ = router.compact();
}

/// utune_stats() 返回统计列表（空也不 panic）
#[test]
fn router_utune_stats_no_panic() {
    let router = make_router();
    let stats = router.utune_stats();
    assert!(stats.len() <= 3, "utune_stats 应返回有限条目");
}

// ═══════════════════════════════════════════════════════════
//  DotKnobSelector 功能点 (#152-155)
// ═══════════════════════════════════════════════════════════

/// DotKnobSelector::new() 创建默认选择器
#[test]
fn dotknob_new_initializes_all_params() {
    let selector = DotKnobSelector::new();
    // 默认所有参数同等重要（1.0 > 阈值 0.1）
    let important = selector.important_params();
    assert!(
        important.len() >= 4,
        "新创建的 selector 所有参数应同等重要: {}",
        important.len()
    );
}

/// DotKnobSelector::default() 与 new() 等价
#[test]
fn dotknob_default_equals_new() {
    let s1 = DotKnobSelector::new();
    let s2 = DotKnobSelector::default();
    let r1 = s1.important_params();
    let r2 = s2.important_params();
    assert_eq!(r1.len(), r2.len(), "new() 和 default() 应等价");
}

/// record_observation 不 panic 且累积观测
#[test]
fn dotknob_record_observation_accumulates() {
    let mut selector = DotKnobSelector::new();
    // 记录多次观测不应 panic
    for i in 0..60 {
        selector.record_observation(TunableParam::EfSearch, 100 + i, 1.0 + i as f32 * 0.01);
    }
    // 超过 50 条会自动截断，不应 panic
    let important = selector.important_params();
    assert!(!important.is_empty(), "记录后仍有重要参数");
}

/// record_observation 对所有参数类型都能记录
#[test]
fn dotknob_record_observation_all_param_types() {
    let mut selector = DotKnobSelector::new();
    selector.record_observation(TunableParam::EfSearch, 100, 1.0);
    selector.record_observation(TunableParam::M, 16, 2.0);
    selector.record_observation(TunableParam::Nprobe, 8, 3.0);
    selector.record_observation(TunableParam::PqM, 4, 4.0);
    // 不 panic 即通过
}

/// unimportant_params 初始为空（所有参数默认同等重要）
#[test]
fn dotknob_unimportant_params_empty_initially() {
    let selector = DotKnobSelector::new();
    let unimportant = selector.unimportant_params();
    assert!(
        unimportant.is_empty(),
        "初始状态所有参数同等重要，无不重要参数"
    );
}

/// ranked_params 返回按重要性降序排列
#[test]
fn dotknob_ranked_params_descending_order() {
    let selector = DotKnobSelector::new();
    let ranked = selector.ranked_params();
    assert_eq!(ranked.len(), 4, "应有 4 个参数");
    for i in 1..ranked.len() {
        assert!(
            ranked[i - 1].1 >= ranked[i].1,
            "排名应降序: [{:?}]={:?} >= [{:?}]={:?}",
            ranked[i - 1].0,
            ranked[i - 1].1,
            ranked[i].0,
            ranked[i].1
        );
    }
}

/// is_evaluated 初始为 false
#[test]
fn dotknob_is_evaluated_false_initially() {
    let selector = DotKnobSelector::new();
    assert!(!selector.is_evaluated(), "初始应未完成评估");
}
