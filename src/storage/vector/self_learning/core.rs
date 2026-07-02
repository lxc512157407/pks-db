//! 实现成熟度: [Full]
// ========================================================================
// SelfLearningEngine — 6 个模块的统一入口
//
// 统一管理 ESTune、SEFRQO、NeurDB、λ-Tune、Gen-DBA、MAML 六个模块，
// 提供查询执行后的统一反馈入口，一次性将执行结果反馈给所有学习模块。
// ========================================================================

use super::drift::{DriftDetector, DriftResult};
use super::es_tune::{ESTuneManager, EarlyStopDecision};
use super::few_shot::FewShotAdapter;
use super::query_plan::QueryPlanLearner;
use super::unified::{LearningTask, TaskInput, UnifiedLearner};
use super::workload::{TuningRecommendation, WorkloadProfile, WorkloadTuner};

/// 自学习引擎（统一管理 6 个模块）
pub struct SelfLearningEngine {
    pub estune: ESTuneManager,
    pub query_learner: QueryPlanLearner,
    pub drift_detector: DriftDetector,
    pub workload_tuner: WorkloadTuner,
    pub unified_learner: UnifiedLearner,
    pub few_shot: FewShotAdapter,
    pub lethe: super::super::ensemble_bloom::LetheContinualLearner,
    cached_few_shot_pred: f32,
    feedback_counter: u64,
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
            cached_few_shot_pred: 0.0,
            feedback_counter: 0,
        }
    }
}

#[cfg(test)]
mod core_tests;

impl SelfLearningEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// 查询执行后的统一反馈入口
    ///
    /// 一次性将执行结果反馈给所有 6 个学习模块
    #[allow(clippy::too_many_arguments)]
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
        // H23/SL2: 每 16 次查询才执行一次完整 7 模块推理
        self.feedback_counter += 1;
        const FEEDBACK_SAMPLE_INTERVAL: u64 = 16;
        let do_full_feedback = self
            .feedback_counter
            .is_multiple_of(FEEDBACK_SAMPLE_INTERVAL);

        // 1. SEFRQO: 记录查询策略效果（轻量，每次都执行）
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner
            .record_execution(fp, strategy, latency_us, result_count);

        if !do_full_feedback {
            return;
        }

        // 2-7: 完整 7 模块推理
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
        self.feedback_drift(accuracy, latency_us, total_vectors);
        self.feedback_workload(dim, k, has_filter, filter_count, total_vectors, latency_us);
        self.feedback_unified(&features, accuracy);
        self.feedback_lethe(dim, k, &features, accuracy);
        self.feedback_estune(dim, k, has_filter, filter_count, accuracy);
        let fs_pred = self.feedback_few_shot(&features, accuracy);
        self.cached_few_shot_pred = fs_pred;
    }

    /// 执行漂移检测并返回建议
    pub fn check_drift(&self) -> DriftResult {
        let result = self.drift_detector.detect();
        tracing::debug!(
            drift_type = ?result.drift_type,
            severity = result.severity,
            details = %result.details,
            action = ?result.action,
            "DriftDetector: 漂移检测结果"
        );
        result
    }

    /// 为新查询推荐策略
    pub fn recommend_strategy(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
    ) -> Option<(String, u64)> {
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

        let comparison = self.query_learner.get_strategy_comparison(fp);
        for (name, avg_latency, best_latency, ewma_latency) in &comparison {
            tracing::debug!(fp, strategy = %name, avg_us = avg_latency, best_us = best_latency, ewma_us = ewma_latency, "SEFRQO: 历史策略比较");
        }
        if let Some(pred) = lethe_pred {
            tracing::debug!(task_id = %task_id, lethe_prediction = pred, "lethe prior signal");
        }

        recommendation
    }

    /// 为工作负载推荐参数
    pub fn recommend_params(&mut self, profile: &WorkloadProfile) -> TuningRecommendation {
        let task_id = format!("wp_{}_{}", profile.avg_dim, profile.avg_k);
        let features = vec![
            profile.avg_dim as f32,
            profile.avg_k as f32,
            profile.filter_ratio,
            profile.qps,
            profile.total_vectors as f32,
        ];
        let lethe_pred = self.lethe.predict(&task_id, &features);

        let mut rec = self.workload_tuner.recommend(profile);

        if let Some(pred) = lethe_pred {
            let adjustment = ((pred - 0.5) * 50.0) as i32;
            let adjusted_ef = (rec.ef_search as i32 + adjustment).max(10) as usize;
            rec.ef_search = adjusted_ef;
            tracing::debug!(
                task_id = %task_id,
                lethe_pred = pred,
                adjusted_ef,
                "Lethe 调参"
            );
        }

        let fs_pred = self.cached_few_shot_pred;
        if fs_pred > 0.0 {
            let adjusted_ef = (rec.ef_search as f32 * (1.0 + fs_pred * 0.2)) as usize;
            rec.ef_search = adjusted_ef;
            tracing::debug!(fs_pred, adjusted_ef, "FewShot 调参");
        }

        rec
    }

    /// 获取 Lethe 持续学习器的统计信息
    pub fn lethe_stats(&self) -> (usize, usize, f32) {
        self.lethe.stats()
    }
}

// ---- 辅助方法：feedback_query 的子步骤 ----

impl SelfLearningEngine {
    fn feedback_drift(&mut self, accuracy: f32, latency_us: u64, total_vectors: usize) {
        self.drift_detector.record_accuracy(accuracy);
        self.drift_detector.record_latency(latency_us);
        self.drift_detector.record_data_size(total_vectors);
    }

    fn feedback_workload(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
        total_vectors: usize,
        latency_us: u64,
    ) {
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
            read_ratio: 0.9,
        };
        self.workload_tuner
            .record_result(profile, TuningRecommendation::default(), latency_us);
    }

    fn feedback_unified(&mut self, features: &[f32], accuracy: f32) {
        let task_input = TaskInput {
            task: LearningTask::QueryClassification,
            features: features.to_vec(),
        };
        self.unified_learner.learn(&task_input, accuracy);

        let task_output = self.unified_learner.predict(&task_input);
        tracing::debug!(
            task = ?task_output.task,
            prediction = task_output.prediction,
            confidence = task_output.confidence,
            "Gen-DBA: 任务输出"
        );

        self.unified_learner.transfer_knowledge(
            LearningTask::QueryClassification,
            LearningTask::ParameterTuning,
        );
        let qc_train_count = self
            .unified_learner
            .get_task_train_count(LearningTask::QueryClassification);
        tracing::debug!(qc_train_count, "Gen-DBA: 查询分类任务训练次数");
    }

    fn feedback_estune(
        &mut self,
        dim: usize,
        k: usize,
        has_filter: bool,
        filter_count: usize,
        accuracy: f32,
    ) {
        let filter_hash = if has_filter {
            ((filter_count.min(255)) as u64) << 1
        } else {
            0
        };
        let config_id = ((dim as u64) << 40)
            | ((k as u64) << 9)
            | filter_hash
            | (if has_filter { 1 } else { 0 });
        let decision = self.estune.record_segment(config_id, accuracy * 1000.0);
        if let EarlyStopDecision::Stop(early_stop_score) = decision {
            tracing::debug!(config_id, early_stop_score, "ESTune: 配置触发早停");
        }
        self.estune.complete_config(config_id, accuracy * 1000.0);
        let (stopped, completed, best) = self.estune.stats();
        tracing::debug!(
            early_stopped = stopped,
            completed_configs = completed,
            best_perf = best,
            "ESTune 调优统计"
        );
    }
}
