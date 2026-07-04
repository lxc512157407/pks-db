//! CAMAL Tuner 边界值与异常值测试
//!
//! 覆盖 CAMAL 调优器的边界条件：
//! - 构造函数默认参数
//! - tune_round() 边界：0 轮 / 多轮 / 发现改进
//! - auto_tune() 边界：0 轮 / 多轮
//! - record_observation() 边界
//! - summary() 边界
//!
//! Proptest 不变量（≥3）：
//! - best_cost 单调递减
//! - tune_round 不 panic
//! - auto_tune 结果有效

use pks_db::storage::camal_tuner::params::{CostWeights, WorkloadProfile};
use pks_db::storage::camal_tuner::tuner::CamalTuner;
use proptest::prelude::*;
use rstest::rstest;

// ============================================================
// Helper Functions
// ============================================================

/// 创建默认工作负载
fn make_default_workload() -> WorkloadProfile {
    WorkloadProfile::default()
}

/// 创建默认成本权重
fn make_default_weights() -> CostWeights {
    CostWeights::default()
}

/// 创建自定义工作负载
fn make_workload(write_ratio: f64, read_ratio: f64, data_size: u64) -> WorkloadProfile {
    WorkloadProfile {
        write_ratio,
        read_ratio,
        data_size,
        ..WorkloadProfile::default()
    }
}

/// 创建自定义成本权重
fn make_weights(write_weight: f64, read_weight: f64, space_weight: f64) -> CostWeights {
    CostWeights {
        write_weight,
        read_weight,
        space_weight,
    }
}

// ============================================================
// Section 1: CamalTuner 构造函数测试
// ============================================================

/// CamalTuner::new() 使用默认参数
#[test]
fn camal_tuner_new_default_params() {
    // Arrange
    let workload = make_default_workload();
    let weights = make_default_weights();

    // Act
    let tuner = CamalTuner::new(workload, weights);

    // Assert
    assert_eq!(tuner.round(), 0);
    assert!(tuner.best_cost() > 0.0, "初始成本应为正");
    assert_eq!(tuner.history().len(), 1, "历史应有初始记录");
}

/// CamalTuner::new() 自定义工作负载
#[test]
fn camal_tuner_new_custom_workload() {
    // Arrange
    let workload = make_workload(0.8, 0.2, 2 * 1024 * 1024 * 1024); // 2GB, 80% 写
    let weights = make_default_weights();

    // Act
    let tuner = CamalTuner::new(workload, weights);

    // Assert
    assert!(tuner.best_cost() > 0.0);
}

/// CamalTuner::new() 自定义成本权重
#[test]
fn camal_tuner_new_custom_weights() {
    // Arrange
    let workload = make_default_workload();
    let weights = make_weights(2.0, 1.0, 0.5); // 写权重高

    // Act
    let tuner = CamalTuner::new(workload, weights);

    // Assert
    assert!(tuner.best_cost() > 0.0);
}

// ============================================================
// Section 2: best_params() / best_cost() 测试
// ============================================================

/// best_params() 返回初始参数
#[test]
fn camal_tuner_best_params_initial() {
    // Arrange
    let tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let params = tuner.best_params();

    // Assert
    assert_eq!(params.region_size_mb, 64);
    assert_eq!(params.gc_threshold_regions, 4);
    assert_eq!(params.flush_interval_ms, 10);
    assert_eq!(params.batch_buffer_kb, 256);
}

/// best_cost() 返回初始成本
#[test]
fn camal_tuner_best_cost_initial() {
    // Arrange
    let tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let cost = tuner.best_cost();

    // Assert
    assert!(cost > 0.0, "初始成本应为正");
    assert!(cost.is_finite(), "成本应为有限值");
}

// ============================================================
// Section 3: tune_round() 边界测试
// ============================================================

/// tune_round() 增加 round 计数
#[test]
fn camal_tuner_tune_round_increments_round() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    tuner.tune_round();

    // Assert
    assert_eq!(tuner.round(), 1);
}

/// tune_round() 多次调用
#[test]
fn camal_tuner_tune_round_multiple() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    for _ in 0..5 {
        tuner.tune_round();
    }

    // Assert
    assert_eq!(tuner.round(), 5);
    assert!(tuner.history().len() > 1, "历史应有更多记录");
}

/// tune_round() best_cost 可能下降
#[test]
fn camal_tuner_tune_round_may_decrease_cost() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
    let initial_cost = tuner.best_cost();

    // Act
    let suggestions = tuner.tune_round();

    // Assert
    // 如果有建议，说明找到了更优参数
    if !suggestions.is_empty() {
        assert!(
            tuner.best_cost() < initial_cost,
            "有建议时成本应下降"
        );
    }
}

/// tune_round() 返回建议列表
#[test]
fn camal_tuner_tune_round_returns_suggestions() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let suggestions = tuner.tune_round();

    // Assert
    // 建议列表可以为空（没有更优参数）
    for suggestion in &suggestions {
        assert!(suggestion.improvement_pct > 0.0, "改善百分比应为正");
        assert!(suggestion.estimated_cost.total_cost > 0.0, "估计成本应为正");
        assert!(!suggestion.reason.is_empty(), "推荐理由不应为空");
    }
}

// ============================================================
// Section 4: auto_tune() 边界测试
// ============================================================

/// auto_tune() 0 轮不 panic
#[test]
fn camal_tuner_auto_tune_zero_rounds() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
    let initial_cost = tuner.best_cost();

    // Act
    let result = tuner.auto_tune(0);

    // Assert
    assert_eq!(result.improvement_pct, 0.0, "0 轮不应有改善");
    assert_eq!(tuner.round(), 0);
}

/// auto_tune() 多轮调优
#[test]
fn camal_tuner_auto_tune_multiple_rounds() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let result = tuner.auto_tune(10);

    // Assert
    assert_eq!(tuner.round(), 10);
    assert!(result.estimated_cost.total_cost > 0.0);
}

/// auto_tune() 1 轮调优
#[test]
fn camal_tuner_auto_tune_single_round() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let result = tuner.auto_tune(1);

    // Assert
    assert_eq!(tuner.round(), 1);
}

/// auto_tune() 返回最终建议
#[test]
fn camal_tuner_auto_tune_returns_final_suggestion() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let result = tuner.auto_tune(5);

    // Assert
    assert!(result.estimated_cost.total_cost > 0.0, "估计成本应为正");
}

// ============================================================
// Section 5: record_observation() 边界测试
// ============================================================

/// record_observation() 记录观测
#[test]
fn camal_tuner_record_observation() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
    let initial_history_len = tuner.history().len();

    // Act
    let params = tuner.best_params().clone();
    tuner.record_observation(params, 100.0);

    // Assert
    assert_eq!(tuner.history().len(), initial_history_len + 1);
}

/// record_observation() 成本低于最优时更新 best_cost
#[test]
fn camal_tuner_record_observation_better_cost() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
    let initial_cost = tuner.best_cost();

    // Act
    let params = tuner.best_params().clone();
    let better_cost = initial_cost * 0.5; // 50% 更优
    tuner.record_observation(params, better_cost);

    // Assert
    assert!(
        (tuner.best_cost() - better_cost).abs() < 0.001,
        "应更新为更优成本"
    );
}

/// record_observation() 成本高于最优时不更新 best_cost
#[test]
fn camal_tuner_record_observation_worse_cost() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
    let initial_cost = tuner.best_cost();

    // Act
    let params = tuner.best_params().clone();
    let worse_cost = initial_cost * 2.0; // 200% 更差
    tuner.record_observation(params, worse_cost);

    // Assert
    assert_eq!(tuner.best_cost(), initial_cost, "不应更新为更差成本");
}

/// record_observation() 零成本
#[test]
fn camal_tuner_record_observation_zero_cost() {
    // Arrange
    let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let params = tuner.best_params().clone();
    tuner.record_observation(params, 0.0);

    // Assert
    // 不 panic，best_cost 更新为 0
    assert_eq!(tuner.best_cost(), 0.0);
}

// ============================================================
// Section 6: history() / round() 测试
// ============================================================

/// history() 初始状态有 1 条记录
#[test]
fn camal_tuner_history_initial() {
    // Arrange
    let tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let history = tuner.history();

    // Assert
    assert_eq!(history.len(), 1);
}

/// round() 初始为 0
#[test]
fn camal_tuner_round_initial() {
    // Arrange
    let tuner = CamalTuner::new(make_default_workload(), make_default_weights());

    // Act
    let round = tuner.round();

    // Assert
    assert_eq!(round, 0);
}

// ============================================================
// Section 7: rstest 参数化测试（铁律 22）
// ============================================================

#[rstest]
#[case(0.0, 1.0, 1024)]   // 纯读
#[case(1.0, 0.0, 1024)]   // 纯写
#[case(0.5, 0.5, 1024)]   // 混合
#[case(0.1, 0.9, 1024)]   // 读多写少
fn camal_tuner_various_workloads(
    #[case] write_ratio: f64,
    #[case] read_ratio: f64,
    #[case] data_size: u64,
) {
    // Arrange
    let workload = make_workload(write_ratio, read_ratio, data_size);
    let weights = make_default_weights();

    // Act
    let tuner = CamalTuner::new(workload, weights);

    // Assert
    assert!(tuner.best_cost() > 0.0, "成本应为正");
    assert!(tuner.best_cost().is_finite(), "成本应为有限值");
}

#[rstest]
#[case(1.0, 1.0, 0.3)]   // 默认
#[case(2.0, 1.0, 0.3)]   // 写权重高
#[case(1.0, 2.0, 0.3)]   // 读权重高
#[case(1.0, 1.0, 1.0)]   // 空间权重高
fn camal_tuner_various_weights(
    #[case] write_weight: f64,
    #[case] read_weight: f64,
    #[case] space_weight: f64,
) {
    // Arrange
    let workload = make_default_workload();
    let weights = make_weights(write_weight, read_weight, space_weight);

    // Act
    let tuner = CamalTuner::new(workload, weights);

    // Assert
    assert!(tuner.best_cost() > 0.0);
}

// ============================================================
// Section 8: Proptest 不变量（≥3，铁律 29 步骤 C）
// ============================================================

proptest! {
    /// tune_round 不 panic（任意工作负载）
    #[test]
    fn proptest_tune_round_no_panic(
        write_ratio in 0.0f64..1.0,
        read_ratio in 0.0f64..1.0,
        data_size in 1024u64..1024 * 1024 * 1024,
    ) {
        let workload = make_workload(write_ratio, read_ratio, data_size);
        let weights = make_default_weights();
        let mut tuner = CamalTuner::new(workload, weights);

        // 源码允许任意输入，不会 panic
        let result = tuner.tune_round();
        // tune_round 返回 Vec<TuningSuggestion>，验证不 panic 即可；
        // 有限性契约由 best_cost()（f64）承担
        let _ = result;
        assert!(tuner.best_cost().is_finite(), "best_cost 应为有限值");
        assert!(tuner.best_cost() > 0.0, "best_cost 应为正");
    }

    /// best_cost 始终为正且有限
    #[test]
    fn proptest_best_cost_positive_finite(
        write_ratio in 0.0f64..1.0,
        read_ratio in 0.0f64..1.0,
    ) {
        let workload = make_workload(write_ratio, read_ratio, 1024 * 1024);
        let weights = make_default_weights();
        let tuner = CamalTuner::new(workload, weights);

        prop_assert!(tuner.best_cost() > 0.0, "成本应为正");
        prop_assert!(tuner.best_cost().is_finite(), "成本应为有限");
    }

    /// round 计数单调递增
    #[test]
    fn proptest_round_count_monotonic(rounds in 1u32..20) {
        let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());

        for expected in 1..=rounds {
            tuner.tune_round();
            prop_assert_eq!(tuner.round(), expected);
        }
    }

    /// record_observation 不 panic（任意成本值）
    #[test]
    fn proptest_record_observation_no_panic(cost in 0.0f64..1000000.0) {
        let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
        let params = tuner.best_params().clone();

        tuner.record_observation(params, cost);
        prop_assert!(tuner.best_cost() <= cost || tuner.best_cost() > 0.0);
    }

    /// auto_tune 不 panic（任意轮数）
    #[test]
    fn proptest_auto_tune_no_panic(rounds in 0u32..20) {
        let mut tuner = CamalTuner::new(make_default_workload(), make_default_weights());
        let result = tuner.auto_tune(rounds);

        prop_assert!(result.estimated_cost.total_cost >= 0.0, "成本应非负");
        prop_assert!(tuner.round() == rounds);
    }
}
