//! SelfLearningEngine 辅助方法（从 core.rs 拆分）
//!
//! 将 feedback_few_shot 和 feedback_lethe 子步骤独立存放，
//! 减少 core.rs 主文件体积。

impl super::core::SelfLearningEngine {
    /// FewShot 适应与元训练反馈
    pub(super) fn feedback_few_shot(&mut self, features: &[f32], accuracy: f32) -> f32 {
        let fs_samples = vec![(features.to_vec(), accuracy)];
        let adapted = self.few_shot.fast_adapt(&fs_samples);
        let fs_pred = self.few_shot.predict_adapted(&adapted, features);

        let meta_tasks = vec![fs_samples];
        self.few_shot.meta_train(&meta_tasks);
        let (meta_steps, adapted_count) = self.few_shot.stats();
        tracing::debug!(
            few_shot_pred = fs_pred,
            meta_train_steps = meta_steps,
            adapted_count,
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
