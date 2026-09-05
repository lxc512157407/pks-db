//! D-RAG 可微检索器
//!
//! 实现成熟度: [Partial]
//!
//! 论文: D-RAG (EMNLP 2025)
//! 检索器+生成器端到端联合优化，Gumbel-Softmax 可微子图采样。

/// 可微检索参数
#[derive(Debug, Clone)]
pub struct DifferentiableRetriever {
    pub(crate) doc_weights: Vec<f32>,
    pub(crate) temperature: f32,
    pub(crate) learning_rate: f32,
}

impl DifferentiableRetriever {
    /// 创建新的可微检索器
    pub fn new(num_docs: usize) -> Self {
        Self {
            doc_weights: vec![1.0; num_docs],
            temperature: 1.0,
            learning_rate: crate::storage::vector::learning_params::effective_gnn_learning_rate(0.01),
        }
    }

    /// Gumbel-Softmax 可微采样
    ///
    /// 返回每个文档的采样概率（连续松弛）
    pub fn gumbel_softmax_sample(&self, scores: &[f32]) -> Vec<f32> {
        let gumbel_noise: Vec<f32> = scores
            .iter()
            .map(|_| {
                // A54: 使用系统时间纳秒作为随机源，避免内存地址导致的确定性噪声
                let nanos = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .subsec_nanos() as f32;
                let u = 0.0001 + (nanos / 1_000_000_000.0 * 0.9999);
                -(-u.ln()).ln()
            })
            .collect();

        let logits: Vec<f32> = scores
            .iter()
            .zip(gumbel_noise.iter())
            .zip(self.doc_weights.iter())
            .map(|((s, g), w)| (s * w + g) / self.temperature)
            .collect();

        let max_logit = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exp_sum: f32 = logits.iter().map(|l| (l - max_logit).exp()).sum();
        logits
            .iter()
            .map(|l| (l - max_logit).exp() / exp_sum)
            .collect()
    }

    /// 根据反馈更新权重（梯度下降）
    pub fn update(&mut self, probs: &[f32], relevance_labels: &[f32]) {
        for (i, (prob, label)) in probs.iter().zip(relevance_labels.iter()).enumerate() {
            if i < self.doc_weights.len() {
                let gradient = prob - label;
                self.doc_weights[i] -= self.learning_rate * gradient;
            }
        }
    }
}
