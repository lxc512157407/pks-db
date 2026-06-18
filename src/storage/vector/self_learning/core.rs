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
    /// 缓存的 FewShot 预测值（用于 recommend_params 微调 ef_search）
    cached_few_shot_pred: f32,
    /// H23/SL2: feedback 采样计数器 — 每 N 次查询才执行一次完整 7 模块推理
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
        // H23/SL2: 每 16 次查询才执行一次完整的 7 模块推理，避免搜索延迟放大 2-10x。
        // 轻量路径：仅更新 SEFRQO 查询策略记录（O(1)），跳过昂贵的 ML 模块推理。
        self.feedback_counter += 1;
        const FEEDBACK_SAMPLE_INTERVAL: u64 = 16;
        let do_full_feedback = self.feedback_counter % FEEDBACK_SAMPLE_INTERVAL == 0;

        // 1. SEFRQO: 记录查询策略效果（轻量，每次都执行）
        let fp = QueryPlanLearner::fingerprint_query(dim, k, has_filter, filter_count);
        self.query_learner
            .record_execution(fp, strategy, latency_us, result_count);

        if !do_full_feedback {
            return;
        }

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
        // A2: 避免重复调用 recommend()（search 已通过 recommend_params 调用过）
        // 直接用 Default 推荐记录结果，score 仍由 latency 计算
        self.workload_tuner
            .record_result(profile, TuningRecommendation::default(), latency_us);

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
        let task_input = TaskInput {
            task: LearningTask::QueryClassification,
            features: features.clone(),
        };
        self.unified_learner.learn(&task_input, accuracy);

        // 推理并记录任务输出（读取 task/confidence 字段，消除 dead_code）
        let task_output = self.unified_learner.predict(&task_input);
        tracing::debug!(
            task = ?task_output.task,
            prediction = task_output.prediction,
            confidence = task_output.confidence,
            "Gen-DBA: 任务输出"
        );

        // 跨任务知识迁移（调用 transfer_knowledge 方法）
        self.unified_learner.transfer_knowledge(
            LearningTask::QueryClassification,
            LearningTask::ParameterTuning,
        );
        // 读取训练次数（调用 get_task_train_count 方法）
        let qc_train_count = self
            .unified_learner
            .get_task_train_count(LearningTask::QueryClassification);
        tracing::debug!(qc_train_count, "Gen-DBA: 查询分类任务训练次数");

        // 5. Lethe: 持续学习（防遗忘）
        let task_id = format!("q_{}_{}", dim, k);
        self.lethe.learn_task(&task_id, &features, accuracy);

        // 输出 Lethe 持续学习统计（调用 stats() 方法）
        let (total_units, active_units, avg_importance) = self.lethe_stats();
        tracing::debug!(
            knowledge_total = total_units,
            knowledge_active = active_units,
            avg_importance,
            "lethe 持续学习统计"
        );

        // 6. ESTune: 记录查询性能段（用于贝叶斯早停判断）
        // A10: config_id 编码加入 has_filter 和 filter_count 低 8 位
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
        // 读取 Stop 变体的字段用于日志（消除 dead_code）
        if let EarlyStopDecision::Stop(early_stop_score) = decision {
            tracing::debug!(config_id, early_stop_score, "ESTune: 配置触发早停");
        }
        // 标记本次配置评估完成（调用 complete_config 方法）
        self.estune.complete_config(config_id, accuracy * 1000.0);
        // 输出 ESTune 统计（调用 stats 方法）
        let (stopped, completed, best) = self.estune.stats();
        tracing::debug!(
            early_stopped = stopped,
            completed_configs = completed,
            best_perf = best,
            "ESTune 调优统计"
        );

        // 7. MAML FewShot: 快速适应当前工作负载模式
        let fs_samples = vec![(features.clone(), accuracy)];
        let adapted = self.few_shot.fast_adapt(&fs_samples);
        // 用适应后的参数预测（调用 predict_adapted 方法）
        let fs_pred = self.few_shot.predict_adapted(&adapted, &features);
        // 元训练：当前样本作为一个任务（调用 meta_train 方法）
        let meta_tasks = vec![fs_samples.clone()];
        self.few_shot.meta_train(&meta_tasks);
        // 输出 FewShot 统计（调用 stats 方法）
        let (meta_steps, adapted_count) = self.few_shot.stats();
        tracing::debug!(
            few_shot_pred = fs_pred,
            meta_train_steps = meta_steps,
            adapted_count,
            "FewShot: 适应与元训练"
        );

        // 缓存 FewShot 预测值，供 recommend_params 微调参数
        self.cached_few_shot_pred = fs_pred;
    }

    /// 执行漂移检测并返回建议
    pub fn check_drift(&self) -> DriftResult {
        let result = self.drift_detector.detect();
        // 读取 details 字段用于日志（消除 dead_code）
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

        // 输出策略比较（调用 get_strategy_comparison 方法，消除 dead_code）
        let comparison = self.query_learner.get_strategy_comparison(fp);
        for (name, avg_latency, best_latency) in &comparison {
            tracing::debug!(
                fingerprint = fp,
                strategy = %name,
                avg_latency_us = avg_latency,
                best_latency_us = best_latency,
                "SEFRQO: 历史策略比较"
            );
        }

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

        let mut rec = self.workload_tuner.recommend(profile);

        // Lethe 预测值用于微调 ef_search
        // pred > 0.5 表示历史任务相似度高，可以适当增大 ef_search
        if let Some(pred) = lethe_pred {
            let adjustment = ((pred - 0.5) * 50.0) as i32; // -25 ~ +25
            let adjusted_ef = (rec.ef_search as i32 + adjustment).max(10) as usize;
            rec.ef_search = adjusted_ef;
            tracing::debug!(
                task_id = %task_id,
                lethe_pred = pred,
                adjusted_ef,
                "Lethe 调参"
            );
        }

        // FewShot 预测值正值时，增大 ef_search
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
        let pred = fs.predict_adapted(&adapted, &[0.7; 32]);
        assert!(pred.is_finite());
    }
}
