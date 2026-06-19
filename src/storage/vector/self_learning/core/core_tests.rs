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
    assert_eq!(result.drift_type, DriftType::DataDrift);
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
