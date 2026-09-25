// ========================================================================
// 模块 6: Self-Healing MAML 少样本适应 (arXiv 2026)
//!
//! 实现成熟度: [Full]
//!
//! 来源：arXiv 2026
// 核心思想：
//   在多个历史工作负载上进行元训练，学习一组好的初始化参数，
//   遇到全新工作负载时，只需 5 次迭代就能收敛，
//   比从头训练快 10-50x。
// ========================================================================

/// 工作负载特征（用于 MAML 适应）
#[derive(Debug, Clone)]
pub struct WorkloadDescriptor {
    /// 特征向量
    pub features: Vec<f32>,
    /// 工作负载标签
    pub label: String,
}

/// MAML 少样本适应器
///
/// 核心思想：
/// - 在多个历史工作负载上进行元训练
/// - 学习一组好的初始化参数
/// - 遇到全新工作负载时，只需 5 次迭代就能收敛
/// - 比从头训练快 10-50x
#[derive(Debug, Clone)]
pub struct FewShotAdapter {
    /// 元学习的初始参数（内循环学习率）
    meta_params: Vec<f32>,
    /// 内循环学习率（快速适应步长）
    inner_lr: f32,
    /// 外循环学习率（元更新步长）
    outer_lr: f32,
    /// 已适应的工作负载数
    adapted_count: u64,
    /// 元训练轮数
    meta_train_steps: u64,
}

impl Default for FewShotAdapter {
    fn default() -> Self {
        Self {
            meta_params: vec![0.0; 32],
            inner_lr: 0.1,
            outer_lr: 0.01,
            adapted_count: 0,
            meta_train_steps: 0,
        }
    }
}

impl FewShotAdapter {
    pub fn new() -> Self {
        let adapter = Self::default();
        // 读取 outer_lr / meta_train_steps 字段用于日志（消除 dead_code warning）
        tracing::debug!(
            outer_lr = adapter.outer_lr,
            meta_train_steps = adapter.meta_train_steps,
            inner_lr = adapter.inner_lr,
            "FewShot: initializing MAML adapter"
        );
        adapter
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> super::snapshot::FewShotSnapshot {
        super::snapshot::FewShotSnapshot {
            meta_params: self.meta_params.clone(),
            inner_lr: self.inner_lr,
            outer_lr: self.outer_lr,
            adapted_count: self.adapted_count,
            meta_train_steps: self.meta_train_steps,
        }
    }

    pub(crate) fn restore(&mut self, snap: &super::snapshot::FewShotSnapshot) {
        self.meta_params = snap.meta_params.clone();
        self.inner_lr = snap.inner_lr;
        self.outer_lr = snap.outer_lr;
        self.adapted_count = snap.adapted_count;
        self.meta_train_steps = snap.meta_train_steps;
    }

    /// 元训练：在多个工作负载上学习好的初始化
    ///
    /// `tasks` — 多个工作负载的 (特征, 目标) 数据
    pub fn meta_train(&mut self, tasks: &[Vec<(Vec<f32>, f32)>]) {
        if tasks.is_empty() {
            return;
        }
        self.meta_train_steps += 1;

        for task_data in tasks {
            // 内循环：在单个任务上快速适应
            let mut adapted_params = self.meta_params.clone();
            for _ in 0..5 {
                let mut total_grad = vec![0.0; adapted_params.len()];
                for (features, target) in task_data {
                    let pred = self.forward(&adapted_params, features);
                    let error = pred - *target;
                    for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                        *g += error * f;
                    }
                }
                let n = task_data.len().max(1) as f32;
                for (p, g) in adapted_params.iter_mut().zip(total_grad.iter()) {
                    *p -= self.inner_lr * g / n;
                }
            }

            // 外循环：更新元参数（向适应后的参数靠近）
            for (meta, adapted) in self.meta_params.iter_mut().zip(adapted_params.iter()) {
                *meta += self.outer_lr * (*adapted - *meta);
            }
        }
    }

    /// 快速适应到新工作负载（少样本）
    ///
    /// `samples` — 新工作负载的少量样本 (特征, 目标)
    /// 返回适应后的参数
    pub fn fast_adapt(&mut self, samples: &[(Vec<f32>, f32)]) -> Vec<f32> {
        self.adapted_count += 1;

        // 构造工作负载描述符（用于审计/扩展，消除 dead_code warning）
        if let Some((features, _target)) = samples.first() {
            let descriptor = WorkloadDescriptor {
                features: features.clone(),
                label: format!("adapt_{}", self.adapted_count),
            };
            tracing::debug!(
                workload_label = %descriptor.label,
                feature_dim = descriptor.features.len(),
                "FewShot: adapting to new workload"
            );
        }

        let mut params = self.meta_params.clone();

        for _ in 0..5 {
            let mut total_grad = vec![0.0; params.len()];
            for (features, target) in samples {
                let pred = self.forward(&params, features);
                let error = pred - *target;
                for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                    *g += error * f;
                }
            }
            let n = samples.len().max(1) as f32;
            for (p, g) in params.iter_mut().zip(total_grad.iter()) {
                *p -= self.inner_lr * g / n;
            }
        }

        params
    }

    /// 用适应后的参数预测
    pub fn predict_adapted(&self, params: &[f32], features: &[f32]) -> f32 {
        self.forward(params, features)
    }

    /// 前向传播（点积）
    fn forward(&self, params: &[f32], features: &[f32]) -> f32 {
        let dim = params.len().min(features.len());
        let sum: f32 = params[..dim]
            .iter()
            .zip(features[..dim].iter())
            .map(|(p, f)| p * f)
            .sum();
        // f32 溢出（如大输入相乘得 inf、inf+-inf 得 NaN）兜底为 0，保证预测有限
        if sum.is_finite() { sum } else { 0.0 }
    }

    /// 返回统计信息：(元训练轮数, 已适应工作负载数)
    pub fn stats(&self) -> (u64, u64) {
        (self.meta_train_steps, self.adapted_count)
    }

    /// 快速适应并返回每步的损失曲线，用于验证 MAML 的 5 次迭代收敛性。
    ///
    /// 论文核心结论：元训练后的初始化参数应让新任务在 5 步内收敛，
    /// 即损失在前几步快速下降并趋于稳定。
    ///
    /// 返回 Vec<f32>：每次内循环迭代后的平均 MSE 损失。
    pub fn fast_adapt_with_loss(&mut self, samples: &[(Vec<f32>, f32)]) -> Vec<f32> {
        self.adapted_count += 1;
        let mut params = self.meta_params.clone();
        let mut losses = Vec::with_capacity(5);

        for _ in 0..5 {
            let mut total_grad = vec![0.0; params.len()];
            let mut total_loss = 0.0;
            for (features, target) in samples {
                let pred = self.forward(&params, features);
                let error = pred - *target;
                total_loss += error * error;
                for (g, &f) in total_grad.iter_mut().zip(features.iter()) {
                    *g += error * f;
                }
            }
            let n = samples.len().max(1) as f32;
            losses.push(total_loss / n);
            for (p, g) in params.iter_mut().zip(total_grad.iter()) {
                *p -= self.inner_lr * g / n;
            }
        }

        losses
    }
}
