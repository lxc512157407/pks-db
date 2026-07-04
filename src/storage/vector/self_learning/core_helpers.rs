//! SelfLearningEngine 辅助方法（从 core.rs 拆分）
//!
//! 将 feedback_few_shot 和 feedback_lethe 子步骤独立存放，
//! 减少 core.rs 主文件体积。

impl super::core::SelfLearningEngine {
    /// FewShot 适应与元训练反馈
    pub(super) fn feedback_few_shot(&mut self, features: &[f32], accuracy: f32) -> f32 {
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
            .map(|&last| losses.first().map(|&first| last <= first * 1.1).unwrap_or(true))
            .unwrap_or(true);
        if !convergence_ok {
            tracing::warn!(
                ?losses,
                "FewShot: 损失未收敛（MAML 元初始化可能失效），跳过元训练本轮"
            );
        } else {
            let meta_tasks = vec![fs_samples];
            self.few_shot.meta_train(&meta_tasks);
        }

        let (meta_steps, adapted_count) = self.few_shot.stats();
        tracing::debug!(
            few_shot_pred = fs_pred,
            meta_train_steps = meta_steps,
            adapted_count,
            loss_curve = ?losses,
            "FewShot: 适应与元训练"
        );
        fs_pred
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
            "lethe 持续学习统计"
        );
    }
}
