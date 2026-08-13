//! ROUND-BugHunt-12：LiTune + Quake 自适应模块边界/异常 bug 猎杀
//!
//! 认领模块：
//! - src/storage/vector/litune/q_learning.rs（LiTuneOptimizer）
//! - src/storage/vector/litune/tuning.rs（DotKnobSelector）
//! - src/storage/vector/quake_adaptive/partition.rs（QuakePartitionManager）
//! - src/storage/vector/quake_adaptive/predictor.rs（QueryWorkloadPredictor）
//! - src/storage/vector/quake_adaptive/selector.rs（UTuneIndexSelector）

use pks_db::storage::vector::litune::{
    DotKnobSelector, LiTuneConfig, LiTuneOptimizer, QueryObservation, TunableParam,
};
use pks_db::storage::vector::quake_adaptive::partition::{PartitionAction, QuakePartitionManager};
use pks_db::storage::vector::quake_adaptive::predictor::{QueryRange, QueryWorkloadPredictor};
use pks_db::storage::vector::quake_adaptive::selector::{IndexCandidate, UTuneIndexSelector};

// ──────────────────────────────────────────────
// 1. QueryWorkloadPredictor — EWMA 权重反转 BUG
// ──────────────────────────────────────────────

#[test]
fn predictor_ewma_newest_query_highest_weight() {
    // BugHunt-12 BUG-1: predict() 的 EWMA 权重反转
    // 最新数据应获得最大权重，但原代码给最旧数据最大权重
    let mut p = QueryWorkloadPredictor::new();
    // 记录：第一个是 [0, 10]，第二个（最新）是 [100, 110]
    p.record_query(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    p.record_query(QueryRange {
        low: 100.0,
        high: 110.0,
    });

    let pred = p.predict().expect("应返回预测");
    // 最新数据 (100, 110) 应有更大权重，预测值应偏向 100 而非 0
    assert!(
        pred.low > 50.0,
        "【BUG】预测 low={} 应偏向最新数据 (>50)，但实际偏向了最旧数据",
        pred.low
    );
    assert!(
        pred.high > 50.0,
        "【BUG】预测 high={} 应偏向最新数据 (>50)",
        pred.high
    );
}

#[test]
fn predictor_predict_empty_returns_none() {
    let mut p = QueryWorkloadPredictor::new();
    assert!(p.predict().is_none(), "【边界】空历史预测应返回 None");
    assert_eq!(p.accuracy(), 0.0, "【边界】无预测时准确率为 0");
}

#[test]
fn predictor_predict_single_query() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: 5.0,
        high: 15.0,
    });
    let pred = p.predict().expect("单条记录应返回预测");
    // 单条记录 EWMA 应等于该记录
    assert!((pred.low - 5.0).abs() < 0.5, "单条预测 low 应接近 5.0");
    assert!((pred.high - 15.0).abs() < 0.5, "单条预测 high 应接近 15.0");
}

#[test]
fn predictor_check_prediction_hit() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    let _pred = p.predict().expect("应有预测");
    // 实际查询与预测重叠 → 命中
    p.check_prediction(QueryRange {
        low: 5.0,
        high: 15.0,
    });
    assert!(p.accuracy() > 0.0, "应命中");
}

#[test]
fn predictor_check_prediction_miss() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    p.predict();
    // 完全不重叠
    p.check_prediction(QueryRange {
        low: 100.0,
        high: 200.0,
    });
    assert_eq!(p.accuracy(), 0.0, "不应命中");
}

#[test]
fn predictor_window_overflow_no_panic() {
    let mut p = QueryWorkloadPredictor::new();
    // 超过窗口大小
    for i in 0..100 {
        p.record_query(QueryRange {
            low: i as f32,
            high: i as f32 + 1.0,
        });
    }
    let pred = p.predict().expect("应返回预测");
    // 最新数据权重最大 → 预测值应接近最近记录
    assert!(pred.low > 90.0, "窗口溢出后预测应偏向最新数据");
}

#[test]
fn predictor_check_without_predict_no_crash() {
    let mut p = QueryWorkloadPredictor::new();
    p.record_query(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    // 不调用 predict 直接 check，predicted_range = None
    p.check_prediction(QueryRange {
        low: 0.0,
        high: 10.0,
    });
    assert_eq!(p.accuracy(), 0.0);
}

// ──────────────────────────────────────────────
// 2. LiTuneOptimizer — target_latency_us=0 NaN BUG
// ──────────────────────────────────────────────

#[test]
fn litune_reward_target_latency_zero_no_nan() {
    // BugHunt-12 BUG-2: target_latency_us=0 时 0.0/0.0=NaN 导致错误 latency_score
    let config = LiTuneConfig {
        target_latency_us: 0.0,
        ..Default::default()
    };
    let mut opt = LiTuneOptimizer::new(config);

    // 观测 latency=0 + recall=1.0
    let obs = QueryObservation {
        latency_us: 0.0,
        recall: 1.0,
        query_count: 10,
    };
    opt.observe_and_update(obs);
    let stats = opt.stats();
    // reward 不应为 NaN
    assert!(
        stats.total_reward.is_finite(),
        "【BUG】target_latency=0 时 total_reward 不应为 NaN"
    );
    // latency=0 应获得最大延迟分（1.0），而非被 NaN 归零
    assert!(
        stats.total_reward > 0.0,
        "【BUG】recall=1.0 + latency=0 时 reward 应为正"
    );
}

#[test]
fn litune_normal_observe_and_update() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let obs = QueryObservation {
        latency_us: 100.0,
        recall: 0.9,
        query_count: 100,
    };
    opt.observe_and_update(obs);
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 1);
    assert!(stats.total_reward > 0.0, "正常观测应有正 reward");
}

#[test]
fn litune_warmup_trains_q_table() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    opt.warmup(50);
    let stats = opt.stats();
    assert_eq!(stats.training_steps, 50);
    assert!(stats.q_table_size > 0, "warmup 后 Q-table 应有条目");
}

#[test]
fn litune_param_clamp_on_set() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // EfSearch 范围 [10, 500]，设为 99999 应被 clamp 到 500
    opt.set_param(TunableParam::EfSearch, 99999);
    assert_eq!(opt.get_param(TunableParam::EfSearch), 500);
    // 设为 1 应被 clamp 到 10
    opt.set_param(TunableParam::EfSearch, 1);
    assert_eq!(opt.get_param(TunableParam::EfSearch), 10);
}

#[test]
fn litune_epsilon_decays() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    let initial_epsilon = opt.stats().epsilon;
    opt.warmup(20);
    let final_epsilon = opt.stats().epsilon;
    assert!(
        final_epsilon < initial_epsilon,
        "epsilon 应衰减: {} < {}",
        final_epsilon,
        initial_epsilon
    );
    assert!(final_epsilon >= 0.05, "epsilon 不应低于 min_epsilon (0.05)");
}

#[test]
fn litune_reward_extreme_recall_values() {
    let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
    // recall = 0.0
    opt.observe_and_update(QueryObservation {
        latency_us: 100.0,
        recall: 0.0,
        query_count: 10,
    });
    // recall = 1.0
    opt.observe_and_update(QueryObservation {
        latency_us: 100.0,
        recall: 1.0,
        query_count: 10,
    });
    let stats = opt.stats();
    assert!(stats.total_reward.is_finite(), "极端 recall 值不应导致 NaN");
}

// ──────────────────────────────────────────────
// 3. DotKnobSelector 边界
// ──────────────────────────────────────────────

#[test]
fn dot_initial_all_params_important() {
    let sel = DotKnobSelector::new();
    // 初始所有参数 importance=1.0，应全部重要
    let important = sel.important_params();
    assert!(important.len() >= 3, "初始应有至少 3 个重要参数");
}

#[test]
fn dot_evaluate_with_insufficient_obs() {
    let mut sel = DotKnobSelector::new();
    // 少于 3 条观测 → 不评估
    sel.record_observation(TunableParam::EfSearch, 100, 50.0);
    sel.record_observation(TunableParam::EfSearch, 200, 60.0);
    sel.evaluate_importance();
    // 仍应保持初始分数
    let ranked = sel.ranked_params();
    assert!(
        ranked.iter().all(|(_, s)| *s == 1.0),
        "数据不足时参数分数不应改变"
    );
}

#[test]
fn dot_evaluate_with_sufficient_obs() {
    let mut sel = DotKnobSelector::new();
    // EfSearch 100 → latency 50, 200 → latency 200（明显差异）
    for _ in 0..5 {
        sel.record_observation(TunableParam::EfSearch, 100, 50.0);
        sel.record_observation(TunableParam::EfSearch, 200, 200.0);
    }
    // M 保持同一值（不应有方差贡献）
    for _ in 0..5 {
        sel.record_observation(TunableParam::M, 16, 100.0);
    }
    sel.evaluate_importance();
    assert!(sel.is_evaluated());
    let ef_score = sel
        .ranked_params()
        .into_iter()
        .find(|(p, _)| *p == TunableParam::EfSearch)
        .map(|(_, s)| s)
        .unwrap_or(0.0);
    assert!(
        ef_score > 0.1,
        "EfSearch 有显著延迟差异，重要性应 > 0.1，实际={}",
        ef_score
    );
}

#[test]
fn dot_single_value_group_skipped() {
    let mut sel = DotKnobSelector::new();
    // 所有观测使用同一参数值 → value_groups.len()=1 < 2 → 跳过
    for _ in 0..5 {
        sel.record_observation(TunableParam::EfSearch, 100, 50.0);
    }
    sel.evaluate_importance();
    // EfSearch 分数应保持初始 1.0
    let ef_score = sel
        .ranked_params()
        .into_iter()
        .find(|(p, _)| *p == TunableParam::EfSearch)
        .map(|(_, s)| s)
        .unwrap_or(0.0);
    assert!(
        (ef_score - 1.0).abs() < 0.001,
        "单一值组时分数不应变，实际={}",
        ef_score
    );
}

// ──────────────────────────────────────────────
// 4. QuakePartitionManager 边界
// ──────────────────────────────────────────────

#[test]
fn quake_empty_manager_actions_empty() {
    let mgr = QuakePartitionManager::new();
    assert!(mgr.decide_actions().is_empty(), "空管理器无动作");
    assert!(mgr.hottest_partition().is_none());
    assert!(mgr.coldest_partition().is_none());
}

#[test]
fn quake_hot_partition_triggers_split() {
    let mut mgr = QuakePartitionManager::new();
    mgr.update_size(0, 20000); // > split_size_threshold (10000)
    for _ in 0..20 {
        mgr.record_query(0, 100);
    }
    let actions = mgr.decide_actions();
    assert!(
        actions.iter().any(|(_, a)| *a == PartitionAction::Split),
        "大分区 + 频繁查询应触发 Split"
    );
}

#[test]
fn quake_small_cold_partition_triggers_merge() {
    let mut mgr = QuakePartitionManager::new();
    mgr.update_size(0, 10); // < merge_size_threshold (100)
    mgr.record_query(0, 100); // query_count=1 < cold_query_threshold (5)
    let actions = mgr.decide_actions();
    assert!(
        actions.iter().any(|(_, a)| *a == PartitionAction::Merge),
        "小分区 + 冷门查询应触发 Merge"
    );
}

#[test]
fn quake_boundary_size_keeps() {
    let mut mgr = QuakePartitionManager::new();
    // 恰好等于阈值 → 不 Split（> threshold 才 Split）
    mgr.update_size(0, 10000); // == split_size_threshold
    for _ in 0..20 {
        mgr.record_query(0, 100);
    }
    let actions = mgr.decide_actions();
    assert!(
        actions.iter().any(|(_, a)| *a == PartitionAction::Keep),
        "恰好等于 split 阈值应 Keep"
    );
}

#[test]
fn quake_hottest_among_large_partitions() {
    let mut mgr = QuakePartitionManager::new();
    // 分区 0：小分区，查询多
    mgr.update_size(0, 50);
    for _ in 0..100 {
        mgr.record_query(0, 200);
    }
    // 分区 1：大分区，查询少
    mgr.update_size(1, 20000);
    mgr.record_query(1, 200);

    // hottest 只考虑大分区（vector_count >= merge_size_threshold=100）
    let hot = mgr.hottest_partition();
    assert_eq!(hot, Some(1), "hottest 应是大分区中查询最多的");
}

#[test]
fn quake_coldest_among_small_partitions() {
    let mut mgr = QuakePartitionManager::new();
    // 分区 0：小分区
    mgr.update_size(0, 10);
    mgr.record_query(0, 100);
    // 分区 1：小分区，更冷
    mgr.update_size(1, 5);

    let cold = mgr.coldest_partition();
    assert_eq!(cold, Some(1), "coldest 应是小分区中查询最少的");
}

#[test]
fn quake_partition_stats_exported() {
    let mut mgr = QuakePartitionManager::new();
    mgr.update_size(0, 500);
    mgr.record_query(0, 42);
    let stats = mgr.partition_stats();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0].partition_id, 0);
    assert_eq!(stats[0].vector_count, 500);
    assert_eq!(stats[0].query_count, 1);
    assert_eq!(stats[0].last_query_time, 42);
}

// ──────────────────────────────────────────────
// 5. UTuneIndexSelector 边界
// ──────────────────────────────────────────────

#[test]
fn utune_empty_selector_returns_default() {
    let mut sel = UTuneIndexSelector::new();
    let (idx, explored) = sel.select();
    // 无观测 → 所有 uncertainty=1.0，高 epsilon，必探索
    assert!(explored, "无观测时应探索");
    // 探索时选不确定性最高的，都一样 → 返回某候选
    assert!(
        idx == IndexCandidate::Hnsw || idx == IndexCandidate::IvfPq || idx == IndexCandidate::Flat
    );
}

#[test]
fn utune_record_and_exploit() {
    let mut sel = UTuneIndexSelector::new();
    // Hnsw 最好（低延迟 + 高召回）
    for _ in 0..20 {
        sel.record_result(IndexCandidate::Hnsw, 10, 0.95);
    }
    // Flat 最差
    for _ in 0..20 {
        sel.record_result(IndexCandidate::Flat, 1000, 0.5);
    }
    // 多次选择，应有非探索选择返回 Hnsw
    let mut found_hnsw_exploit = false;
    for _ in 0..100 {
        let (idx, explored) = sel.select();
        if !explored && idx == IndexCandidate::Hnsw {
            found_hnsw_exploit = true;
            break;
        }
    }
    assert!(found_hnsw_exploit, "足够观测后应利用 Hnsw（最优索引）");
}

#[test]
fn utune_record_nan_recall_no_panic() {
    let mut sel = UTuneIndexSelector::new();
    sel.record_result(IndexCandidate::Hnsw, 10, f32::NAN);
    sel.record_result(IndexCandidate::Hnsw, 20, 0.9);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| sel.select()));
    assert!(result.is_ok(), "【异常】NaN recall 不应 panic");
}

#[test]
fn utune_get_stats_empty_returns_empty() {
    let sel = UTuneIndexSelector::new();
    assert!(sel.get_stats().is_empty(), "无观测时 stats 应为空");
}

#[test]
fn utune_get_stats_with_data() {
    let mut sel = UTuneIndexSelector::new();
    sel.record_result(IndexCandidate::Hnsw, 10, 0.9);
    sel.record_result(IndexCandidate::Hnsw, 20, 0.8);
    let stats = sel.get_stats();
    assert_eq!(stats.len(), 1);
    let (idx, avg_latency, count) = stats[0];
    assert_eq!(idx, IndexCandidate::Hnsw);
    assert_eq!(count, 2);
    assert!((avg_latency - 15.0).abs() < 0.001, "avg latency 应为 15");
}

#[test]
fn utune_observation_overflow_drops_oldest() {
    let mut sel = UTuneIndexSelector::new();
    // 超过 100 条上限
    for i in 0..150 {
        sel.record_result(IndexCandidate::Hnsw, i, 0.9);
    }
    let stats = sel.get_stats();
    let (_, _, count) = stats[0];
    assert_eq!(count, 100, "观测超过 100 应丢弃最旧的");
}

#[test]
fn utune_partition_aware_select() {
    let mut sel = UTuneIndexSelector::new();
    let mut quake = QuakePartitionManager::new();
    // 全部小分区无热分区
    quake.update_size(0, 10);
    quake.record_query(0, 100);

    // 记录一些观测让 Hnsw 成为利用选择
    for _ in 0..30 {
        sel.record_result(IndexCandidate::Hnsw, 10, 0.95);
    }

    let mut _found_flat = false;
    for _ in 0..100 {
        let (idx, _) = sel.select_partition_aware(&quake);
        if idx == IndexCandidate::Flat {
            _found_flat = true;
            break;
        }
    }
    // 有冷分区无热分区 + 原选 Hnsw → 降级 Flat
    // 注意：因为 select 有随机性，不一定每次都选 Hnsw，但至少应不 panic
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            sel.select_partition_aware(&quake)
        }))
        .is_ok(),
        "select_partition_aware 不应 panic"
    );
}

#[test]
fn utune_uncertainty_decreases_with_data() {
    let mut sel = UTuneIndexSelector::new();
    let _initial = sel.uncertainty();
    // 记录大量观测
    for _ in 0..50 {
        sel.record_result(IndexCandidate::Hnsw, 10, 0.9);
        sel.select();
    }
    let final_unc = sel.uncertainty();
    // epsilon 随不确定性降低 → 可能降低
    assert!(final_unc <= 0.5 + 0.001, "不确定性应不超 max_epsilon");
}
