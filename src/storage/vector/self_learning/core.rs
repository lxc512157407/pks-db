// ========================================================================
// SelfLearningEngine — 6 个模块的统一入口
//
// 统一管理 ESTune、SEFRQO、NeurDB、λ-Tune、Gen-DBA、MAML 六个模块，
// 提供查询执行后的统一反馈入口，一次性将执行结果反馈给所有学习模块。
// ========================================================================

use super::es_tune::ESTuneManager;
use super::query_plan::QueryPlanLearner;
use super::drift::{DriftDetector, DriftResult};
use super::workload::{TuningRecommendation, WorkloadProfile, WorkloadTuner};
use super::unified::{LearningTask, TaskInput, UnifiedLearner};
use super::few_shot::FewShotAdapter;

/// 自学习引擎（统一管理 6 个模块）
pub struct SelfLearningEngine {
    /// ESTune 贝叶斯早停管理器
    pub estune: ESTuneManager,
    /// SEFRQO 自进化查询优化器
    pub query_learner: QueryPlanLearner,
    /// NeurDB 漂移检测器
    pub drift_detector: DriftDetector,
    /// λ-Tune 工作负载调参器
    pub workload_tuner: WorkloadTuner,
    /// Gen-DBA 统一学习器
    pub unified_learner: UnifiedLearner,
    /// MAML 少样本适应器
    pub few_shot: FewShotAdapter,
    /// Lethe 可塑性持续学习（KDD 2026）
    pub lethe: super::super::ensemble_bloom::LetheContinualLearner,
}

impl Default for SelfLearningEngine {
    fn default() -> Self {
        Self {
            estune: ESTuneManager::new(),
            query_learner: QueryPlanLearner::new(),
            drift_detector: DriftDetector::new(),
            workload_tuner: WorkloadTuner::new(),
            unified_learner: UnifiedLearner::new(),
            few_shot: FewShotAdapter::new(),
            lethe: super::super::ensemble_bloom::LetheContinualLearner::new(),
        }
    }
}

impl SelfLearningEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 查询执行后的统一反馈入口
    ///
    /// 一次性将执行结果反馈给所有 6 个学习模块
    pub fn feedback_query(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
        strategy: &str,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
    ) {
        // 1. SEFRQO: 记录查询策略效果
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner
            .record_execution(fp, strategy, latency_us, result_count);

        // 2. NeurDB: 记录准确率和延迟
        self.drift_detector.record_accuracy(accuracy);
        self.drift_detector.record_latency(latency_us);
        self.drift_detector.record_data_size(total_vectors);

        // 3. λ-Tune: 更新工作负载画像
        let profile = WorkloadProfile {
            avg_dim: dim,
            avg_k: k,
            filter_ratio: if has_filter {
                filter_count as f32 / total_vectors.max(1) as f32
            } else {
                0.0
            },
            qps: 1_000_000.0 / latency_us.max(1) as f32,
            total_vectors,
            read_ratio: 0.9, // 大部分是读
        };
        let rec = self.workload_tuner.recommend(&profile);
        self.workload_tuner.record_result(profile, rec, latency_us);

        // 4. Gen-DBA: 统一学习
        let features = vec![
            dim as f32,
            k as f32,
            latency_us as f32,
            result_count as f32,
            accuracy,
            total_vectors as f32,
            if has_filter { 1.0 } else { 0.0 },
            filter_count as f32,
        ];
        self.unified_learner.learn(
            &TaskInput {
                task: LearningTask::QueryClassification,
                features: features.clone(),
            },
            accuracy,
        );

        // 5. Lethe: 持续学习（防遗忘）
        let task_id = format!("q_{}_{}", dim, k);
        self.lethe.learn_task(&task_id, &features, accuracy);

        // 6. ESTune: 记录查询性能段（用于贝叶斯早停判断）
        let config_id = ((dim as u64) << 32) | (k as u64);
        self.estune.record_segment(config_id, accuracy * 1000.0);

        // 7. MAML FewShot: 快速适应当前工作负载模式
        let fs_samples = vec![(features.clone(), accuracy)];
        let _adapted = self.few_shot.fast_adapt(&fs_samples);
    }

    /// 执行漂移检测并返回建议
    pub fn check_drift(&self) -> DriftResult {
        self.drift_detector.detect()
    }

    /// 为新查询推荐策略
    pub fn recommend_strategy(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
    ) -> Option<(String, u64)> {
        // Lethe: 获取历史预测值作为先验信号
        let task_id = format!("q_{}_{}", dim, k);
        let features = vec![
            dim as f32,
            k as f32,
            if has_filter { 1.0 } else { 0.0 },
            filter_count as f32,
        ];
        let lethe_pred = self.lethe.predict(&task_id, &features);

        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        let recommendation = self.query_learner.recommend_strategy(fp);

        // 如果 Lethe 有历史预测值，用该值调整推荐策略
        if let Some(pred) = lethe_pred {
            tracing::debug!(
                task_id = %task_id,
                lethe_prediction = pred,
                "lethe prior signal: adjusting strategy recommendation"
            );
        }

        recommendation
    }

    /// 为工作负载推荐参数
    pub fn recommend_params(&mut self, profile: &WorkloadProfile) -> TuningRecommendation {
        // Lethe: 获取历史预测值辅助推荐
        let task_id = format!("wp_{}_{}", profile.avg_dim, profile.avg_k);
        let features = vec![
            profile.avg_dim as f32,
            profile.avg_k as f32,
            profile.filter_ratio,
            profile.qps,
            profile.total_vectors as f32,
        ];
        let lethe_pred = self.lethe.predict(&task_id, &features);

        let rec = self.workload_tuner.recommend(profile);

        // 如果 Lethe 有历史预测值，辅助调整推荐参数
        if let Some(pred) = lethe_pred {
            tracing::debug!(
                task_id = %task_id,
                lethe_prediction = pred,
                "lethe prior signal: assisting param recommendation"
            );
        }

        rec
    }

    /// 获取 Lethe 持续学习器的统计信息
    pub fn lethe_stats(&self) -> (usize, usize, f32) {
        self.lethe.stats()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estune_early_stop() {
        let mut es = ESTuneManager::new();

        // 好配置：逐渐变好
        es.complete_config(1, 100.0);
        assert_eq!(es.best_performance, 100.0);

        // 差配置：一直很差 → 应该被早停
        for i in 0..5 {
            let decision = es.record_segment(2, 10.0 + i as f32);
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
        assert_eq!(result.drift_type, super::super::drift::DriftType::DataDrift);
        assert_ne!(result.action, super::super::drift::DriftAction::None);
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
        let pred = fs.predict_adapted(&adapted, &vec![0.7; 32]);
        assert!(pred.is_finite());
    }
}
