//! 实现成熟度: [Full]
// ========================================================================
// SelfLearningEngine — 6 个模块的统一入口
//
// 统一管理 ESTune、SEFRQO、NeurDB、λ-Tune、Gen-DBA、MAML 六个模块，
// 提供查询执行后的统一反馈入口，一次性将执行结果反馈给所有学习模块。
// ========================================================================

use super::drift::{DriftDetector, DriftResult};
use super::drift_adwin::{AdwinDetector, DdmDetector, DdmLevel};
use super::es_tune::{ESTuneManager, EarlyStopDecision};
use super::few_shot::FewShotAdapter;
use super::query_plan::QueryPlanLearner;
use super::unified::{LearningTask, TaskInput, UnifiedLearner};
use super::workload::{TuningRecommendation, WorkloadProfile, WorkloadTuner};

/// 一次查询执行的反馈指标（feedback_query 的入参聚合）
pub struct QueryOutcome<'a> {
    pub dim: usize,
    pub k: usize,
    pub has_filter: bool,
    pub filter_count: usize,
    pub strategy: &'a str,
    pub latency_us: u64,
    pub result_count: usize,
    pub accuracy: f32,
    pub total_vectors: usize,
}

/// 自学习引擎（统一管理 6 个模块）
pub struct SelfLearningEngine {
    pub estune: ESTuneManager,
    pub query_learner: QueryPlanLearner,
    pub drift_detector: DriftDetector,
    pub workload_tuner: WorkloadTuner,
    pub unified_learner: UnifiedLearner,
    pub few_shot: FewShotAdapter,
    pub lethe: super::super::ensemble_bloom::LetheContinualLearner,
    /// ADWIN 自适应窗口漂移检测器（与 drift_detector 共同投票，铁律 13 真实接入）
    pub adwin: AdwinDetector,
    /// DDM 错误率漂移检测器（与 drift_detector 共同投票）
    pub ddm: DdmDetector,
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
            adwin: AdwinDetector::new(),
            ddm: DdmDetector::new(),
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
    pub fn feedback_query(&mut self, outcome: QueryOutcome) {
        let QueryOutcome {
            dim,
            k,
            has_filter,
            filter_count,
            strategy,
            latency_us,
            result_count,
            accuracy,
            total_vectors,
        } = outcome;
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
        self.feedback_unified(
            dim, k, latency_us, result_count, accuracy, total_vectors, has_filter, filter_count,
        );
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

        // EWMA 投票：捕捉近期性能变化趋势。best_latency 只看历史最优（可能已过时），
        // EWMA 对近期反馈更敏感。当二者推荐不同策略时，说明原最优策略近期正在退化，
        // 此时优先采用 EWMA 推荐的策略（加法式融合，不删除 best_latency 路径）。
        let ewma_rec = self.query_learner.recommend_strategy_ewma(fp);
        let final_rec = match (&recommendation, &ewma_rec) {
            (Some((best_name, _best_us)), Some((ewma_name, ewma_lat))) if best_name != ewma_name => {
                tracing::info!(
                    fp,
                    best_latency_pick = %best_name,
                    ewma_pick = %ewma_name,
                    ewma_latency_us = ewma_lat,
                    "SEFRQO: best_latency 与 EWMA 分歧，采用 EWMA（近期趋势）"
                );
                Some((ewma_name.clone(), *ewma_lat as u64))
            }
            _ => recommendation,
        };

        final_rec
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
        // 既有的自定义窗口漂移检测器（保留，工作正常）
        self.drift_detector.record_accuracy(accuracy);
        self.drift_detector.record_latency(latency_us);
        self.drift_detector.record_data_size(total_vectors);

        // ADWIN（Bifet & Gavaldà 2007）：把准确率作为 [0,1] 观测流喂入；
        // 检测到分布突变时，向既有 DriftDetector 注入一次低准确率样本以放大
        // 信号（让 check_drift() 的下游动作被触发），并记录审计日志。
        let adwin_drift = self.adwin.add(accuracy as f64);
        if adwin_drift {
            self.drift_detector.record_accuracy(0.3);
            tracing::warn!(
                adwin_drift_count = self.adwin.drift_count(),
                adwin_window_mean = self.adwin.window_mean(),
                "ADWIN 检测到准确率分布突变（已与 DriftDetector 融合投票）"
            );
        }

        // DDM（Gama et al. 2004）：以 accuracy < 0.5 视作一次分类错误。
        // Warning 级别仅记录趋势；Drift 级别同样向 DriftDetector 注入低准确率样本。
        let is_error = accuracy < 0.5;
        match self.ddm.add(is_error) {
            DdmLevel::Drift => {
                self.drift_detector.record_accuracy(0.3);
                tracing::warn!(
                    ddm_level = %"Drift",
                    "DDM 检测到错误率漂移（已与 DriftDetector 融合投票）"
                );
            }
            DdmLevel::Warning => {
                tracing::debug!(
                    ddm_level = %"Warning",
                    "DDM 警告：错误率可能即将漂移"
                );
            }
            DdmLevel::Stable => {}
        }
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

    fn feedback_unified(
        &mut self,
        dim: usize,
        k: usize,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
        has_filter: bool,
        filter_count: usize,
    ) {
        // Gen-DBA 统一编码器：将异构数据库指标归一化为 8 维特征向量，
        // 供 shared_weights + task_weights 使用。取代之前手写的字面量特征。
        let encoded = UnifiedLearner::encode_task(
            dim,
            k,
            latency_us,
            result_count,
            accuracy,
            total_vectors,
            has_filter,
            filter_count,
        );
        let task_input = TaskInput {
            task: LearningTask::QueryClassification,
            features: encoded,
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
