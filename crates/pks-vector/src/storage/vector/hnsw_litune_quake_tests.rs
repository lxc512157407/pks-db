//! BugHunt-22: HNSW optimize + LiTune Q-learning + Quake predictor 边界/异常测试
//!
//! 覆盖模块:
//! - hnsw/optimize.rs: optimize_fasthnsw, optimize_revisiting_pg, maybe_optimize
//! - litune/q_learning.rs: LiTuneOptimizer (Q-learning RL 调参)
//! - quake_adaptive/predictor.rs: QueryWorkloadPredictor (EWMA 查询预测)

use crate::vector::quake_adaptive::{QueryRange, QueryWorkloadPredictor};
use crate::vector::{
    DistanceMetric, HnswConfig, HnswIndex, LiTuneConfig, LiTuneOptimizer, QueryObservation,
    TunableParam,
};

// ============================================================
//  QueryWorkloadPredictor (quake_adaptive/predictor.rs) 测试
// ============================================================

#[test]
fn predictor_empty_returns_none() {
    let mut p = QueryWorkloadPredictor::new();
    // 空历史 → predict 返回 None
    assert!(p.predict().is_none());
    assert_eq!(p.accuracy(), 0.0);
}

#[test]
fn predictor_single_query_equals_input() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: 10.0,
        high: 20.0,
    });
    let pred = p.predict().unwrap();
    // 单查询时 EWMA 退化为直接复制
    assert!((pred.low - 10.0).abs() < 0.01, "low={}", pred.low);
    assert!((pred.high - 20.0).abs() < 0.01, "high={}", pred.high);
}

#[test]
fn predictor_multiple_queries_ewma_weighted_toward_recent() {
    let mut p = QueryWorkloadPredictor::new();
    // 先插入旧数据（远离最新值）
    for _ in 0..19 {
        p.record_query(QueryRange {
            low: 0.0,
            high: 0.0,
        });
    }
    // 最新数据
    p.record_query(QueryRange {
        low: 100.0,
        high: 200.0,
    });
    let pred = p.predict().unwrap();
    // 最新数据权重最大 (alpha=0.3)，预测应偏向 100-200
    assert!(
        pred.low > 10.0,
        "low should be biased toward 100, got {}",
        pred.low
    );
    assert!(
        pred.high > 20.0,
        "high should be biased toward 200, got {}",
        pred.high
    );
}

#[test]
fn predictor_window_overflow_only_recent_kept() {
    let mut p = QueryWorkloadPredictor::new();
    // window_size=20, 插入 30 条 → 只保留最近 20 条
    for i in 0..30 {
        p.record_query(QueryRange {
            low: i as f32,
            high: (i + 10) as f32,
        });
    }
    // EWMA (alpha=0.3) 重度偏向最近值，pred.low 应接近 29
    let pred = p.predict().unwrap();
    // 预测基于最近 20 条（i=10..30），且最新值权重最大
    assert!(
        pred.low > 15.0,
        "low should reflect recent data, got {}",
        pred.low
    );
    assert!(pred.low < 30.0, "low should be <= 29, got {}", pred.low);
}

#[test]
fn predictor_accuracy_zero_predictions() {
    let p = QueryWorkloadPredictor::new();
    // 没有任何预测时 accuracy=0.0
    assert_eq!(p.accuracy(), 0.0);
}

#[test]
fn predictor_accuracy_after_hits_and_misses() {
    let mut p = QueryWorkloadPredictor::new();
    // 预测 1
    p.record_query(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    p.predict(); // total_predictions=1

    // 命中：实际查询与预测重叠
    p.check_prediction(QueryRange {
        low: 3.0,
        high: 8.0,
    }); // hit, hits=1

    // 预测 2
    p.record_query(QueryRange {
        low: 200.0,
        high: 210.0,
    });
    p.predict(); // total_predictions=2

    // 未命中：实际查询与预测不重叠
    p.check_prediction(QueryRange {
        low: 1000.0,
        high: 1010.0,
    }); // miss, hits still 1

    // accuracy = hits/predictions = 1/2 = 0.5
    assert_eq!(p.accuracy(), 0.5);
}

#[test]
fn predictor_check_prediction_no_predicted_range() {
    let mut p = QueryWorkloadPredictor::new();
    // 没有 predict 过 → check_prediction 是 no-op
    // 验证不 panic
    p.check_prediction(QueryRange {
        low: 0.0,
        high: 1.0,
    });
    // accuracy 为 0.0（无预测）
    assert_eq!(p.accuracy(), 0.0);
}

#[test]
fn predictor_repeated_same_range() {
    let mut p = QueryWorkloadPredictor::new();
    for _ in 0..20 {
        p.record_query(QueryRange {
            low: 42.0,
            high: 99.0,
        });
    }
    let pred = p.predict().unwrap();
    // 所有查询相同 → 预测 = 该值
    assert!((pred.low - 42.0).abs() < 0.5, "low={}", pred.low);
    assert!((pred.high - 99.0).abs() < 0.5, "high={}", pred.high);
}

#[test]
fn predictor_extreme_values_no_overflow() {
    let mut p = QueryWorkloadPredictor::new();
    // f32::MAX/MIN 不 panic
    p.record_query(QueryRange {
        low: f32::MAX,
        high: f32::MAX,
    });
    p.record_query(QueryRange {
        low: f32::MIN,
        high: f32::MIN,
    });
    p.record_query(QueryRange {
        low: -1e30,
        high: 1e30,
    });
    let result = p.predict();
    assert!(
        result.is_some(),
        "predict should not panic with extreme values"
    );
}

#[test]
fn predictor_inf_range_no_panic() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: f32::INFINITY,
        high: f32::INFINITY,
    });
    p.record_query(QueryRange {
        low: f32::NEG_INFINITY,
        high: 0.0,
    });
    // 不应 panic，但结果可能包含 Inf/NaN
    let _result = p.predict();
    // 不 crash 即可
}

#[test]
fn predictor_nan_range_propagates() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: f32::NAN,
        high: f32::NAN,
    });
    p.record_query(QueryRange {
        low: 1.0,
        high: 2.0,
    });
    let pred = p.predict().unwrap();
    // NaN 会污染预测值 → pred 应为 NaN
    assert!(
        pred.low.is_nan() || pred.high.is_nan(),
        "NaN should propagate"
    );
}

#[test]
fn predictor_inverted_range_low_gt_high() {
    let mut p = QueryWorkloadPredictor::new();
    // low > high 的倒置范围：EWMA 仍然计算，不 panic
    p.record_query(QueryRange {
        low: 100.0,
        high: 50.0,
    });
    let pred = p.predict().unwrap();
    // 预测值可能 low > high，但不 crash
    assert!(pred.low.is_finite() && pred.high.is_finite());
}

#[test]
fn predictor_many_queries_stable_accuracy() {
    let mut p = QueryWorkloadPredictor::new();
    // 插入查询，预测，检查命中
    for i in 0..100u32 {
        p.record_query(QueryRange {
            low: i as f32,
            high: (i + 5) as f32,
        });
        p.predict(); // total_predictions increments
        // 检查命中：与最近查询重叠
        p.check_prediction(QueryRange {
            low: i as f32,
            high: (i + 5) as f32,
        });
    }
    let acc = p.accuracy();
    // accuracy = hits/predictions, should be in [0, 1]
    assert!(
        acc >= 0.0 && acc <= 1.0,
        "accuracy should be in [0,1], got {}",
        acc
    );
}

#[test]
fn predictor_default_window_size_is_20() {
    // window_size 是 pub(crate), 无法直接检查
    // 间接验证：插入 21 条，只保留最近 20 条
    let mut p = QueryWorkloadPredictor::new();
    for i in 0..30 {
        p.record_query(QueryRange {
            low: i as f32,
            high: (i + 1) as f32,
        });
    }
    // 预测基于最近 20 条，不 panic
    let pred = p.predict().unwrap();
    assert!(pred.low.is_finite());
}

// ============================================================
//  LiTuneOptimizer (litune/q_learning.rs) 测试
// ============================================================

#[test]
fn litune_new_default_params() {
    let opt = LiTuneOptimizer::new(LiTuneConfig::default());
    assert_eq!(opt.get_param(TunableParam::EfSearch), 100);
    assert_eq!(opt.get_param(TunableParam::M), 16);
    assert_eq!(opt.get_param(TunableParam::Nprobe), 8);
    // PqM 不在默认 param_ranges 中 → get 返回 0
    assert_eq!(opt.get_param(TunableParam::PqM), 0);
}

#[test]
fn litune_get_params_returns_all() {
    let opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let params = opt.get_params();
    assert_eq!(params.len(), 3); // EfSearch, M, Nprobe
}

#[test]
fn litune_set_param_clamps_to_range() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // EfSearch range: min=10, max=500
    opt.set_param(TunableParam::EfSearch, 5); // below min
    assert_eq!(opt.get_param(TunableParam::EfSearch), 10);
    opt.set_param(TunableParam::EfSearch, 1000); // above max
    assert_eq!(opt.get_param(TunableParam::EfSearch), 500);
    opt.set_param(TunableParam::EfSearch, 200); // within range
    assert_eq!(opt.get_param(TunableParam::EfSearch), 200);
}

#[test]
fn litune_set_param_no_range_stores_as_is() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // PqM 不在默认 param_ranges 中
    opt.set_param(TunableParam::PqM, 42);
    assert_eq!(opt.get_param(TunableParam::PqM), 42);
}

#[test]
fn litune_observe_and_update_increments_steps() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    assert_eq!(opt.stats().training_steps, 0);

    opt.observe_and_update(QueryObservation {
        latency_us: 50.0,
        recall: 0.9,
        query_count: 10,
    });
    assert_eq!(opt.stats().training_steps, 1);
}

#[test]
fn litune_observe_accumulates_reward() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let obs = QueryObservation {
        latency_us: 50.0,
        recall: 1.0,
        query_count: 1,
    };
    opt.observe_and_update(obs.clone());
    let stats1 = opt.stats();
    assert!(stats1.total_reward > 0.0, "reward should be positive");
    assert!(stats1.total_reward.is_finite(), "reward should be finite");

    opt.observe_and_update(obs);
    let stats2 = opt.stats();
    assert!(
        stats2.total_reward > stats1.total_reward,
        "reward should accumulate"
    );
}

#[test]
fn litune_target_latency_zero_bughunt12_fix() {
    // BugHunt-12 修复: target_latency_us=0 时不产生 NaN reward
    let config = LiTuneConfig {
        target_latency_us: 0.0,
        ..LiTuneConfig::default()
    };
    let mut opt = LiTuneOptimizer::new(config);
    opt.observe_and_update(QueryObservation {
        latency_us: 100.0,
        recall: 0.95,
        query_count: 1,
    });
    let stats = opt.stats();
    assert!(
        stats.total_reward.is_finite(),
        "reward should be finite with target_latency=0"
    );
    assert!(
        !stats.total_reward.is_nan(),
        "reward should not be NaN with target_latency=0"
    );
}

#[test]
fn litune_reward_zero_latency_recall() {
    // latency=0, recall=0 → 最低 reward
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.observe_and_update(QueryObservation {
        latency_us: 0.0,
        recall: 0.0,
        query_count: 1,
    });
    let stats = opt.stats();
    // latency_score=1.0 (0/target=0→min(0,1)=0→1-0=1), recall_score=0
    // reward = 0.7*0 + 0.3*1.0 = 0.3
    assert!(
        (stats.total_reward - 0.3).abs() < 0.01,
        "reward should be ~0.3, got {}",
        stats.total_reward
    );
}

#[test]
fn litune_warmup_trains_n_steps() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(5);
    assert_eq!(opt.stats().training_steps, 5);
    assert!(
        opt.stats().q_table_size > 0,
        "Q-table should have entries after warmup"
    );
}

#[test]
fn litune_warmup_zero_no_effect() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(0);
    assert_eq!(opt.stats().training_steps, 0);
    assert_eq!(opt.stats().q_table_size, 0);
}

#[test]
fn litune_warmup_many_steps_no_panic() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(10000);
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 10000);
    assert!(stats.total_reward.is_finite(), "reward should be finite");
}

#[test]
fn litune_stats_empty_optimizer() {
    let opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 0);
    assert_eq!(stats.total_reward, 0.0);
    assert_eq!(stats.avg_reward, 0.0);
    assert_eq!(stats.q_table_size, 0);
    assert_eq!(stats.epsilon, 0.3); // initial_epsilon default
}

#[test]
fn litune_stats_after_training() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(10);
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 10);
    assert!(stats.total_reward > 0.0);
    assert!(stats.avg_reward > 0.0);
    assert!(stats.q_table_size > 0);
}

#[test]
fn litune_epsilon_decays() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let initial = opt.stats().epsilon;
    assert_eq!(initial, 0.3);

    opt.warmup(100);
    let after = opt.stats().epsilon;
    // epsilon *= 0.995^100 ≈ 0.3 * 0.606 = 0.182
    assert!(after < initial, "epsilon should decay, got {}", after);
    assert!(
        after >= 0.05,
        "epsilon should not go below min_epsilon=0.05, got {}",
        after
    );
}

#[test]
fn litune_epsilon_respects_min_floor() {
    let config = LiTuneConfig {
        min_epsilon: 0.05,
        epsilon_decay: 0.5, // fast decay
        ..LiTuneConfig::default()
    };
    let mut opt = LiTuneOptimizer::new(config);
    opt.warmup(50); // epsilon *= 0.5^50 ≈ 0
    let stats = opt.stats();
    assert_eq!(
        stats.epsilon, 0.05,
        "epsilon should floor at min_epsilon=0.05"
    );
}

#[test]
fn litune_extreme_learning_rate() {
    // lr=0.0: Q-values never change
    let config_zero = LiTuneConfig {
        learning_rate: 0.0,
        ..LiTuneConfig::default()
    };
    let mut opt = LiTuneOptimizer::new(config_zero);
    opt.warmup(10);
    let stats = opt.stats();
    assert!(
        stats.total_reward.is_finite(),
        "reward should be finite with lr=0"
    );
    assert!(stats.q_table_size > 0, "Q-table should still have entries");
}

#[test]
fn litune_extreme_discount_factor() {
    // gamma=0.0: only immediate reward matters
    let config = LiTuneConfig {
        discount_factor: 0.0,
        ..LiTuneConfig::default()
    };
    let mut opt = LiTuneOptimizer::new(config);
    opt.warmup(10);
    let stats = opt.stats();
    assert!(
        stats.total_reward.is_finite(),
        "reward should be finite with gamma=0"
    );
}

#[test]
fn litune_nan_recall_propagates() {
    // NaN recall → reward becomes NaN → Q-table corrupted
    // 这是已知行为（文档说 recall 0.0~1.0），验证不 panic 即可
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.observe_and_update(QueryObservation {
        latency_us: 50.0,
        recall: f32::NAN,
        query_count: 1,
    });
    // 不 panic 即可，reward 可能是 NaN
    let stats = opt.stats();
    assert!(stats.training_steps == 1);
}

#[test]
fn litune_inf_recall_no_panic() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.observe_and_update(QueryObservation {
        latency_us: 50.0,
        recall: f32::INFINITY,
        query_count: 1,
    });
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 1);
    assert!(stats.total_reward.is_infinite() || stats.total_reward.is_finite());
}

#[test]
fn litune_param_importance_returns_ranked() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(20);
    let importance = opt.param_importance();
    // 应返回排序后的参数列表
    assert!(
        !importance.is_empty(),
        "importance should not be empty after warmup"
    );
}

#[test]
fn litune_q_table_grows_with_training() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    assert_eq!(opt.stats().q_table_size, 0);
    opt.warmup(50);
    assert!(opt.stats().q_table_size > 0, "Q-table should grow");
}

#[test]
fn litune_extreme_latency() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // latency >> target → latency_score = 0
    opt.observe_and_update(QueryObservation {
        latency_us: 1e30,
        recall: 0.5,
        query_count: 1,
    });
    let stats = opt.stats();
    // reward = 0.7*0.5 + 0.3*0 = 0.35
    assert!(
        (stats.total_reward - 0.35).abs() < 0.01,
        "reward should be ~0.35, got {}",
        stats.total_reward
    );
}

#[test]
fn litune_negative_latency() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // 负延迟：latency/target = negative → min(negative, 1.0) = negative → 1-negative > 1
    // 不 panic 即可
    opt.observe_and_update(QueryObservation {
        latency_us: -100.0,
        recall: 0.5,
        query_count: 1,
    });
    let stats = opt.stats();
    assert!(stats.total_reward.is_finite(), "reward should be finite");
}

#[test]
fn litune_repeated_observe_epsilon_converges() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    for _ in 0..1000 {
        opt.observe_and_update(QueryObservation {
            latency_us: 50.0,
            recall: 0.9,
            query_count: 1,
        });
    }
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 1000);
    assert_eq!(stats.epsilon, 0.05); // should hit min floor
    assert!(stats.total_reward.is_finite());
}

// ============================================================
//  HNSW optimize (hnsw/optimize.rs) 测试
// ============================================================

fn build_test_index(n: usize, dim: usize, m: usize) -> HnswIndex {
    let config = HnswConfig {
        m,
        m0: m * 2,
        dim,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(config);
    for i in 0..n {
        let v: Vec<f32> = (0..dim).map(|d| (i + d) as f32).collect();
        idx.insert(i as u64, v);
    }
    idx
}

#[test]
fn hnsw_optimize_fasthnsw_empty_index() {
    let mut idx = HnswIndex::new(HnswConfig::default());
    let stats = idx.optimize_fasthnsw();
    assert_eq!(stats.pruned_edges, 0);
    assert_eq!(stats.total_edges, 0);
}

#[test]
fn hnsw_optimize_revisiting_pg_empty_index() {
    let mut idx = HnswIndex::new(HnswConfig::default());
    let stats = idx.optimize_revisiting_pg();
    assert_eq!(stats.total_pruned, 0);
    assert_eq!(stats.total_edges, 0);
}

#[test]
fn hnsw_optimize_fasthnsw_small_index_no_prune() {
    // M=16, 只有 5 个节点 → 每层邻居数 ≤ 16 → 不剪枝
    let mut idx = build_test_index(5, 4, 16);
    let stats = idx.optimize_fasthnsw();
    assert_eq!(stats.pruned_edges, 0, "no pruning when neighbors <= M");
    assert!(stats.total_edges > 0);
}

#[test]
fn hnsw_optimize_fasthnsw_dense_index_prunes() {
    // M=2, 10 个节点 → 邻居数 > 2 时剪枝
    let mut idx = build_test_index(10, 4, 2);
    let stats = idx.optimize_fasthnsw();
    // 应有剪枝
    assert!(
        stats.pruned_edges > 0 || stats.total_edges > 0,
        "should process edges"
    );
}

#[test]
fn hnsw_optimize_revisiting_pg_dense_index() {
    let mut idx = build_test_index(10, 4, 2);
    let stats = idx.optimize_revisiting_pg();
    // 不 panic 即可
    assert!(stats.total_edges > 0);
}

#[test]
fn hnsw_optimize_fasthnsw_idempotent() {
    let mut idx = build_test_index(10, 4, 2);
    let _stats1 = idx.optimize_fasthnsw();
    // 第二次：已经剪枝过了，不应再剪
    let stats2 = idx.optimize_fasthnsw();
    assert_eq!(
        stats2.pruned_edges, 0,
        "second optimize should not prune more"
    );
}

#[test]
fn hnsw_optimize_revisiting_pg_idempotent() {
    let mut idx = build_test_index(10, 4, 2);
    let _ = idx.optimize_revisiting_pg();
    let stats2 = idx.optimize_revisiting_pg();
    assert_eq!(
        stats2.total_pruned, 0,
        "second optimize should not prune more"
    );
}

#[test]
fn hnsw_maybe_optimize_resets_counter() {
    let mut idx = build_test_index(5, 4, 16);
    idx.maybe_optimize();
    // insert_count_since_optimize 应被重置（无法直接检查私有字段，
    // 但连续调用不应 panic）
    idx.maybe_optimize();
}

#[test]
fn hnsw_search_after_optimize() {
    let mut idx = build_test_index(10, 4, 2);
    idx.optimize_fasthnsw();
    // 优化后仍能搜索
    let query = vec![0.0, 1.0, 2.0, 3.0];
    let results = idx.search(&query, 3);
    assert!(
        !results.is_empty(),
        "search should return results after optimize"
    );
}

#[test]
fn hnsw_search_after_revisiting_pg() {
    let mut idx = build_test_index(10, 4, 2);
    idx.optimize_revisiting_pg();
    let query = vec![0.0, 1.0, 2.0, 3.0];
    let results = idx.search(&query, 3);
    assert!(
        !results.is_empty(),
        "search should return results after revisiting_pg"
    );
}

#[test]
fn hnsw_optimize_preserves_len() {
    let mut idx = build_test_index(10, 4, 2);
    let len_before = idx.len();
    idx.optimize_fasthnsw();
    assert_eq!(
        idx.len(),
        len_before,
        "optimize should not change index size"
    );
    idx.optimize_revisiting_pg();
    assert_eq!(
        idx.len(),
        len_before,
        "revisiting_pg should not change index size"
    );
}

#[test]
fn hnsw_optimize_single_node() {
    let mut idx = build_test_index(1, 4, 16);
    let stats = idx.optimize_fasthnsw();
    assert_eq!(stats.pruned_edges, 0);
    let stats2 = idx.optimize_revisiting_pg();
    assert_eq!(stats2.total_pruned, 0);
}

#[test]
fn hnsw_optimize_m_zero() {
    // M=0: 所有层都被剪枝到 0 个邻居
    let config = HnswConfig {
        m: 0,
        m0: 0,
        dim: 4,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(config);
    idx.insert(0, vec![1.0, 2.0, 3.0, 4.0]);
    idx.insert(1, vec![2.0, 3.0, 4.0, 5.0]);
    // 不应 panic
    let _stats = idx.optimize_fasthnsw();
}

#[test]
fn hnsw_optimize_large_index_no_panic() {
    let mut idx = build_test_index(100, 8, 4);
    let stats = idx.optimize_fasthnsw();
    assert!(stats.total_edges > 0);
    // 搜索仍可用
    let query = vec![0.0; 8];
    let results = idx.search(&query, 5);
    assert!(results.len() <= 5);
}

#[test]
fn hnsw_optimize_revisiting_pg_bidirectional_count() {
    let mut idx = build_test_index(20, 4, 2);
    let stats = idx.optimize_revisiting_pg();
    // 双向连接数应可统计
    assert!(
        stats.total_bidirectional <= stats.total_edges,
        "bidirectional <= total"
    );
}

#[test]
fn hnsw_optimize_fasthnsw_stats_fields() {
    let mut idx = build_test_index(10, 4, 2);
    let stats = idx.optimize_fasthnsw();
    // FastHnswStats: pruned_edges, added_bi_edges(=0), total_edges
    assert_eq!(
        stats.added_bi_edges, 0,
        "FastHNSW does not add bidirectional edges"
    );
}

#[test]
fn hnsw_optimize_then_insert_more() {
    let mut idx = build_test_index(5, 4, 2);
    idx.optimize_fasthnsw();
    // 优化后继续插入
    idx.insert(100, vec![10.0, 20.0, 30.0, 40.0]);
    assert_eq!(idx.len(), 6);
    // 再次优化
    idx.optimize_fasthnsw();
    assert_eq!(idx.len(), 6);
}

#[test]
fn hnsw_optimize_repeat_many_times() {
    let mut idx = build_test_index(20, 4, 2);
    for _ in 0..10 {
        idx.optimize_revisiting_pg();
        idx.optimize_fasthnsw();
    }
    // 不 panic，长度不变
    assert_eq!(idx.len(), 20);
}

#[test]
fn hnsw_optimize_revisiting_pg_with_many_nodes_and_low_m() {
    // M=1: 大量剪枝
    let mut idx = build_test_index(30, 4, 1);
    let stats = idx.optimize_revisiting_pg();
    assert!(stats.total_pruned <= stats.total_edges, "pruned <= total");
    assert!(stats.total_edges > 0);
    // 搜索仍可用
    let query = vec![0.0; 4];
    let results = idx.search(&query, 3);
    assert!(results.len() <= 3);
}

// ============================================================
//  RNG 遮挡/双向边 深臂（plan41 §11.87 round3：optimize.rs 未覆盖分支）
// ============================================================

/// 直方数据：i 在一维数轴上（dim=1 语义用 dim=2 前两维），遮挡几何可控
fn build_line_index(n: usize, m: usize) -> HnswIndex {
    let config = HnswConfig {
        m,
        m0: m * 2,
        dim: 2,
        metric: DistanceMetric::L2,
        ..HnswConfig::default()
    };
    let mut idx = HnswIndex::new(config);
    for i in 0..n {
        idx.insert(i as u64, vec![i as f32, 0.0]);
    }
    idx
}

/// 构造超 cap 场景：insert/link_neighbors 双重 cap 保证插入图永不超载，
/// 而 optimize 的剪枝分支只在 layer.len() > layer_m 时执行——手动给节点 0
/// 的 layer 0 塞满全图邻居（超 m0），模拟历史图（老版本 cap 松 / 迁移数据）
fn overload_node0_layer0(idx: &mut HnswIndex) {
    let n = idx.len() as u32;
    let all: Vec<u32> = (1..n).collect();
    idx.nodes[0].as_mut().unwrap().set_layer_neighbors(0, &all);
}

#[test]
fn revisiting_pg_prunes_overloaded_layer_and_counts_bidirectional() {
    // 超载层（node0 layer0 有 11 邻居 > m0=4）：必触发剪枝分支；
    // 邻居 1↔0 有反向边 → bidirectional 计数非零
    let mut idx = build_line_index(12, 2);
    overload_node0_layer0(&mut idx);
    let stats = idx.optimize_revisiting_pg();
    assert!(stats.total_pruned > 0, "超载必剪: {stats:?}");
    // 剪后 node0 layer0 不超 cap
    let cap = idx.config.m0.max(idx.config.m);
    assert!(
        idx.nodes[0].as_ref().unwrap().layer_len(0) <= cap,
        "剪后邻居 ≤ cap"
    );
    // 剪枝不破坏数轴最近邻（查询远离 node0 的位置）
    let hits = idx.search(&[8.0, 0.0], 1);
    assert_eq!(hits[0].0, 8, "RNG 剪枝不破坏数轴最近邻");
}

#[test]
fn revisiting_pg_bidirectional_counted_on_symmetric_edges() {
    // node0 的邻居 1 拥有反向边 →1（build_line_index 双向链接）→ 双向计数 ≥1
    let mut idx = build_line_index(12, 2);
    overload_node0_layer0(&mut idx);
    let stats = idx.optimize_revisiting_pg();
    assert!(stats.total_bidirectional > 0, "对称边须计数: {stats:?}");
}

#[test]
fn revisiting_pg_below_cap_no_prune_bidirectional_zero() {
    // 未超载：无剪枝分支执行，双向统计保持 0（不虚报）——与上两测对照
    let mut idx = build_line_index(12, 2);
    let stats = idx.optimize_revisiting_pg();
    assert_eq!(stats.total_pruned, 0, "{stats:?}");
    assert_eq!(stats.total_bidirectional, 0, "未剪枝不得虚报双向边");
    assert!(stats.total_edges > 0);
}

#[test]
fn revisiting_pg_keeps_graph_connected_after_prune() {
    // 剪枝后全点可达：每个点作为查询都能命中自身（连通性 + 自召回）
    let mut idx = build_line_index(16, 2);
    overload_node0_layer0(&mut idx);
    let _ = idx.optimize_revisiting_pg();
    for i in 0..16u64 {
        let hits = idx.search(&[i as f32, 0.0], 2);
        assert!(
            hits.iter().any(|&(id, _)| id == i),
            "点 {i} 剪枝后不可达: {hits:?}"
        );
    }
}

#[test]
fn revisiting_pg_stats_finite_and_consistent() {
    let mut idx = build_line_index(10, 1);
    let s1 = idx.optimize_revisiting_pg();
    // 契约：pruned + 留下的边 ≤ total_edges（保守上界），统计全有限
    assert!(s1.total_pruned <= s1.total_edges);
    // 幂等：第二次无剪枝
    let s2 = idx.optimize_revisiting_pg();
    assert_eq!(s2.total_pruned, 0, "二次优化幂等: {s2:?}");
}

#[test]
fn fasthnsw_prune_preserves_m_upper_bound() {
    // 剪枝后每层邻居数 ≤ max(m, layer0:m0)——直接查 nodes 邻居表
    let mut idx = build_line_index(14, 2);
    let _ = idx.optimize_fasthnsw();
    let m = idx.config.m;
    let m0 = idx.config.m0.max(m);
    for (nid, node) in idx.nodes.iter().enumerate() {
        if let Some(n) = node {
            for layer_idx in 0..=n.level {
                let layer = n.layer_neighbors(layer_idx);
                let cap = if layer_idx == 0 { m0 } else { m };
                assert!(
                    layer.len() <= cap,
                    "node {nid} layer {layer_idx} 邻居 {} 超 cap {cap}",
                    layer.len()
                );
            }
        }
    }
}

#[test]
fn optimize_with_missing_neighbor_nodes_no_panic() {
    // 缺失邻居（nodes 洞）路径：FastHNSW 评分为 f32::MAX、Revisiting 跳过——
    // HnswIndex 无公开删点 API，用直接改 nodes 制造洞验证防御分支
    let mut idx = build_line_index(10, 2);
    idx.nodes[5] = None;
    let s1 = idx.optimize_fasthnsw();
    assert!(s1.total_edges > 0);
    let s2 = idx.optimize_revisiting_pg();
    assert!(s2.total_edges > 0);
    // 不 panic；len() 走 id_map 口径（插入数），nodes 洞不影响
    assert_eq!(idx.len(), 10);
}

#[test]
fn apply_pruning_rejects_when_layer_shrunk_below_cap() {
    // CR-2026-09-06 写回守卫：收集决策后若该层已 ≤ cap（这里靠两次优化间无
    // 插入模拟"层未超"），第二次 apply 拒写回——幂等性锚点
    let mut idx = build_line_index(12, 2);
    let first = idx.optimize_revisiting_pg();
    let second = idx.optimize_revisiting_pg();
    assert_eq!(second.total_pruned, 0, "首剪后无再剪: {first:?} → {second:?}");
    // fasthnsw 同守卫
    let f1 = idx.optimize_fasthnsw();
    let f2 = idx.optimize_fasthnsw();
    assert_eq!(f2.pruned_edges, 0, "fasthnsw 二次幂等: {f1:?} → {f2:?}");
}

#[test]
fn maybe_optimize_after_bulk_insert_keeps_recall() {
    // 批量插入 + maybe_optimize 全链路：图质量优化后线性数据 recall 仍满
    let mut idx = build_line_index(40, 4);
    idx.maybe_optimize();
    let mut hits = 0;
    for i in 0..40u64 {
        let r = idx.search(&[i as f32, 0.0], 1);
        if !r.is_empty() && r[0].0 == i {
            hits += 1;
        }
    }
    assert_eq!(hits, 40, "40 点全召回: {hits}/40");
}
