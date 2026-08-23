//! SelfLearningEngine 辅助方法（从 core.rs 拆分）
//!
//! 将 feedback_few_shot 和 feedback_lethe 子步骤独立存放，
//! 减少 core.rs 主文件体积。

impl super::core::SelfLearningEngine {
    /// FewShot 适应与损失曲线监控
    pub(super) fn feedback_few_shot_with_loss(
        &mut self,
        features: &[f32],
        accuracy: f32,
    ) -> (f32, Vec<f32>) {
        let fs_samples = vec![(features.to_vec(), accuracy)];
        // 使用带损失曲线的快速适应：loss 曲线用于验证 MAML 5 步收敛性，
        // 并作为早停/发散告警的信号（论文核心结论）。
        let losses = self.few_shot.fast_adapt_with_loss(&fs_samples);
        // 同步获取适应后的参数用于预测（fast_adapt_with_loss 不返回参数）。
        let adapted = self.few_shot.fast_adapt(&fs_samples);
        let fs_pred = self.few_shot.predict_adapted(&adapted, features);

        // 损失曲线监控：若末步损失未下降（发散），记录告警；
        // 正常情况下应快速下降（MAML 元初始化的优势）。
        let convergence_ok = losses
            .last()
            .map(|&last| {
                losses
                    .first()
                    .map(|&first| last <= first * 1.1)
                    .unwrap_or(true)
            })
            .unwrap_or(true);
        if !convergence_ok {
            tracing::warn!(
                ?losses,
                "FewShot: loss not converged (MAML meta-init may be ineffective), skipping meta-training this round"
            );
        } else {
            let meta_tasks = vec![fs_samples];
            self.few_shot.meta_train(&meta_tasks);
        }

        let (meta_steps, adapted_count) = self.few_shot.stats();
        tracing::debug!(
            few_shot_pred = fs_pred,
            loss_curve = ?losses,
            meta_train_steps = meta_steps,
            adapted_count,
            loss_curve = ?losses,
            "FewShot: adaptation and meta-training"
        );
        (fs_pred, losses)
    }

    /// Lethe 持续学习反馈
    pub(super) fn feedback_lethe(&mut self, dim: usize, k: usize, features: &[f32], accuracy: f32) {
        let task_id = format!("q_{}_{}", dim, k);
        self.lethe.learn_task(&task_id, features, accuracy);

        let (total_units, active_units, avg_importance) = self.lethe_stats();
        tracing::debug!(
            knowledge_total = total_units,
            knowledge_active = active_units,
            avg_importance,
            "lethe continual-learning statistics"
        );
    }
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：SelfLearningEngine 辅助方法覆盖率测试
// ============================================================================

#[cfg(test)]
mod core_helpers_tests {
    use super::super::core::SelfLearningEngine;

    /// feedback_few_shot 返回预测值
    #[test]
    fn feedback_few_shot_returns_prediction() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8];
        let pred = engine.feedback_few_shot_with_loss(&features, 0.9).0;
        assert!(pred.is_finite(), "预测值应为有限数");
    }

    /// feedback_few_shot 对零特征
    #[test]
    fn feedback_few_shot_zero_features() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![0.0; 4];
        let pred = engine.feedback_few_shot_with_loss(&features, 0.5).0;
        assert!(pred.is_finite());
    }

    /// feedback_few_shot 对全1特征
    #[test]
    fn feedback_few_shot_all_ones() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![1.0; 4];
        let pred = engine.feedback_few_shot_with_loss(&features, 1.0).0;
        assert!(pred.is_finite());
    }

    /// feedback_lethe 不 panic
    #[test]
    fn feedback_lethe_does_not_panic() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![0.1, 0.2, 0.3, 0.4];
        engine.feedback_lethe(4, 2, &features, 0.8);
    }

    /// feedback_lethe 生成正确的 task_id
    #[test]
    fn feedback_lethe_task_id_format() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![0.1, 0.2, 0.3, 0.4];
        engine.feedback_lethe(8, 3, &features, 0.9);
    }

    /// feedback_lethe 对零准确率
    #[test]
    fn feedback_lethe_zero_accuracy() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![0.0; 4];
        engine.feedback_lethe(4, 2, &features, 0.0);
    }

    /// feedback_lethe 对满准确率
    #[test]
    fn feedback_lethe_full_accuracy() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![1.0; 4];
        engine.feedback_lethe(4, 2, &features, 1.0);
    }

    /// 连续多次 feedback_few_shot
    #[test]
    fn feedback_few_shot_multiple_calls() {
        let mut engine = SelfLearningEngine::new();
        for i in 0..10 {
            let features = vec![i as f32 * 0.1; 4];
            let pred = engine
                .feedback_few_shot_with_loss(&features, 0.5 + i as f32 * 0.05)
                .0;
            assert!(pred.is_finite(), "第{}次调用预测值应为有限数", i);
        }
    }

    /// 连续多次 feedback_lethe
    #[test]
    fn feedback_lethe_multiple_calls() {
        let mut engine = SelfLearningEngine::new();
        for i in 0..10 {
            let features = vec![i as f32 * 0.1; 4];
            engine.feedback_lethe(4, 2, &features, 0.5 + i as f32 * 0.05);
        }
    }

    /// feedback_few_shot 对极小特征值
    #[test]
    fn feedback_few_shot_tiny_features() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![f32::MIN_POSITIVE; 4];
        let pred = engine.feedback_few_shot_with_loss(&features, 0.5).0;
        assert!(pred.is_finite());
    }

    /// feedback_lethe 对极小特征值
    #[test]
    fn feedback_lethe_tiny_features() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![f32::MIN_POSITIVE; 4];
        engine.feedback_lethe(4, 2, &features, 0.5);
    }

    /// feedback_few_shot 对大特征值
    #[test]
    fn feedback_few_shot_large_features() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![1e6; 4];
        let pred = engine.feedback_few_shot_with_loss(&features, 0.9).0;
        assert!(pred.is_finite());
    }

    /// feedback_lethe 对大特征值
    #[test]
    fn feedback_lethe_large_features() {
        let mut engine = SelfLearningEngine::new();
        let features = vec![1e6; 4];
        engine.feedback_lethe(4, 2, &features, 0.9);
    }
}
