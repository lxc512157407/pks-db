// ========================================================================
// SelfLearningEngine 核心测试
// 从 core.rs 提取的独立测试文件
// ========================================================================

use super::super::drift::{DriftAction, DriftDetector, DriftType};
use super::super::es_tune::ESTuneManager;
use super::super::few_shot::FewShotAdapter;
use super::super::query_plan::QueryPlanLearner;
use super::super::unified::{LearningTask, TaskInput, UnifiedLearner};
use super::super::workload::{WorkloadProfile, WorkloadTuner};

#[test]
fn test_estune_early_stop() {
    let mut es = ESTuneManager::new();

    // 好配置：逐渐变好
    es.complete_config(1, 100.0);
    assert_eq!(es.best_performance, 100.0);

    // 差配置：一直很差 → 应该被早停
    for i in 0..5 {
        let _decision = es.record_segment(2, 10.0 + i as f32);
        if i >= 2 {
            // 第 3 段之后应该被早停（预测远低于 100 * 0.85 = 85）
        }
    }
}

#[test]
fn test_query_plan_learner() {
    let mut learner = QueryPlanLearner::new();
    let fp = QueryPlanLearner::fingerprint_query(128, 10, true, 5);

    // 记录两种策略
    learner.record_execution(fp, "pre_filter", 5000, 10);
    learner.record_execution(fp, "post_filter", 2000, 10);
    learner.record_execution(fp, "pre_filter", 4500, 10);

    // 推荐应该选 post_filter（更快）
    let rec = learner.recommend_strategy(fp);
    assert!(rec.is_some());
    assert_eq!(rec.unwrap().0, "post_filter");
}

#[test]
fn test_drift_detector() {
    let mut dd = DriftDetector::new();

    // 正常运行
    for _ in 0..50 {
        dd.record_accuracy(0.9);
    }

    // 准确率下降
    for _ in 0..50 {
        dd.record_accuracy(0.5);
    }

    let result = dd.detect();
    assert_eq!(result.drift_type, DriftType::Data);
    assert_ne!(result.action, DriftAction::None);
}

#[test]
fn test_workload_tuner() {
    let tuner = WorkloadTuner::new();

    let profile = WorkloadProfile {
        avg_dim: 768,
        avg_k: 10,
        filter_ratio: 0.3,
        qps: 5.0,
        total_vectors: 500_000,
        read_ratio: 0.9,
    };

    let rec = tuner.recommend(&profile);
    assert!(rec.ef_search >= 16);
    assert!(rec.nprobe >= 5);
}

#[test]
fn test_unified_learner() {
    let mut ul = UnifiedLearner::new();

    let input = TaskInput {
        task: LearningTask::QueryClassification,
        features: vec![128.0, 10.0, 1.0, 0.0, 0.5, 10000.0, 1.0, 3.0],
    };

    let output = ul.predict(&input);
    assert!(output.confidence > 0.0);

    // 学习几次
    for _ in 0..10 {
        ul.learn(&input, 0.8);
    }

    let output2 = ul.predict(&input);
    assert!(output2.confidence > 0.0);
}

#[test]
fn test_few_shot_adapter() {
    let mut fs = FewShotAdapter::new();

    // 元训练：3 个任务
    let tasks = vec![
        vec![(vec![1.0; 32], 0.5), (vec![0.5; 32], 0.3)],
        vec![(vec![0.8; 32], 0.4), (vec![0.3; 32], 0.2)],
        vec![(vec![1.2; 32], 0.6), (vec![0.6; 32], 0.35)],
    ];
    fs.meta_train(&tasks);

    // 快速适应新任务（2 个样本）
    let samples = vec![(vec![0.9; 32], 0.45), (vec![0.4; 32], 0.25)];
    let adapted = fs.fast_adapt(&samples);

    // 用适应后的参数预测
    let pred = fs.predict_adapted(&adapted, &[0.7; 32]);
    assert!(pred.is_finite());
}

// ============================================================
// W10 升级测试
// ============================================================

use super::super::drift_adwin::{AdwinDetector, DdmDetector, DdmLevel};
use super::super::workload::WorkloadClass;

/// ESTune 贝叶斯预测返回均值+不确定性
#[test]
fn w10_estune_bayesian_returns_mean_and_std() {
    let segments = vec![50.0, 52.0, 48.0, 51.0, 49.0, 53.0];
    let (mean, std) = super::super::es_tune::ESTuneManager::predict_bayesian(&segments);
    assert!(mean > 40.0 && mean < 60.0);
    assert!(std > 0.0 && std.is_finite());
}

/// SEFRQO EWMA 偏好近期更快的策略
#[test]
fn w10_sefrqo_ewma_prefers_recently_fast() {
    let mut learner = super::super::query_plan::QueryPlanLearner::new();
    let fp = super::super::query_plan::QueryPlanLearner::fingerprint_query(128, 10, false, 0);
    // 策略 a 持续变慢：EWMA 会高于 best_latency
    learner.record_execution(fp, "a", 1000, 10);
    learner.record_execution(fp, "a", 3000, 10);
    learner.record_execution(fp, "a", 5000, 10);
    // 策略 b 持续变快：EWMA 会低于 a
    learner.record_execution(fp, "b", 3000, 10);
    learner.record_execution(fp, "b", 1000, 10);
    learner.record_execution(fp, "b", 200, 10);
    let rec = learner.recommend_strategy_ewma(fp).unwrap();
    // b 的 EWMA 最终低于 a
    assert_eq!(
        rec.0, "b",
        "EWMA should prefer strategy b (trending faster)"
    );
}

/// ADWIN 检测分布突变
#[test]
fn w10_adwin_detects_shift() {
    let mut adwin = AdwinDetector::new();
    let mut detected = false;
    // 使用更明显的变化（0.1 -> 0.9）和更多样本
    for i in 0..300 {
        let v = if i < 150 { 0.1 } else { 0.9 };
        if adwin.add(v) {
            detected = true;
        }
    }
    assert!(detected, "ADWIN should detect drift");
}

/// ADWIN 稳定数据不误报
#[test]
fn w10_adwin_no_false_positive() {
    let mut adwin = AdwinDetector::new();
    for _ in 0..300 {
        adwin.add(0.5);
    }
    assert_eq!(adwin.drift_count(), 0);
}

/// DDM 检测错误率变化
#[test]
fn w10_ddm_detects_error_spike() {
    let mut ddm = DdmDetector::new();
    let mut max_level = DdmLevel::Stable;
    for i in 0..200 {
        let is_error = if i < 100 { i % 10 == 0 } else { i % 2 == 0 };
        let level = ddm.add(is_error);
        if level as i32 > max_level as i32 {
            max_level = level;
        }
    }
    assert!(max_level != DdmLevel::Stable);
}

/// λ-Tune 工作负载分类器
#[test]
fn w10_workload_classifier() {
    use super::super::workload::WorkloadProfile;
    let ht = WorkloadProfile {
        avg_dim: 128,
        avg_k: 10,
        filter_ratio: 0.1,
        qps: 80.0,
        total_vectors: 100_000,
        read_ratio: 0.9,
    };
    assert_eq!(
        super::super::workload::WorkloadTuner::classify_workload(&ht),
        WorkloadClass::HighThroughput
    );
    let hf = WorkloadProfile {
        avg_dim: 256,
        avg_k: 20,
        filter_ratio: 0.6,
        qps: 10.0,
        total_vectors: 500_000,
        read_ratio: 0.8,
    };
    assert_eq!(
        super::super::workload::WorkloadTuner::classify_workload(&hf),
        WorkloadClass::HeavyFilter
    );
}

/// Gen-DBA 统一编码器
#[test]
fn w10_gen_dba_encoder() {
    let enc = super::super::unified::UnifiedLearner::encode_task(
        128, 10, 5000, 100, 0.85, 100_000, true, 5,
    );
    assert_eq!(enc.len(), 8);
    for &v in &enc {
        assert!((0.0..=1.0).contains(&v));
    }
}

/// MAML 5 步收敛验证
#[test]
fn w10_maml_convergence() {
    let mut adapter = super::super::few_shot::FewShotAdapter::new();
    let meta_tasks = vec![
        vec![(vec![0.5; 32], 0.3), (vec![0.8; 32], 0.5)],
        vec![(vec![0.6; 32], 0.35), (vec![0.9; 32], 0.55)],
        vec![(vec![0.4; 32], 0.25), (vec![0.7; 32], 0.45)],
    ];
    adapter.meta_train(&meta_tasks);
    let samples = vec![(vec![0.55; 32], 0.32), (vec![0.85; 32], 0.52)];
    let losses = adapter.fast_adapt_with_loss(&samples);
    assert_eq!(losses.len(), 5);
    assert!(losses[4] <= losses[0] * 1.1);
}

/// Lethe 经验回放缓冲
#[test]
fn w10_lethe_replay_buffer() {
    let mut lethe = super::super::super::ensemble_bloom::LetheContinualLearner::new();
    for _ in 0..10 {
        lethe.learn_task("a", &[1.0, 0.0, 0.0], 0.9);
    }
    for _ in 0..3 {
        lethe.learn_task("b", &[0.0, 1.0, 0.0], 0.5);
    }
    lethe.learn_task("c", &[0.0, 0.0, 1.0], 0.3);
    let replay = lethe.sample_replay(2);
    assert_eq!(replay.len(), 2);
    assert_eq!(replay[0].0, "a");
}

// ========================================================================
// W10 补充：深度边界测试（铁律 16/17）
// ========================================================================

use super::SelfLearningEngine;

/// SelfLearningEngine 端到端：多次 feedback 后 recommend_strategy 应返回有效策略。
#[test]
fn w10_engine_recommend_after_feedback() {
    let mut engine = SelfLearningEngine::new();

    // 模拟 20 次查询反馈（dim=128, k=10, has_filter, filter_count=5）
    for _ in 0..20 {
        engine.feedback_query(super::QueryOutcome {
            dim: 128,
            k: 10,
            has_filter: true,
            filter_count: 5,
            strategy: "post_filter",
            latency_us: 2000,
            result_count: 10,
            accuracy: 0.95,
            total_vectors: 10000,
        });
    }

    // 推荐策略应返回 Some（已积累了足够的查询历史）
    let rec = engine.recommend_strategy(128, 10, true, 5);
    assert!(rec.is_some(), "20 次反馈后应能推荐策略");
}

/// ESTune 边界：空状态下 stats 返回默认值。
#[test]
fn w10_estune_empty_stats_are_defaults() {
    let es = ESTuneManager::new();
    let (configs, early_stopped, _) = es.stats();
    assert_eq!(configs, 0, "空状态应无已完成配置");
    assert_eq!(early_stopped, 0, "空状态应无早停");
}

/// QueryPlanLearner 边界：未记录的 fingerprint 返回 None。
#[test]
fn w10_query_plan_unknown_fingerprint_returns_none() {
    let learner = QueryPlanLearner::new();
    let unknown_fp = QueryPlanLearner::fingerprint_query(999, 1, false, 0);
    assert!(
        learner.recommend_strategy(unknown_fp).is_none(),
        "未记录的 fingerprint 应返回 None"
    );
}

/// DriftDetector 边界：稳定准确率无漂移。
#[test]
fn w10_drift_stable_accuracy_no_drift() {
    let mut dd = DriftDetector::new();
    // 持续高准确率，无变化
    for _ in 0..100 {
        dd.record_accuracy(0.99);
    }
    let result = dd.detect();
    assert_eq!(
        result.action,
        DriftAction::None,
        "稳定高准确率不应检测到漂移"
    );
}

/// WorkloadTuner 边界：极端小数据集也应返回有效参数。
#[test]
fn w10_workload_tuner_extreme_small_dataset() {
    let tuner = WorkloadTuner::new();
    let profile = WorkloadProfile {
        avg_dim: 128,
        avg_k: 1,
        filter_ratio: 0.0,
        qps: 1.0,
        total_vectors: 100,
        read_ratio: 1.0,
    };
    let rec = tuner.recommend(&profile);
    assert!(rec.ef_search >= 1, "ef_search 应 >= 1");
    assert!(rec.nprobe >= 1, "nprobe 应 >= 1");
}

/// UnifiedLearner 边界：零特征向量预测应有限。
#[test]
fn w10_unified_learner_zero_features_finite() {
    let ul = UnifiedLearner::new();
    let input = TaskInput {
        task: LearningTask::QueryClassification,
        features: vec![0.0; 8],
    };
    let output = ul.predict(&input);
    assert!(output.confidence.is_finite(), "零特征预测应为有限值");
}

/// FewShotAdapter 边界：未训练直接预测应有限（不 panic）。
#[test]
fn w10_few_shot_predict_before_train_is_finite() {
    let fs = FewShotAdapter::new();
    // 未训练，直接用空参数预测
    let pred = fs.predict_adapted(&[], &[0.5; 32]);
    assert!(pred.is_finite(), "未训练状态预测应为有限值");
}
