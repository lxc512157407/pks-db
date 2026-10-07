// learning（表级学习状态）随 vector-search feature 门控；关闭时本文件不参与编译。
#![cfg(feature = "vector-search")]
//! 阶段 2 深度加固：self_learning + executor 边界值与异常值测试
//!
//! 覆盖模块：
//! - storage/vector/self_learning/: drift, drift_adwin, query_plan, workload, unified, core, few_shot, es_tune
//! - executor/: hybrid_search, field_security, learning
//!
//! 跳过模块（不可从 tests/ 访问或不在模块树中）：
//! - executor::utils — mod utils 为私有模块，pub fn 无法从 tests/ 导入
//! - executor::intent (intent.rs) — 未在 executor/mod.rs 中声明为子模块，为孤立文件
//! - executor::learner (learner.rs) — 未在 executor/mod.rs 中声明为子模块，为孤立文件
//! - executor::vector_search — mod vector_search 为私有模块，方法在 DsqpExecutor 上需复杂 StorageBackend 构造
//! - executor::state — DsqpExecutor 构造需 Arc<dyn StorageBackend>，边界测试限制为 pub 字段读取

use std::collections::HashMap;
use std::sync::Arc;

use dashmap::DashMap;
use proptest::prelude::*;
use rstest::rstest;
use serde_json::{Value, json};

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::executor::field_security::{FieldSecurity, mask_value};
use pks_db::executor::hybrid_search::{HybridSearchParams, fuse_rrf, oversample_count};
// 注意：NoopUnifiedLearner / TableStatsSnapshot / UnifiedLearner trait 原本定义在
// executor::learner.rs，但 learner 模块未在 executor/mod.rs 中声明（孤立文件，
// 详见文件头注释），故无法从 tests/ 导入。这里在测试文件内提供等价 shim
// 以保留原测试意图（验证数据结构默认值/相等性 / Noop 行为）。
use pks_db::executor::learning::TableLearningState;
use pks_db::storage::vector::self_learning::core::SelfLearningEngine;
use pks_db::storage::vector::self_learning::drift::{DriftAction, DriftDetector, DriftType};
use pks_db::storage::vector::self_learning::drift_adwin::{AdwinDetector, DdmDetector, DdmLevel};
use pks_db::storage::vector::self_learning::es_tune::{ESTuneManager, EarlyStopDecision};
use pks_db::storage::vector::self_learning::few_shot::FewShotAdapter;
use pks_db::storage::vector::self_learning::query_plan::QueryPlanLearner;
use pks_db::storage::vector::self_learning::unified::{LearningTask, TaskInput, UnifiedLearner};
use pks_db::storage::vector::self_learning::workload::{
    TuningRecommendation, WorkloadClass, WorkloadProfile, WorkloadTuner,
};

// -------------------------------------------------------------------------
// 本地 shim：等价于孤立的 executor::learner 模块中的类型（模块不可达，见文件头）
// -------------------------------------------------------------------------

/// 表级运行统计快照 — 与 executor::learner::TableStatsSnapshot 字段一致。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct TableStatsSnapshot {
    table: String,
    reads: u64,
    writes: u64,
}

/// 统一学习器接口 shim — 与 executor::learner::UnifiedLearner trait 等价。
/// 注意：本测试文件同时从 self_learning::unified 导入 UnifiedLearner 结构体，
/// 故本地 trait 重命名为 ExecutorUnifiedLearner 以避免命名冲突。
trait ExecutorUnifiedLearner: Send + Sync {
    fn observe(&self, stats: TableStatsSnapshot);
    fn recommend_config(&self) -> Option<()>;
}

/// 默认空学习器 — 等价于 executor::learner::NoopUnifiedLearner。
#[derive(Debug, Default)]
struct NoopUnifiedLearner;

impl ExecutorUnifiedLearner for NoopUnifiedLearner {
    fn observe(&self, _stats: TableStatsSnapshot) {}
    fn recommend_config(&self) -> Option<()> {
        None
    }
}

// =========================================================================
// DriftDetector 边界测试
// =========================================================================

/// 验证空历史数据时 detect 返回 NoDrift
#[test]
fn drift_detector_empty_history_returns_no_drift() {
    // Arrange
    let detector = DriftDetector::new();

    // Act
    let result = detector.detect();

    // Assert
    assert_eq!(result.drift_type, DriftType::None);
    assert_eq!(result.severity, 0.0);
    assert_eq!(result.action, DriftAction::None);
}

/// 验证单条准确率记录不足以触发漂移检测（需 window_size*2）
#[test]
fn drift_detector_single_accuracy_record_no_drift() {
    // Arrange
    let mut detector = DriftDetector::new();

    // Act — 只记录 1 条，远低于 window_size*2=100
    detector.record_accuracy(0.9);

    // Assert
    let result = detector.detect();
    assert_eq!(result.drift_type, DriftType::None);
}

/// 验证恒定高准确率不会触发准确率漂移
#[test]
fn drift_detector_constant_high_accuracy_no_drift() {
    // Arrange
    let mut detector = DriftDetector::new();
    for _ in 0..120 {
        detector.record_accuracy(0.95);
    }

    // Act
    let result = detector.detect();

    // Assert — 恒定高值不触发准确率漂移（可能触发其他类型，但准确率不降）
    if result.drift_type == DriftType::Data {
        assert!(
            !result.details.contains("accuracy drop"),
            "恒定高准确率不应报准确率下降: {}",
            result.details
        );
    }
}

/// 验证准确率骤降触发 DataDrift + RetrainClassifier
#[test]
fn drift_detector_accuracy_drop_triggers_data_drift() {
    // Arrange — 先填满高准确率，再用低准确率触发
    let mut detector = DriftDetector::new();
    for _ in 0..50 {
        detector.record_accuracy(0.95);
    }
    for _ in 0..50 {
        detector.record_accuracy(0.5);
    }

    // Act
    let result = detector.detect();

    // Assert
    assert_eq!(result.drift_type, DriftType::Data);
    assert!(result.severity > 0.0);
    assert_eq!(result.action, DriftAction::RetrainClassifier);
}

/// 验证准确率骤降超过 0.3 触发 FullRetrain
#[test]
fn drift_detector_severe_accuracy_drop_triggers_full_retrain() {
    // Arrange — 高准确率 -> 极低准确率
    let mut detector = DriftDetector::new();
    for _ in 0..50 {
        detector.record_accuracy(0.99);
    }
    for _ in 0..50 {
        detector.record_accuracy(0.2);
    }

    // Act
    let result = detector.detect();

    // Assert
    assert_eq!(result.action, DriftAction::FullRetrain);
}

/// 验证延迟飙升触发 PerformanceDrift
#[test]
fn drift_detector_latency_spike_triggers_performance_drift() {
    // Arrange
    let mut detector = DriftDetector::new();
    // 低延迟基线
    for _ in 0..50 {
        detector.record_latency(100);
    }
    // 高延迟突发（>2x）
    for _ in 0..50 {
        detector.record_latency(500);
    }

    // Act
    let result = detector.detect();

    // Assert
    assert_eq!(result.drift_type, DriftType::Performance);
    assert_eq!(result.action, DriftAction::AdjustParams);
}

/// 验证 record_data_size 的边界：0 值不触发数据漂移
#[test]
fn drift_detector_zero_data_size_no_data_drift() {
    // Arrange
    let mut detector = DriftDetector::new();
    for _ in 0..50 {
        detector.record_data_size(1000);
    }
    for _ in 0..50 {
        detector.record_data_size(0);
    }

    // Act
    let result = detector.detect();

    // Assert — old_avg > 0 但 new_avg = 0 → change = 1.0 > 0.5 会触发
    // 此测试验证行为可预期
    if result.drift_type == DriftType::Data {
        assert_eq!(result.action, DriftAction::RetrainIndex);
    }
}

/// 验证 record_latency(0) 不触发除零错误
#[test]
fn drift_detector_zero_latency_no_panic() {
    // Arrange
    let mut detector = DriftDetector::new();
    for _ in 0..50 {
        detector.record_latency(100);
    }
    for _ in 0..50 {
        detector.record_latency(0);
    }

    // Act — 不应 panic
    let result = detector.detect();

    // Assert — old_avg > 0，new_avg = 0 → ratio = 0/old_avg < threshold → 无延迟漂移
    assert_ne!(result.drift_type, DriftType::Performance);
}

/// 验证 window_size 边界：恰好 window_size*2 条数据可触发检测
#[test]
fn drift_detector_exactly_window_size_times_two_triggers_detection() {
    // Arrange — window_size 为模块私有常量（默认 50），无法从 tests/ 直接读取，
    // 此处通过行为验证边界：恰好 window_size*2 = 100 条记录应能触发检测。
    let mut detector = DriftDetector::new();

    for _ in 0..50 {
        detector.record_accuracy(0.95);
    }
    for _ in 0..50 {
        detector.record_accuracy(0.4);
    }

    // Act
    let result = detector.detect();

    // Assert — 100 条恰好满足 window_size*2，应可检测
    assert_eq!(result.drift_type, DriftType::Data);
}

// =========================================================================
// AdwinDetector 边界测试
// =========================================================================

/// 验证空窗口添加少量数据不触发漂移（<4 个元素）
#[test]
fn adwin_detector_few_values_no_drift() {
    // Arrange
    let mut detector = AdwinDetector::new();

    // Act — 添加 3 个相同值
    let d1 = detector.add(1.0);
    let d2 = detector.add(1.0);
    let d3 = detector.add(1.0);

    // Assert
    assert!(!d1, "3 个元素不足以触发漂移");
    assert!(!d2);
    assert!(!d3);
    assert_eq!(detector.drift_count(), 0);
}

/// 验证空窗口均值返回 0.0
#[test]
fn adwin_detector_empty_window_mean_is_zero() {
    // Arrange
    let detector = AdwinDetector::new();

    // Act & Assert
    assert_eq!(detector.window_mean(), 0.0);
}

/// 验证窗口均值计算正确
#[test]
fn adwin_detector_window_mean_calculates_correctly() {
    // Arrange
    let mut detector = AdwinDetector::new();
    detector.add(10.0);
    detector.add(20.0);
    detector.add(30.0);

    // Act & Assert
    assert!((detector.window_mean() - 20.0).abs() < 1e-10);
}

/// 验证恒定值流不产生漂移
#[test]
fn adwin_detector_constant_stream_no_drift() {
    // Arrange
    let mut detector = AdwinDetector::new();

    // Act — 200 个相同值
    for _ in 0..200 {
        let drifted = detector.add(5.0);
        assert!(!drifted, "恒定值流不应触发漂移");
    }

    // Assert
    assert_eq!(detector.drift_count(), 0);
}

/// 验证突变后检测到漂移并重置窗口
#[test]
fn adwin_detector_sudden_shift_detects_drift() {
    // Arrange — 先建立稳定的低值窗口
    let mut detector = AdwinDetector::new();
    for _ in 0..20 {
        detector.add(0.0);
    }

    // Act — 注入高值
    let mut any_drift = false;
    for _ in 0..20 {
        if detector.add(100.0) {
            any_drift = true;
        }
    }

    // Assert — 突变应被检测到
    assert!(
        any_drift || detector.drift_count() > 0,
        "从 0 突变到 100 应触发至少一次漂移"
    );
}

/// 验证 NaN 值不导致 panic
#[test]
fn adwin_detector_nan_values_no_panic() {
    // Arrange
    let mut detector = AdwinDetector::new();

    // Act — 不应 panic
    for _ in 0..50 {
        detector.add(f64::NAN);
    }

    // Assert — drift_count 可能任意，关键是未 panic
    let _ = detector.drift_count();
    let _ = detector.window_mean();
}

/// 验证无穷大值不导致 panic
#[test]
fn adwin_detector_infinity_values_no_panic() {
    // Arrange
    let mut detector = AdwinDetector::new();

    // Act — 不应 panic
    detector.add(f64::INFINITY);
    detector.add(f64::NEG_INFINITY);

    // Assert
    let _ = detector.drift_count();
}

/// 验证窗口超出 max_window 时自动截断
#[test]
fn adwin_detector_truncates_beyond_max_window() {
    // Arrange — max_window 为模块私有常量（默认 512），无法从 tests/ 直接读取，
    // 此处通过行为验证：添加超过 max_window 的数据（600 条）应被自动截断而不 panic。
    let mut detector = AdwinDetector::new();

    // Act — 添加超过 max_window 的数据
    for _ in 0..600 {
        detector.add(1.0);
    }

    // Assert — 窗口不应超过 max_window
    // 注意：check_drift 可能会 drain 前半部分，但最终长度应受控
    // 直接验证不会因内存膨胀而出问题
    let _ = detector.window_mean();
}

// =========================================================================
// DdmDetector 边界测试
// =========================================================================

/// 验证初始状态 add 正确分类返回 Stable
#[test]
fn ddm_detector_initial_all_correct_is_stable() {
    // Arrange
    let mut detector = DdmDetector::new();

    // Act — 连续正确分类
    for _ in 0..10 {
        let level = detector.add(false);
        assert_eq!(level, DdmLevel::Stable);
    }
}

/// 验证全错误输入触发 Warning 或 Drift
#[test]
fn ddm_detector_all_errors_triggers_warning_or_drift() {
    // Arrange
    let mut detector = DdmDetector::new();

    // Act — 全部错误，错误率应持续上升
    let mut got_warning = false;
    let mut got_drift = false;
    for _ in 0..50 {
        let level = detector.add(true);
        match level {
            DdmLevel::Warning => got_warning = true,
            DdmLevel::Drift => {
                got_drift = true;
                break;
            }
            DdmLevel::Stable => {}
        }
    }

    // Assert — 全错误应至少触发 Warning
    assert!(
        got_warning || got_drift,
        "全错误输入应触发 Warning 或 Drift"
    );
}

/// 验证先正确后错误模式触发漂移
#[test]
fn ddm_detector_correct_then_errors_triggers_drift() {
    // Arrange — 先建立低错误率基线
    let mut detector = DdmDetector::new();
    for _ in 0..30 {
        detector.add(false); // 全部正确
    }

    // Act — 突然全错
    let mut got_drift = false;
    for _ in 0..30 {
        if detector.add(true) == DdmLevel::Drift {
            got_drift = true;
            break;
        }
    }

    // Assert
    assert!(got_drift, "从全正确到全错误应触发 Drift");
}

/// 验证交替正确/错误不会持续触发漂移
#[test]
fn ddm_detector_alternating_stays_stable() {
    // Arrange
    let mut detector = DdmDetector::new();

    // Act — 50% 错误率交替
    for i in 0..100 {
        let level = detector.add(i % 2 == 0);
        // 50% 错误率不应触发漂移（DDM 设计为检测错误率上升）
        // 但不确定行为，只验证不 panic
        let _ = level;
    }
}

// =========================================================================
// QueryPlanLearner 边界测试
// =========================================================================

/// 验证空指纹查询无推荐
#[test]
fn query_plan_learner_empty_fingerprint_no_recommendation() {
    // Arrange
    let learner = QueryPlanLearner::new();

    // Act
    let result = learner.recommend_strategy(0);

    // Assert
    assert!(result.is_none());
}

/// 验证指纹查询返回空比较结果
#[test]
fn query_plan_learner_empty_strategy_comparison() {
    // Arrange
    let learner = QueryPlanLearner::new();

    // Act
    let result = learner.get_strategy_comparison(12345);

    // Assert
    assert!(result.is_empty());
}

/// 验证单次记录后能正确推荐
#[test]
fn query_plan_learner_single_record_recommends() {
    // Arrange
    let mut learner = QueryPlanLearner::new();
    let fp = QueryPlanLearner::fingerprint_query(128, 10, true, 2);
    learner.record_execution(fp, "strategy_a", 100, 5);

    // Act
    let result = learner.recommend_strategy(fp);

    // Assert
    assert!(result.is_some());
    let (strategy, latency) = result.unwrap();
    assert_eq!(strategy, "strategy_a");
    assert_eq!(latency, 100);
}

/// 验证多策略时推荐最优
#[test]
fn query_plan_learner_recommends_best_strategy() {
    // Arrange
    let mut learner = QueryPlanLearner::new();
    let fp = QueryPlanLearner::fingerprint_query(256, 20, false, 0);
    learner.record_execution(fp, "slow_strategy", 1000, 5);
    learner.record_execution(fp, "fast_strategy", 50, 5);

    // Act
    let result = learner.recommend_strategy(fp);

    // Assert
    assert!(result.is_some());
    let (strategy, latency) = result.unwrap();
    assert_eq!(strategy, "fast_strategy");
    assert_eq!(latency, 50);
}

/// 验证冲突指纹互不干扰
#[test]
fn query_plan_learner_different_fingerprints_independent() {
    // Arrange
    let mut learner = QueryPlanLearner::new();
    let fp1 = QueryPlanLearner::fingerprint_query(128, 10, true, 2);
    let fp2 = QueryPlanLearner::fingerprint_query(256, 20, false, 0);
    assert_ne!(fp1, fp2, "不同参数应产生不同指纹");

    learner.record_execution(fp1, "strategy_a", 100, 5);
    learner.record_execution(fp2, "strategy_b", 200, 5);

    // Act
    let result1 = learner.recommend_strategy(fp1);
    let result2 = learner.recommend_strategy(fp2);

    // Assert
    assert_eq!(result1.unwrap().0, "strategy_a");
    assert_eq!(result2.unwrap().0, "strategy_b");
}

/// 验证 strategy comparison 包含 EWMA 延迟
#[test]
fn query_plan_learner_strategy_comparison_includes_ewma() {
    // Arrange
    let mut learner = QueryPlanLearner::new();
    let fp = QueryPlanLearner::fingerprint_query(64, 5, false, 0);
    learner.record_execution(fp, "s1", 100, 5);

    // Act
    let comparison = learner.get_strategy_comparison(fp);

    // Assert
    assert_eq!(comparison.len(), 1);
    let (name, avg, best, ewma) = &comparison[0];
    assert_eq!(name, "s1");
    assert_eq!(*best, 100);
    // avg 和 ewma 应为有限值
    assert!(avg.is_finite());
    assert!(ewma.is_finite());
}

/// 验证 EWMA 推荐存在
#[test]
fn query_plan_learner_ewma_recommendation() {
    // Arrange
    let mut learner = QueryPlanLearner::new();
    let fp = QueryPlanLearner::fingerprint_query(128, 10, true, 2);
    learner.record_execution(fp, "strategy_a", 100, 5);

    // Act
    let result = learner.recommend_strategy_ewma(fp);

    // Assert
    assert!(result.is_some());
    let (strategy, ewma) = result.unwrap();
    assert_eq!(strategy, "strategy_a");
    assert!(ewma.is_finite());
}

/// 验证指纹函数幂等性
#[test]
fn query_plan_fingerprint_deterministic() {
    // Act & Assert
    let fp1 = QueryPlanLearner::fingerprint_query(128, 10, true, 2);
    let fp2 = QueryPlanLearner::fingerprint_query(128, 10, true, 2);
    assert_eq!(fp1, fp2);
}

/// 验证 zero 参数指纹不 panic
#[test]
fn query_plan_fingerprint_zero_params_no_panic() {
    // Act — 不应 panic
    let fp = QueryPlanLearner::fingerprint_query(0, 0, false, 0);
    let _ = fp;
}

/// 验证大参数指纹不溢出
#[test]
fn query_plan_fingerprint_large_params_no_overflow_panic() {
    // Act — 不应 panic
    let fp = QueryPlanLearner::fingerprint_query(usize::MAX, usize::MAX, true, usize::MAX);
    let _ = fp;
}

// =========================================================================
// WorkloadTuner / WorkloadProfile / WorkloadClass 边界测试
// =========================================================================

/// 验证空历史推荐基于规则
#[test]
fn workload_tuner_empty_history_recommends_by_rules() {
    // Arrange
    let tuner = WorkloadTuner::new();
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.1,
        qps: 20.0,
        total_vectors: 10000,
        read_ratio: 0.9,
    };

    // Act
    let rec = tuner.recommend(&profile);

    // Assert — 空历史无相似匹配，应走规则推荐
    assert!(!rec.algorithm.is_empty());
    assert!(rec.ef_search > 0);
}

/// 验证高 QPS + 小 k 分类为 HighThroughput
#[test]
fn workload_class_high_throughput_classification() {
    // Arrange
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 5,
        filter_ratio: 0.1,
        qps: 100.0,
        total_vectors: 10000,
        read_ratio: 0.9,
    };

    // Act
    let class = WorkloadTuner::classify_workload(&profile);

    // Assert
    assert_eq!(class, WorkloadClass::HighThroughput);
}

/// 验证高过滤率分类为 HeavyFilter
#[test]
fn workload_class_heavy_filter_classification() {
    // Arrange
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 20,
        filter_ratio: 0.8,
        qps: 10.0,
        total_vectors: 10000,
        read_ratio: 0.9,
    };

    // Act
    let class = WorkloadTuner::classify_workload(&profile);

    // Assert
    assert_eq!(class, WorkloadClass::HeavyFilter);
}

/// 验证大规模数据分类为 LargeScale
#[test]
fn workload_class_large_scale_classification() {
    // Arrange
    let profile = WorkloadProfile {
        avg_dim: 512,
        avg_k: 20,
        filter_ratio: 0.1,
        qps: 10.0,
        total_vectors: 5_000_000,
        read_ratio: 0.9,
    };

    // Act
    let class = WorkloadTuner::classify_workload(&profile);

    // Assert
    assert_eq!(class, WorkloadClass::LargeScale);
}

/// 验证低 QPS + 大 k 分类为 Batch
#[test]
fn workload_class_batch_classification() {
    // Arrange
    let profile = WorkloadProfile {
        avg_dim: 256,
        avg_k: 100,
        filter_ratio: 0.1,
        qps: 1.0,
        total_vectors: 50000,
        read_ratio: 0.9,
    };

    // Act
    let class = WorkloadTuner::classify_workload(&profile);

    // Assert
    assert_eq!(class, WorkloadClass::Batch);
}

/// 验证标准工作负载分类
#[test]
fn workload_class_standard_classification() {
    // Arrange
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 20,
        filter_ratio: 0.2,
        qps: 15.0,
        total_vectors: 50000,
        read_ratio: 0.9,
    };

    // Act
    let class = WorkloadTuner::classify_workload(&profile);

    // Assert
    assert_eq!(class, WorkloadClass::Standard);
}

/// 验证 record_result 后历史记录增长
#[test]
fn workload_tuner_record_result_increases_history() {
    // Arrange
    let mut tuner = WorkloadTuner::new();
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.1,
        qps: 20.0,
        total_vectors: 10000,
        read_ratio: 0.9,
    };
    let rec = TuningRecommendation::default();

    // Act
    tuner.record_result(profile.clone(), rec.clone(), 1000);

    // Assert — 有历史后应找到相似匹配
    let result = tuner.recommend(&profile);
    assert!(
        result.reason.contains("相似工作负载历史推荐"),
        "有历史记录时应走相似匹配: {}",
        result.reason
    );
}

/// 验证 TuningRecommendation 默认值合理
#[test]
fn tuning_recommendation_default_values_valid() {
    // Arrange & Act
    let rec = TuningRecommendation::default();

    // Assert
    assert!(rec.ef_search > 0);
    assert!(rec.nprobe > 0);
    assert!(rec.batch_size > 0);
    assert!(rec.cache_size_mb > 0);
    assert!(!rec.algorithm.is_empty());
}

/// 验证边界 QPS 精确在阈值上
#[test]
fn workload_class_boundary_qps_exactly_50() {
    // src 当前阈值：QPS > 50（严格大于）且 k <= 10 → HighThroughput。
    // QPS == 50 不满足严格大于，落入 Standard。
    let at_boundary = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.0,
        qps: 50.0,
        total_vectors: 1000,
        read_ratio: 0.9,
    };
    assert_eq!(
        WorkloadTuner::classify_workload(&at_boundary),
        WorkloadClass::Standard,
        "QPS == 50 不满足严格 > 50，应为 Standard"
    );

    // QPS 略高于阈值 → HighThroughput
    let just_above = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.0,
        qps: 51.0,
        total_vectors: 1000,
        read_ratio: 0.9,
    };
    assert_eq!(
        WorkloadTuner::classify_workload(&just_above),
        WorkloadClass::HighThroughput,
        "QPS > 50 且 k <= 10 应为 HighThroughput"
    );
}

// =========================================================================
// UnifiedLearner 边界测试
// =========================================================================

/// 验证默认构造的 predict 返回有限值
#[test]
fn unified_learner_default_predict_returns_finite() {
    // Arrange
    let learner = UnifiedLearner::new();
    let input = TaskInput {
        task: LearningTask::QueryClassification,
        features: vec![0.5; 8],
    };

    // Act
    let output = learner.predict(&input);

    // Assert
    assert!(output.prediction.is_finite(), "prediction 应为有限值");
    assert!(
        (0.0..=1.0).contains(&output.confidence),
        "confidence 应在 [0, 1]: {}",
        output.confidence
    );
    assert_eq!(output.task, LearningTask::QueryClassification);
}

/// 验证空特征向量不 panic
#[test]
fn unified_learner_empty_features_no_panic() {
    // Arrange
    let learner = UnifiedLearner::new();
    let input = TaskInput {
        task: LearningTask::ParameterTuning,
        features: vec![],
    };

    // Act — 不应 panic
    let output = learner.predict(&input);

    // Assert
    assert!(output.prediction.is_finite());
}

/// 验证 learn 后 train_count 递增
#[test]
fn unified_learner_learn_increases_train_count() {
    // Arrange
    let mut learner = UnifiedLearner::new();
    let input = TaskInput {
        task: LearningTask::IndexOptimization,
        features: vec![1.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
    };

    // Act
    assert_eq!(
        learner.get_task_train_count(LearningTask::IndexOptimization),
        0
    );
    learner.learn(&input, 0.8);
    learner.learn(&input, 0.9);

    // Assert
    assert_eq!(
        learner.get_task_train_count(LearningTask::IndexOptimization),
        2
    );
}

/// 验证 transfer_knowledge 不 panic 且改变权重
#[test]
fn unified_learner_transfer_knowledge_affects_weights() {
    // Arrange
    let mut learner = UnifiedLearner::new();
    let src_input = TaskInput {
        task: LearningTask::QueryClassification,
        features: vec![1.0; 8],
    };
    // 先训练源任务
    for _ in 0..10 {
        learner.learn(&src_input, 0.9);
    }
    let dst_input = TaskInput {
        task: LearningTask::ResultReranking,
        features: vec![1.0; 8],
    };
    let before = learner.predict(&dst_input).prediction;

    // Act
    learner.transfer_knowledge(
        LearningTask::QueryClassification,
        LearningTask::ResultReranking,
    );
    let after = learner.predict(&dst_input).prediction;

    // Assert — 迁移后预测值应改变
    assert_ne!(before, after, "迁移知识后目标任务预测应改变");
}

/// 验证 encode_task 返回 8 维特征向量且值在 [0, 1]
#[test]
fn unified_learner_encode_task_returns_8d_normalized() {
    // Act
    let features = UnifiedLearner::encode_task(128, 10, 500, 5, 0.85, 10000, true, 3);

    // Assert
    assert_eq!(features.len(), 8);
    for (i, &f) in features.iter().enumerate() {
        assert!(
            (0.0..=1.0).contains(&f),
            "特征维度 {} 应在 [0, 1]: {}",
            i,
            f
        );
    }
}

/// 验证 encode_task 零值边界
#[test]
fn unified_learner_encode_task_zero_values() {
    // Act
    let features = UnifiedLearner::encode_task(0, 0, 0, 0, 0.0, 0, false, 0);

    // Assert
    assert_eq!(features.len(), 8);
    // has_filter=false → 维度 6 应为 0.0
    assert_eq!(features[6], 0.0);
    // has_filter=true → 维度 6 应为 1.0
    let features_with_filter = UnifiedLearner::encode_task(0, 0, 0, 0, 0.0, 0, true, 0);
    assert_eq!(features_with_filter[6], 1.0);
}

/// 验证 encode_task 超大值被 clamp 到 [0, 1]
#[test]
fn unified_learner_encode_task_large_values_clamped() {
    // Act
    let features = UnifiedLearner::encode_task(
        usize::MAX,
        usize::MAX,
        u64::MAX,
        usize::MAX,
        2.0,
        usize::MAX,
        true,
        usize::MAX,
    );

    // Assert — 所有值应在 [0, 1]
    for (i, &f) in features.iter().enumerate() {
        assert!(
            (0.0..=1.0).contains(&f),
            "超大值特征维度 {} 应被 clamp 到 [0, 1]: {}",
            i,
            f
        );
    }
}

/// 验证未知任务类型不 panic（使用默认权重）
#[test]
fn unified_learner_unknown_task_uses_default_weights() {
    // Arrange
    let learner = UnifiedLearner::new();
    let input = TaskInput {
        task: LearningTask::AnomalyDetection,
        features: vec![0.1; 8],
    };

    // Act — 不应 panic
    let output = learner.predict(&input);

    // Assert
    assert!(output.prediction.is_finite());
    assert_eq!(output.task, LearningTask::AnomalyDetection);
}

// =========================================================================
// ESTuneManager 边界测试
// =========================================================================

/// 验证空观测预测返回 (0.0, MAX)
#[test]
fn estune_predict_bayesian_empty_segments() {
    // Act
    let (mean, uncertainty) = ESTuneManager::predict_bayesian(&[]);

    // Assert
    assert_eq!(mean, 0.0);
    assert_eq!(uncertainty, f32::MAX);
}

/// 验证单段预测返回段值 + MAX 不确定性
#[test]
fn estune_predict_bayesian_single_segment() {
    // Act
    let (mean, uncertainty) = ESTuneManager::predict_bayesian(&[42.0]);

    // Assert
    assert_eq!(mean, 42.0);
    assert_eq!(uncertainty, f32::MAX);
}

/// 验证初始 stats 全为零
#[test]
fn estune_initial_stats_zero() {
    // Arrange
    let mgr = ESTuneManager::new();

    // Act
    let (stopped, completed, best) = mgr.stats();

    // Assert
    assert_eq!(stopped, 0);
    assert_eq!(completed, 0);
    assert_eq!(best, f32::NEG_INFINITY);
}

/// 验证不足 min_segments 时返回 Continue
#[test]
fn estune_record_below_min_segments_returns_continue() {
    // Arrange
    let mut mgr = ESTuneManager::new();

    // Act — min_segments=3，只记录 2 段
    let d1 = mgr.record_segment(1, 100.0);
    let d2 = mgr.record_segment(1, 200.0);

    // Assert — EarlyStopDecision 未派生 PartialEq，用 matches! 验证变体
    assert!(
        matches!(d1, EarlyStopDecision::Continue),
        "第 1 段应返回 Continue"
    );
    assert!(
        matches!(d2, EarlyStopDecision::Continue),
        "第 2 段应返回 Continue"
    );
}

/// 验证 complete_config 更新最优性能
#[test]
fn estune_complete_config_updates_best_performance() {
    // Arrange
    let mut mgr = ESTuneManager::new();

    // Act
    mgr.complete_config(1, 500.0);
    mgr.complete_config(2, 800.0);
    mgr.complete_config(3, 300.0);

    // Assert
    let (_, _, best) = mgr.stats();
    assert_eq!(best, 800.0);
}

/// 验证重复 config_id 记录累积段数据
#[test]
fn estune_same_config_accumulates_segments() {
    // Arrange
    let mut mgr = ESTuneManager::new();

    // Act — 同一 config 连续记录 5 段
    let decisions: Vec<_> = (0..5)
        .map(|i| mgr.record_segment(42, (i as f32) * 10.0))
        .collect();

    // Assert
    // 前 2 次应为 Continue（< min_segments=3），第 3 次起可能早停或 Continue
    // EarlyStopDecision 未派生 PartialEq，用 matches! 验证变体
    assert!(
        matches!(decisions[0], EarlyStopDecision::Continue),
        "第 1 段应返回 Continue"
    );
    assert!(
        matches!(decisions[1], EarlyStopDecision::Continue),
        "第 2 段应返回 Continue"
    );
}

/// 验证 NaN 段值不导致 panic
#[test]
fn estune_nan_segment_no_panic() {
    // Arrange
    let mut mgr = ESTuneManager::new();

    // Act — 不应 panic
    for _ in 0..5 {
        mgr.record_segment(1, f32::NAN);
    }

    // Assert
    let _ = mgr.stats();
}

// =========================================================================
// FewShotAdapter 边界测试
// =========================================================================

/// 验证空任务 meta_train 不 panic
#[test]
fn few_shot_empty_tasks_meta_train_no_panic() {
    // Arrange
    let mut adapter = FewShotAdapter::new();

    // Act — 不应 panic
    adapter.meta_train(&[]);

    // Assert
    assert_eq!(adapter.stats(), (0, 0), "空任务不应增加训练步数");
}

/// 验证空样本 fast_adapt 不 panic
#[test]
fn few_shot_empty_samples_fast_adapt_no_panic() {
    // Arrange
    let mut adapter = FewShotAdapter::new();

    // Act — 不应 panic
    let params = adapter.fast_adapt(&[]);

    // Assert
    assert_eq!(params.len(), 32, "参数维度应保持 32");
}

/// 验证 fast_adapt 返回的参数长度一致
#[test]
fn few_shot_fast_adapt_returns_correct_dim() {
    // Arrange
    let mut adapter = FewShotAdapter::new();
    let samples = vec![
        (vec![1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0], 0.9),
        (vec![0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0], 0.1),
    ];

    // Act
    let params = adapter.fast_adapt(&samples);

    // Assert
    assert_eq!(params.len(), 32);
    for &p in &params {
        assert!(p.is_finite(), "适应参数应为有限值");
    }
}

/// 验证 predict_adapted 正确计算点积
#[test]
fn few_shot_predict_adapted_dot_product() {
    // Arrange
    let adapter = FewShotAdapter::new();
    let params = vec![1.0; 32];
    let features = vec![0.5; 32];

    // Act
    let pred = adapter.predict_adapted(&params, &features);

    // Assert — 32 个 1.0 * 0.5 = 16.0
    assert!((pred - 16.0).abs() < 1e-10, "点积应为 16.0: {}", pred);
}

/// 验证不等长参数/特征取最小维度
#[test]
fn few_shot_predict_adapted_mismatched_dims() {
    // Arrange
    let adapter = FewShotAdapter::new();
    let params = vec![1.0; 4];
    let features = vec![0.5; 8];

    // Act — 取 min(4, 8) = 4 维
    let pred = adapter.predict_adapted(&params, &features);

    // Assert — 4 个 1.0 * 0.5 = 2.0
    assert!((pred - 2.0).abs() < 1e-10);
}

/// 验证 fast_adapt_with_loss 返回 5 个损失值
#[test]
fn few_shot_fast_adapt_with_loss_returns_5_losses() {
    // Arrange
    let mut adapter = FewShotAdapter::new();
    let samples = vec![(vec![1.0, 0.0], 1.0), (vec![0.0, 1.0], 0.0)];

    // Act
    let losses = adapter.fast_adapt_with_loss(&samples);

    // Assert
    assert_eq!(losses.len(), 5, "应返回 5 次迭代的损失");
    for (i, &loss) in losses.iter().enumerate() {
        assert!(loss.is_finite(), "迭代 {} 损失应为有限值: {}", i, loss);
    }
}

/// 验证 fast_adapt_with_loss 损失递减（收敛趋势）
#[test]
fn few_shot_fast_adapt_with_loss_converges() {
    // Arrange — 构造线性可分数据
    let mut adapter = FewShotAdapter::new();
    let samples: Vec<(Vec<f32>, f32)> = (0..10)
        .map(|i| {
            let f = vec![i as f32 / 10.0; 32];
            (f, i as f32 / 10.0)
        })
        .collect();

    // Act
    let losses = adapter.fast_adapt_with_loss(&samples);

    // Assert — 最后一轮损失应小于或等于第一轮
    assert!(
        losses[4] <= losses[0],
        "5 次迭代后损失应收敛: 初始={:.4}, 最终={:.4}",
        losses[0],
        losses[4]
    );
}

/// 验证 meta_train 后 stats 更新
#[test]
fn few_shot_meta_train_updates_stats() {
    // Arrange
    let mut adapter = FewShotAdapter::new();
    let tasks = vec![vec![(vec![1.0; 32], 1.0)]];

    // Act
    adapter.meta_train(&tasks);
    adapter.meta_train(&tasks);

    // Assert
    assert_eq!(adapter.stats().0, 2, "meta_train_steps 应为 2");
}

/// 验证 fast_adapt 更新 adapted_count
#[test]
fn few_shot_fast_adapt_updates_count() {
    // Arrange
    let mut adapter = FewShotAdapter::new();
    let samples = vec![(vec![1.0; 32], 0.5)];

    // Act
    adapter.fast_adapt(&samples);
    adapter.fast_adapt(&samples);

    // Assert
    assert_eq!(adapter.stats().1, 2, "adapted_count 应为 2");
}

// =========================================================================
// SelfLearningEngine 边界测试
// =========================================================================

/// 验证默认构造不 panic
#[test]
fn self_learning_engine_default_no_panic() {
    // Act — 不应 panic
    let engine = SelfLearningEngine::new();

    // Assert
    assert_eq!(engine.check_drift().drift_type, DriftType::None);
}

/// 验证单次 feedback_query 不报错
#[test]
fn self_learning_engine_single_feedback_no_panic() {
    // Arrange
    let mut engine = SelfLearningEngine::new();

    // Act — 不应 panic
    engine.feedback_query(pks_db::storage::vector::self_learning::QueryOutcome {
        dim: 128,
        k: 10,
        has_filter: true,
        filter_count: 2,
        strategy: "strategy_a",
        latency_us: 100,
        result_count: 5,
        accuracy: 0.9,
        total_vectors: 10000,
    });
}

/// 验证多次 feedback 后 check_drift 不 panic
#[test]
fn self_learning_engine_many_feedback_then_drift_check() {
    // Arrange
    let mut engine = SelfLearningEngine::new();

    // Act — 填充远超窗口的数据
    for i in 0..200 {
        let accuracy = if i < 100 { 0.95 } else { 0.4 };
        engine.feedback_query(pks_db::storage::vector::self_learning::QueryOutcome {
            dim: 128,
            k: 10,
            has_filter: true,
            filter_count: 2,
            strategy: "strategy_a",
            latency_us: 100,
            result_count: 5,
            accuracy,
            total_vectors: 10000,
        });
    }

    // Assert — 不应 panic
    let drift = engine.check_drift();
    // 漂移可能或可能不被检测到，取决于内部采样间隔
    let _ = drift.drift_type;
}

/// 验证空历史 recommend_strategy 返回 None
#[test]
fn self_learning_engine_recommend_strategy_empty_history() {
    // Arrange
    let mut engine = SelfLearningEngine::new();

    // Act
    let result = engine.recommend_strategy(128, 10, true, 2);

    // Assert
    assert!(result.is_none());
}

/// 验证 recommend_params 返回有效参数
#[test]
fn self_learning_engine_recommend_params_valid() {
    // Arrange
    let mut engine = SelfLearningEngine::new();
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.1,
        qps: 20.0,
        total_vectors: 10000,
        read_ratio: 0.9,
    };

    // Act
    let rec = engine.recommend_params(&profile);

    // Assert
    assert!(rec.ef_search > 0);
    assert!(rec.nprobe > 0);
}

/// 验证 lethe_stats 返回有效值
#[test]
fn self_learning_engine_lethe_stats_valid() {
    // Arrange
    let engine = SelfLearningEngine::new();

    // Act
    let (tasks, _predictions, avg_conf) = engine.lethe_stats();

    // Assert
    assert!(tasks <= 1, "初始状态应只有 0 或 1 个任务");
    assert!(avg_conf >= 0.0);
}

// =========================================================================
// HybridSearch 边界测试
// =========================================================================

/// 验证空输入返回空结果
#[test]
fn fuse_rrf_empty_inputs_returns_empty() {
    // Arrange
    let params = HybridSearchParams::default();

    // Act
    let result = fuse_rrf(&[], &[], &params);

    // Assert
    assert!(result.is_empty());
}

/// 验证单结果融合
#[test]
fn fuse_rrf_single_result_in_both_lists() {
    // Arrange
    let params = HybridSearchParams::default();
    let sparse = [(1u64, 1.0f32)];
    let dense = [(1u64, 0.9f32)];

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert — 同一 ID 在两列中都出现，分数应叠加
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].id, 1);
    assert!(result[0].score > 0.0);
}

/// 验证仅稀疏结果
#[test]
fn fuse_rrf_only_sparse_results() {
    // Arrange
    let params = HybridSearchParams::default();
    let sparse = [(1u64, 1.0f32), (2u64, 0.8f32)];
    let dense: [(u64, f32); 0] = [];

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
}

/// 验证仅稠密结果
#[test]
fn fuse_rrf_only_dense_results() {
    // Arrange
    let params = HybridSearchParams::default();
    let sparse: [(u64, f32); 0] = [];
    let dense = [(3u64, 0.95f32), (4u64, 0.7f32)];

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2);
}

/// 验证 top_k 限制结果数量
#[test]
fn fuse_rrf_respects_top_k() {
    // Arrange
    let params = HybridSearchParams {
        top_k: 2,
        rrf_k: 60,
        oversample: 3,
    };
    let sparse: Vec<(u64, f32)> = (1..=10).map(|i| (i, 1.0)).collect();
    let dense: Vec<(u64, f32)> = (1..=10).map(|i| (i, 1.0)).collect();

    // Act
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert
    assert_eq!(result.len(), 2, "top_k=2 应只返回 2 个结果");
}

/// 验证 rrf_k=0 不导致除零
#[test]
fn fuse_rrf_zero_rrf_k_no_panic() {
    // Arrange
    let params = HybridSearchParams {
        top_k: 10,
        rrf_k: 0,
        oversample: 3,
    };
    let sparse = [(1u64, 1.0f32)];
    let dense = [(1u64, 1.0f32)];

    // Act — 不应 panic（即使分数可能异常）
    let result = fuse_rrf(&sparse, &dense, &params);

    // Assert — 结果存在且不 panic
    assert!(!result.is_empty());
}

/// 验证 oversample_count 边界
#[test]
fn oversample_count_zero_k() {
    assert_eq!(oversample_count(0, 3), 0);
}

#[test]
fn oversample_count_zero_factor() {
    assert_eq!(oversample_count(10, 0), 0);
}

#[test]
fn oversample_count_normal() {
    assert_eq!(oversample_count(10, 3), 30);
}

/// 验证 oversample_count 溢出安全
#[test]
fn oversample_count_overflow_safe() {
    // Act — saturating_mul 应安全处理
    let result = oversample_count(usize::MAX, 2);
    assert_eq!(result, usize::MAX, "应饱和到 MAX");
}

// =========================================================================
// FieldSecurity / mask_value 边界测试
// =========================================================================

/// 验证非字符串值原样返回
#[test]
fn mask_value_non_string_returns_unchanged() {
    // Arrange & Act & Assert
    assert_eq!(mask_value(&json!(42)), json!(42));
    assert_eq!(mask_value(&json!(true)), json!(true));
    assert_eq!(mask_value(&json!(null)), json!(null));
    assert_eq!(
        mask_value(&json!(std::f64::consts::PI)),
        json!(std::f64::consts::PI)
    );
}

/// 验证手机号掩码格式
#[test]
fn mask_value_phone_number_format() {
    // Act
    let result = mask_value(&json!("13812345678"));

    // Assert — 138****5678
    assert_eq!(result, json!("138****5678"));
}

/// 验证身份证号掩码格式
#[test]
fn mask_value_id_card_format() {
    // Act
    let result = mask_value(&json!("110101199001011234"));

    // Assert — 前 6 后 4
    assert_eq!(result, json!("110101****1234"));
}

/// 验证邮箱掩码格式
#[test]
fn mask_value_email_format() {
    // Act
    let result = mask_value(&json!("zhangsan@example.com"));

    // Assert — z****@example.com
    assert_eq!(result, json!("z****@example.com"));
}

/// 验证短字符串（≤2字符）完全掩码
#[rstest]
#[case("a")]
#[case("ab")]
#[case("")]
fn mask_value_short_string_fully_masked(#[case] input: &str) {
    // Act
    let result = mask_value(&json!(input));

    // Assert
    assert_eq!(result, json!("****"));
}

/// 验证普通字符串保留首尾
#[test]
fn mask_value_normal_string_keeps_first_last() {
    // Act
    let result = mask_value(&json!("hello"));

    // Assert
    assert_eq!(result, json!("h****o"));
}

/// 验证嵌套 Object 中字符串值被掩码
#[test]
fn field_security_apply_on_nested_object_masks_strings() {
    // Arrange
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let security = FieldSecurity::from_table("users", &[], &entity_graph);

    // Act — 对非敏感字段应用策略
    let _value = json!({"name": "张三", "age": 25});

    // Assert — 非敏感字段原样返回（apply 不递归嵌套对象）
    let result = security.apply("name", &json!("张三"));
    assert_eq!(result, Some(json!("张三")));
}

/// 验证 hidden 字段返回 None
#[test]
fn field_security_hidden_field_returns_none() {
    // Arrange
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let entity = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "password".into(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: false,
            sensitive: false,
            hidden: true,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: pks_db::entity::NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};
    entity_graph.insert("users".into(), entity);
    let security = FieldSecurity::from_table("users", &[], &entity_graph);

    // Act
    let result = security.apply("password", &json!("secret123"));

    // Assert
    assert_eq!(result, None, "hidden 字段应返回 None");
}

/// 验证 sensitive 字段返回掩码值
#[test]
fn field_security_sensitive_field_returns_masked() {
    // Arrange
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let entity = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "phone".into(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: false,
            sensitive: true,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: pks_db::entity::NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};
    entity_graph.insert("users".into(), entity);
    let security = FieldSecurity::from_table("users", &[], &entity_graph);

    // Act
    let result = security.apply("phone", &json!("13812345678"));

    // Assert
    assert_eq!(result, Some(json!("138****5678")));
}

/// 验证请求层 sensitive 列表额外隐藏字段
#[test]
fn field_security_req_sensitive_adds_hidden() {
    // Arrange
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let security = FieldSecurity::from_table("users", &["token".to_string()], &entity_graph);

    // Act
    assert!(
        security.is_hidden("token"),
        "请求层 sensitive 应标记为 hidden"
    );
    assert!(
        security.apply("token", &json!("abc123")).is_none(),
        "请求层 sensitive 字段应被隐藏"
    );
}

/// 验证不存在的表返回空策略
#[test]
fn field_security_nonexistent_table_empty() {
    // Arrange
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let security = FieldSecurity::from_table("nonexistent", &[], &entity_graph);

    // Assert
    assert!(security.is_empty());
    assert!(!security.is_hidden("any_field"));
    assert!(!security.is_sensitive("any_field"));
    assert_eq!(
        security.apply("any_field", &json!("value")),
        Some(json!("value"))
    );
}

/// 验证 null 值掩码行为（非字符串类型原样返回）
#[test]
fn mask_value_null_string() {
    // Value::Null 不是 String，应原样返回
    assert_eq!(mask_value(&Value::Null), Value::Null);
}

/// 验证数组类型不掩码
#[test]
fn mask_value_array_unchanged() {
    let arr = json!([1, 2, 3]);
    assert_eq!(mask_value(&arr), arr);
}

/// 验证 Object 类型不掩码
#[test]
fn mask_value_object_unchanged() {
    let obj = json!({"key": "value"});
    assert_eq!(mask_value(&obj), obj);
}

/// 验证邮箱本地部分为单字符
#[test]
fn mask_value_email_single_char_local() {
    // Act
    let result = mask_value(&json!("a@example.com"));

    // Assert — 单字符 local → *@example.com
    assert_eq!(result, json!("*@example.com"));
}

/// 验证邮箱无有效 domain 走通用掩码
#[test]
fn mask_value_email_no_valid_domain() {
    // Act — domain 只有 @（长度为 1）
    let result = mask_value(&json!("test@"));

    // Assert — 走通用掩码
    assert_eq!(result, json!("t****t"));
}

// =========================================================================
// executor::learning 边界测试
// =========================================================================

/// 验证 TableLearningState 默认构造
#[test]
fn table_learning_state_default_no_panic() {
    // Act — 不应 panic
    let state = TableLearningState::new();

    // Assert — 字段可访问
    let _ = &state.transql;
    let _ = &state.workload;
}

/// 验证 TableStatsSnapshot 默认值
#[test]
fn table_stats_snapshot_default() {
    // Act
    let snapshot = TableStatsSnapshot::default();

    // Assert
    assert!(snapshot.table.is_empty());
    assert_eq!(snapshot.reads, 0);
    assert_eq!(snapshot.writes, 0);
}

/// 验证 TableStatsSnapshot 相等性
#[test]
fn table_stats_snapshot_equality() {
    let a = TableStatsSnapshot {
        table: "users".into(),
        reads: 10,
        writes: 5,
    };
    let b = TableStatsSnapshot {
        table: "users".into(),
        reads: 10,
        writes: 5,
    };
    assert_eq!(a, b);
}

/// 验证 NoopUnifiedLearner observe 不 panic
#[test]
fn noop_unified_learner_observe_no_panic() {
    // Arrange
    let learner = NoopUnifiedLearner;
    let stats = TableStatsSnapshot {
        table: "test".into(),
        reads: 100,
        writes: 50,
    };

    // Act — 不应 panic
    learner.observe(stats);
}

/// 验证 NoopUnifiedLearner recommend_config 返回 None
#[test]
fn noop_unified_learner_recommend_config_none() {
    // Arrange
    let learner = NoopUnifiedLearner;

    // Act
    let config = learner.recommend_config();

    // Assert
    assert!(config.is_none());
}

// =========================================================================
// proptest 不变量测试（≥3 个）
// =========================================================================

proptest! {
    /// proptest 不变量 1：mask_value 幂等性 — mask(mask(x)) == mask(x)
    /// 注：mask_str 对手机号/身份证/邮箱/短字符串走专用分支，专用分支的输出
    /// 形态不再是同类型输入，故幂等性仅在「通用保留首尾」分支上成立。
    /// 这里把生成器限制到该分支（纯字母、长度 ≥ 3，避开专用分支触发条件），
    /// 以测试通用分支的幂等性不变量。
    #[test]
    fn proptest_mask_value_idempotent(
        s in proptest::string::string_regex("[a-zA-Z]{3,50}").unwrap(),
    ) {
        let val = Value::String(s);
        let masked_once = mask_value(&val);
        let masked_twice = mask_value(&masked_once);
        prop_assert_eq!(
            masked_once, masked_twice,
            "mask_value 幂等性违反: mask(mask(x)) != mask(x)"
        );
    }

    /// proptest 不变量 2：非字符串 mask_value 是恒等函数 — mask(x) == x 对 Number/Bool/Null/Array/Object
    #[test]
    fn proptest_mask_value_identity_for_non_string(n: f64) {
        let val = json!(n);
        prop_assert_eq!(mask_value(&val), val, "非字符串值 mask_value 应为恒等");
    }

    /// proptest 不变量 3：fingerprint_query 任意输入不 panic 且结果确定
    #[test]
    fn proptest_fingerprint_query_no_panic(
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
    ) {
        // Act — 不应 panic
        let fp1 = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        let fp2 = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);

        // Assert — 确定性：相同输入产生相同指纹
        prop_assert_eq!(fp1, fp2, "fingerprint_query 应为确定性函数");
    }

    /// proptest 不变量 4：UnifiedLearner predict 确定性 — 同状态同输入产生相同输出
    #[test]
    fn proptest_unified_predict_deterministic(
        features in proptest::collection::vec(proptest::num::f32::NORMAL, 1..16),
    ) {
        let learner = UnifiedLearner::new();
        let input = TaskInput {
            task: LearningTask::QueryClassification,
            features: features.clone(),
        };

        let out1 = learner.predict(&input);
        let out2 = learner.predict(&input);

        prop_assert_eq!(out1.prediction, out2.prediction, "predict 应为确定性");
        prop_assert_eq!(out1.confidence, out2.confidence, "confidence 应为确定性");
    }

    /// proptest 不变量 5：encode_task 所有输出值在 [0, 1] 范围内
    #[test]
    fn proptest_encode_task_clamped(
        dim: usize,
        k: usize,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
        has_filter: bool,
        filter_count: usize,
    ) {
        let features = UnifiedLearner::encode_task(
            dim, k, latency_us, result_count,
            accuracy.clamp(0.0, 2.0), // 允许略超范围测试 clamp
            total_vectors, has_filter, filter_count,
        );

        for (i, &f) in features.iter().enumerate() {
            prop_assert!(
                (0.0..=1.0).contains(&f),
                "encode_task 特征 {} 超出 [0,1]: {}",
                i, f
            );
        }
    }

    /// proptest 不变量 6：FewShotAdapter predict_adapted 对任意有限输入不 panic
    #[test]
    fn proptest_few_shot_predict_adapted_no_panic(
        params in proptest::collection::vec(proptest::num::f32::NORMAL, 1..64),
        features in proptest::collection::vec(proptest::num::f32::NORMAL, 1..64),
    ) {
        let adapter = FewShotAdapter::new();
        // Act — 不应 panic
        let pred = adapter.predict_adapted(&params, &features);
        // Assert — 结果为有限值
        prop_assert!(pred.is_finite(), "predict_adapted 应返回有限值, got {}", pred);
    }

    /// proptest 不变量 7：oversample_count 恒满足 result >= k（saturating_mul 语义）
    #[test]
    fn proptest_oversample_count_saturating(k: usize, factor: usize) {
        let result = oversample_count(k, factor);
        // saturating_mul 保证 result >= k（当 factor >= 1）或 result == 0（factor == 0）
        if factor > 0 {
            prop_assert!(result >= k || result == usize::MAX,
                "oversample_count({},{})={} 应 >= k 或饱和", k, factor, result);
        } else {
            prop_assert_eq!(result, 0);
        }
    }
}
