//! 实现成熟度: [Partial]
//!
// ========================================================================
// TinyInferenceModel — SRM 蒸馏优化 (纯矩阵推理)
//
// 轻量级神经网络推理模型，用于学习索引的辅助决策。
// 支持 softmax 输出和单步 SGD 训练，无需外部依赖。
// ========================================================================

use serde::{Deserialize, Serialize};

/// 轻量级推理模型 — 纯矩阵运算 + softmax
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TinyInferenceModel {
    weights: Vec<Vec<f32>>,
    bias: Vec<f32>,
    input_dim: usize,
    output_dim: usize,
}

impl TinyInferenceModel {
    /// 创建指定维度的模型，权重使用 Xavier 初始化
    pub fn new(input_dim: usize, output_dim: usize) -> Self {
        let scale = (2.0 / (input_dim + output_dim) as f32).sqrt();
        let weights = (0..output_dim)
            .map(|_| (0..input_dim).map(|_| rand_factor() * scale).collect())
            .collect();
        Self {
            weights,
            bias: vec![0.0; output_dim],
            input_dim,
            output_dim,
        }
    }

    /// 前向推理，返回 softmax 概率分布
    pub fn predict(&self, input: &[f32]) -> Vec<f32> {
        let mut scores = Vec::with_capacity(self.output_dim);
        for i in 0..self.output_dim {
            let mut sum = self.bias[i];
            for (&w, &inp) in self.weights[i].iter().zip(input).take(self.input_dim) {
                sum += w * inp;
            }
            scores.push(sum);
        }
        let max_s = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: Vec<f32> = scores.iter().map(|s| (s - max_s).exp()).collect();
        let sum: f32 = exps.iter().sum();
        exps.into_iter().map(|e| e / sum).collect()
    }

    /// 单步 SGD 训练
    pub fn train_one(&mut self, input: &[f32], target: usize, lr: f32) {
        let probs = self.predict(input);
        for (i, (prob, (w_row, bias))) in probs
            .iter()
            .zip(self.weights.iter_mut().zip(self.bias.iter_mut()))
            .enumerate()
        {
            let t = if i == target { 1.0 } else { 0.0 };
            let grad = prob - t;
            for (w, &inp) in w_row.iter_mut().zip(input).take(self.input_dim) {
                *w -= lr * grad * inp;
            }
            *bias -= lr * grad;
        }
    }

    /// 预测类别（最大概率对应的索引）
    pub fn predict_class(&self, input: &[f32]) -> usize {
        self.predict(input)
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }
}

/// 确定性伪随机因子生成（线程本地种子，用于 Xavier 初始化）
fn rand_factor() -> f32 {
    use std::cell::Cell;
    thread_local! { static SEED: Cell<u64> = const { Cell::new(12345) }; }
    SEED.with(|s| {
        let mut seed = s.get();
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        s.set(seed);
        ((seed >> 33) as f32) / (1u64 << 31) as f32 - 1.0
    })
}
