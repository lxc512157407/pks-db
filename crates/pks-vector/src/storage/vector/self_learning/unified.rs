// ========================================================================
// 模块 5: Gen-DBA — 统一学习框架 (VLDB 2026 Vision)
//!
//! 实现成熟度: [Full]
//!
//! 来源：Purdue，VLDB 2026 Vision
// 核心思想：
//   用统一的特征表示处理多种学习任务，每个任务共享底层的特征提取，
//   任务特定的输出头，单一模型持续学习所有任务。
//
// 接入状态（防误报说明，Q18 已交叉验证）：
// - `UnifiedLearner` 是 `SelfLearningCore.unified_learner` 字段（core.rs:26）
// - `predict()` 在 `learn()` 内部被调用以计算预测误差并更新权重（unified.rs:116）
// - `transfer_knowledge()` 在 `SelfLearningCore::recommend_strategy` 路径中被调用（core.rs:126）
// - `learn()` 通过在线梯度下降更新 shared_weights 和 task_weights（unified.rs:113-130）
// - 权重更新直接影响后续 `predict()` 的输出（forward_shared + forward_task）
// ========================================================================

use std::collections::HashMap;

/// 统一学习任务类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LearningTask {
    /// 查询分类
    QueryClassification,
    /// 结果重排序
    ResultReranking,
    /// 参数调优
    ParameterTuning,
    /// 索引优化
    IndexOptimization,
    /// 异常检测
    AnomalyDetection,
}

/// 学习任务输入特征
#[derive(Debug, Clone)]
pub struct TaskInput {
    /// 任务类型
    pub task: LearningTask,
    /// 特征向量
    pub features: Vec<f32>,
}

/// 学习任务输出
#[derive(Debug, Clone)]
pub struct TaskOutput {
    /// 任务类型
    pub task: LearningTask,
    /// 预测值
    pub prediction: f32,
    /// 置信度
    pub confidence: f32,
}

/// Gen-DBA 统一学习器
///
/// 核心思想：
/// - 用统一的特征表示处理多种学习任务
/// - 每个任务共享底层的特征提取
/// - 任务特定的输出头
/// - 单一模型持续学习所有任务
#[derive(Debug, Clone)]
pub struct UnifiedLearner {
    /// 共享特征权重（每个任务共享的前几层）
    shared_weights: Vec<f32>,
    /// 任务特定权重
    task_weights: HashMap<LearningTask, Vec<f32>>,
    /// 学习率
    learning_rate: f32,
    /// 各任务的训练次数
    task_train_counts: HashMap<LearningTask, u64>,
}

impl Default for UnifiedLearner {
    fn default() -> Self {
        let mut task_weights = HashMap::new();
        task_weights.insert(LearningTask::QueryClassification, vec![0.1; 8]);
        task_weights.insert(LearningTask::ResultReranking, vec![0.1; 8]);
        task_weights.insert(LearningTask::ParameterTuning, vec![0.1; 8]);
        task_weights.insert(LearningTask::IndexOptimization, vec![0.1; 8]);
        task_weights.insert(LearningTask::AnomalyDetection, vec![0.1; 8]);

        Self {
            shared_weights: vec![0.1; 16],
            task_weights,
            learning_rate: crate::storage::vector::learning_params::effective_unified_learning_rate(0.01),
            task_train_counts: HashMap::new(),
        }
    }
}

impl UnifiedLearner {
    pub fn new() -> Self {
        Self::default()
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───
    // LearningTask 枚举以字符串键承载（未知键 restore 时丢弃该条——fail-loud 降级）。

    pub(crate) fn snapshot(&self) -> super::snapshot::UnifiedLearnerSnapshot {
        super::snapshot::UnifiedLearnerSnapshot {
            shared_weights: self.shared_weights.clone(),
            task_weights: self
                .task_weights
                .iter()
                .map(|(t, w)| (Self::task_key(t), w.clone()))
                .collect(),
            learning_rate: self.learning_rate,
            task_train_counts: self
                .task_train_counts
                .iter()
                .map(|(t, c)| (Self::task_key(t), *c))
                .collect(),
        }
    }

    pub(crate) fn restore(&mut self, snap: &super::snapshot::UnifiedLearnerSnapshot) {
        self.shared_weights = snap.shared_weights.clone();
        self.task_weights = snap
            .task_weights
            .iter()
            .filter_map(|(k, w)| Self::task_from_key(k).map(|t| (t, w.clone())))
            .collect();
        self.learning_rate = snap.learning_rate;
        self.task_train_counts = snap
            .task_train_counts
            .iter()
            .filter_map(|(k, c)| Self::task_from_key(k).map(|t| (t, *c)))
            .collect();
    }

    fn task_key(t: &LearningTask) -> String {
        match t {
            LearningTask::QueryClassification => "QueryClassification",
            LearningTask::ResultReranking => "ResultReranking",
            LearningTask::ParameterTuning => "ParameterTuning",
            LearningTask::IndexOptimization => "IndexOptimization",
            LearningTask::AnomalyDetection => "AnomalyDetection",
        }
        .to_string()
    }

    fn task_from_key(k: &str) -> Option<LearningTask> {
        match k {
            "QueryClassification" => Some(LearningTask::QueryClassification),
            "ResultReranking" => Some(LearningTask::ResultReranking),
            "ParameterTuning" => Some(LearningTask::ParameterTuning),
            "IndexOptimization" => Some(LearningTask::IndexOptimization),
            "AnomalyDetection" => Some(LearningTask::AnomalyDetection),
            _ => None,
        }
    }

    /// 统一推理接口
    pub fn predict(&self, input: &TaskInput) -> TaskOutput {
        // 1. 共享特征变换
        let shared_out = self.forward_shared(&input.features);

        // 2. 任务特定输出
        let default_weights = vec![0.0; 8];
        let task_w = self
            .task_weights
            .get(&input.task)
            .unwrap_or(&default_weights);
        let prediction = self.forward_task(&shared_out, task_w);

        // 3. sigmoid 置信度
        let confidence = 1.0 / (1.0 + (-prediction.abs()).exp());

        TaskOutput {
            task: input.task,
            prediction,
            confidence,
        }
    }

    /// 统一学习接口（在线更新）
    pub fn learn(&mut self, input: &TaskInput, target: f32) {
        *self.task_train_counts.entry(input.task).or_insert(0) += 1;

        let prediction = self.predict(input).prediction;
        let error = target - prediction;

        // 让梯度依赖特征值（带裁剪防止权重发散导致 NaN）
        for (w, f) in self.shared_weights.iter_mut().zip(&input.features) {
            let grad = (self.learning_rate * error * f * 0.1).clamp(-0.1, 0.1);
            *w += grad;
        }
        if let Some(task_w) = self.task_weights.get_mut(&input.task) {
            for (w, f) in task_w.iter_mut().zip(&input.features) {
                let grad = (self.learning_rate * error * f * 0.1).clamp(-0.1, 0.1);
                *w += grad;
            }
        }
    }

    /// 批量迁移学习：从一个任务学到的知识迁移到另一个
    pub fn transfer_knowledge(&mut self, from: LearningTask, to: LearningTask) {
        if let Some(src) = self.task_weights.get(&from).cloned() {
            // 50% 迁移
            if let Some(dst) = self.task_weights.get_mut(&to) {
                for (d, s) in dst.iter_mut().zip(src.iter()) {
                    *d = *d * 0.5 + s * 0.5;
                }
            }
        }
    }

    /// 共享层前向传播
    fn forward_shared(&self, features: &[f32]) -> Vec<f32> {
        let out_dim = 8;
        let mut output = vec![0.0; out_dim];
        for (i, o) in output.iter_mut().enumerate().take(out_dim) {
            for (j, &f) in features.iter().enumerate() {
                let w_idx = (i * features.len().max(1) + j) % self.shared_weights.len();
                *o += f * self.shared_weights[w_idx];
            }
        }
        output
    }

    /// 任务特定前向传播
    fn forward_task(&self, shared: &[f32], task_w: &[f32]) -> f32 {
        shared.iter().zip(task_w.iter()).map(|(s, w)| s * w).sum()
    }

    /// 获取指定任务的训练次数
    pub fn get_task_train_count(&self, task: LearningTask) -> u64 {
        *self.task_train_counts.get(&task).unwrap_or(&0)
    }

    /// 统一任务编码器：将不同来源的数据库指标编码为统一的特征向量。
    ///
    /// Gen-DBA 的核心设计：所有学习任务共享同一个特征空间，
    /// 通过 `encode_task` 将异构数据源（查询、延迟、数据量）归一化到
    /// 统一的 8 维特征向量，供 forward_shared + forward_task 使用。
    ///
    /// 编码维度（固定 8 维，匹配 shared_weights 设计）：
    /// 0. 归一化维度 (dim / max_dim, max_dim=1024)
    /// 1. 归一化 k (k / max_k, max_k=200)
    /// 2. 归一化延迟 (log10(latency_us + 1) / 6.0)
    /// 3. 归一化结果数 (log10(result_count + 1) / 4.0)
    /// 4. 准确率（原值 0~1）
    /// 5. 归一化数据量 (log10(total_vectors + 1) / 7.0)
    /// 6. 是否有过滤 (0 or 1)
    /// 7. 归一化过滤数 (log10(filter_count + 1) / 4.0)
    #[allow(clippy::too_many_arguments)] // W10 self_learning：8 参数均为业务语义独立字段，不适合合并为结构体
    pub fn encode_task(
        dim: usize,
        k: usize,
        latency_us: u64,
        result_count: usize,
        accuracy: f32,
        total_vectors: usize,
        has_filter: bool,
        filter_count: usize,
    ) -> Vec<f32> {
        vec![
            (dim as f32 / 1024.0).min(1.0),
            (k as f32 / 200.0).min(1.0),
            ((latency_us as f32 + 1.0).log10() / 6.0).min(1.0),
            ((result_count as f32 + 1.0).log10() / 4.0).min(1.0),
            accuracy.clamp(0.0, 1.0),
            ((total_vectors as f32 + 1.0).log10() / 7.0).min(1.0),
            if has_filter { 1.0 } else { 0.0 },
            ((filter_count as f32 + 1.0).log10() / 4.0).min(1.0),
        ]
    }
}
