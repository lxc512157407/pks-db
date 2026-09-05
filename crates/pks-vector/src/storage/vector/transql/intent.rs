//! 实现成熟度: [Partial]
/// 查询意图分类与在线学习模块
///
/// 实现在线学习的线性分类器（Google Proxy Model — SIGMOD 2026）。
/// 将查询特征映射为 5 维向量，用 softmax 线性分类器预测意图。
/// 每次 DSQP 执行后，如果用户行为暗示分类正确/错误，就更新权重。
/// 这和 Google 在 BigQuery/AlloyDB 中用 logistic regression on embeddings
/// 替代 LLM 调用的思路一致 — 区别是我们用查询特征代替 embedding。
use std::collections::HashMap;

/// 查询意图类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QueryIntent {
    /// 精确匹配（已知目标）
    Exact,
    /// 模糊搜索（近似目标）
    Fuzzy,
    /// 探索性搜索（无明确目标）
    Exploratory,
}

/// 推理模型类型
#[derive(Debug, Clone, Copy)]
pub enum InferenceModel {
    /// 查询意图分类器
    QueryClassifier,
    /// 结果重排序器
    ResultReranker,
    /// 相似度判断器
    SimilarityJudge,
    /// 多引擎投票器
    EnsembleVoter,
}

/// 查询特征向量（用于分类器输入）
#[derive(Debug, Clone)]
pub struct QueryFeatures {
    /// 查询向量范数
    pub query_norm: f32,
    /// 过滤条件数量
    pub filter_count: usize,
    /// 请求的 top-k
    pub top_k: usize,
    /// 数据集大小
    pub dataset_size: usize,
    /// 查询向量维度
    pub dimensions: usize,
}

/// 重排序特征
#[derive(Debug, Clone)]
pub struct RerankFeatures {
    /// 原始距离
    pub distance: f32,
    /// 向量在索引中的位置（靠前=热门）
    pub position: usize,
    /// 向量的属性匹配度（0.0~1.0）
    pub attr_match: f32,
}

/// TranSQL+ 配置
#[derive(Debug, Clone)]
pub struct TransqlConfig {
    /// 查询意图分类阈值
    pub classifier_threshold: f32,
    /// 重排序权重: [距离权重, 位置权重, 属性权重]
    pub rerank_weights: [f32; 3],
    /// 相似度判断阈值
    pub similarity_threshold: f32,
    /// 是否启用所有推理
    pub enabled_models: Vec<InferenceModel>,
    /// 在线学习率
    pub learning_rate: f32,
}

impl Default for TransqlConfig {
    fn default() -> Self {
        Self {
            classifier_threshold: 0.5,
            rerank_weights: [0.6, 0.1, 0.3],
            similarity_threshold: 0.7,
            enabled_models: vec![
                InferenceModel::QueryClassifier,
                InferenceModel::ResultReranker,
                InferenceModel::SimilarityJudge,
                InferenceModel::EnsembleVoter,
            ],
            learning_rate: crate::storage::vector::learning_params::effective_transql_learning_rate(0.01),
        }
    }
}

/// 搜索意图参数
#[derive(Debug, Clone)]
pub struct SearchIntentParams {
    /// ef 搜索宽度倍率
    pub ef_multiplier: f32,
    /// nprobe 探测数量倍率
    pub nprobe_multiplier: f32,
    /// 是否启用重排序
    pub rerank_enabled: bool,
    /// 参数描述
    pub description: String,
}

/// TranSQL+ 统计
#[derive(Debug, Clone)]
pub struct TransqlStats {
    /// 推理总次数
    pub inference_count: usize,
    /// 分类器统计
    pub classifier_stats: HashMap<QueryIntent, usize>,
    /// 重排序学习样本数
    pub rerank_samples: usize,
    /// 当前重排序权重
    pub current_rerank_weights: [f32; 3],
}

/// 查询特征 → 5 维归一化向量
///
/// 特征: [top_k_norm, filter_count_norm, query_norm_norm, dataset_size_norm, dimensions_norm]
#[derive(Debug, Clone)]
#[doc(hidden)]
pub struct FeatureVector(pub [f32; 5]);

impl FeatureVector {
    /// 从查询特征构建归一化特征向量
    pub fn from_query(features: &QueryFeatures) -> Self {
        // 归一化到 [0, 1]
        let top_k_norm = (features.top_k as f32 / 100.0).min(1.0);
        let filter_norm = (features.filter_count as f32 / 10.0).min(1.0);
        let norm_norm = features.query_norm.min(10.0) / 10.0;
        let size_norm = (features.dataset_size as f32 / 1_000_000.0).min(1.0);
        let dim_norm = (features.dimensions as f32 / 2048.0).min(1.0);
        FeatureVector([top_k_norm, filter_norm, norm_norm, size_norm, dim_norm])
    }

    /// 点积运算
    pub fn dot(&self, weights: &[f32; 5]) -> f32 {
        self.0.iter().zip(weights.iter()).map(|(a, b)| a * b).sum()
    }
}

/// 三类意图的权重矩阵 (3 × 5)
///
/// 每行是一个意图的线性分类器权重：
/// - Exact: top_k 小 + 无过滤 → 高分
/// - Exploratory: top_k 大 + 多过滤 → 高分
/// - Fuzzy: 其他情况 → 高分
#[derive(Clone)]
#[doc(hidden)]
pub struct IntentWeights {
    /// [Exact, Exploratory, Fuzzy] × [5 features]
    pub weights: [[f32; 5]; 3],
}

impl Default for IntentWeights {
    fn default() -> Self {
        // 初始权重来自经验规则（之后会被在线学习优化）
        Self {
            weights: [
                // Exact: top_k 负相关, filter 负相关
                [-0.8, -0.6, 0.2, 0.0, -0.1],
                // Exploratory: top_k 正相关, filter 正相关
                [0.7, 0.6, -0.1, 0.3, 0.1],
                // Fuzzy: 中间值
                [0.1, 0.0, 0.3, 0.1, 0.2],
            ],
        }
    }
}

impl IntentWeights {
    /// softmax 预测三个意图的概率
    pub fn predict(&self, features: &FeatureVector) -> [f32; 3] {
        let scores = [
            features.dot(&self.weights[0]),
            features.dot(&self.weights[1]),
            features.dot(&self.weights[2]),
        ];

        // BUG-9 修复：极端特征值（Inf/NaN）导致 softmax 产生 NaN
        // 当 scores 含 Inf 时 (Inf-Inf).exp() = NaN，返回均匀分布作为安全回退
        if scores.iter().any(|&s| !s.is_finite()) {
            return [1.0 / 3.0; 3];
        }

        // softmax
        let max_score = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: [f32; 3] = scores.map(|s| (s - max_score).exp());
        let sum: f32 = exps.iter().sum();
        exps.map(|e| e / sum)
    }

    /// 在线学习：用梯度下降更新权重
    ///
    /// target: 0=Exact, 1=Exploratory, 2=Fuzzy
    pub fn update(&mut self, features: &FeatureVector, target: usize, lr: f32) {
        // BUG-10 修复：极端特征值（Inf/NaN）导致梯度溢出，直接跳过更新
        if features.0.iter().any(|&f| !f.is_finite()) {
            return;
        }

        let probs = self.predict(features);

        // softmax 梯度: ∂loss/∂w_i = (prob_i - target_i) * feature
        for (i, (prob, weight_row)) in probs.iter().zip(self.weights.iter_mut()).enumerate() {
            let target_val = if i == target { 1.0 } else { 0.0 };
            let gradient = prob - target_val;
            for (w, &feat) in weight_row.iter_mut().zip(features.0.iter()) {
                let new_w = *w - lr * gradient * feat;
                // 防止数值溢出：更新后非有限则保持原值
                *w = if new_w.is_finite() { new_w } else { *w };
            }
        }
    }
}

/// 重排序在线学习状态
#[derive(Clone)]
#[doc(hidden)]
pub struct RerankLearner {
    /// 当前权重 [距离, 位置, 属性]
    pub weights: [f32; 3],
    /// 学习率
    pub lr: f32,
    /// 样本计数
    pub sample_count: usize,
}

impl RerankLearner {
    /// 创建重排序学习器
    pub fn new(initial_weights: [f32; 3], lr: f32) -> Self {
        Self {
            weights: initial_weights,
            lr,
            sample_count: 0,
        }
    }

    /// 在线更新权重（基于用户点击/跳过反馈）
    ///
    /// clicked: 用户点击的结果特征
    /// skipped: 用户跳过的结果特征
    pub fn update_from_feedback(&mut self, clicked: &RerankFeatures, skipped: &RerankFeatures) {
        self.sample_count += 1;

        let clicked_score = self.score(clicked);
        let skipped_score = self.score(skipped);

        // 如果被跳过的分数反而更高，说明权重需要调整
        if skipped_score > clicked_score {
            let diff = skipped_score - clicked_score;
            // 增大 clicked 特征的权重，减小 skipped 特征的权重
            let clicked_feats = [
                1.0 / (1.0 + clicked.distance),
                1.0 - (clicked.position as f32 / 10000.0).min(1.0),
                clicked.attr_match,
            ];
            let skipped_feats = [
                1.0 / (1.0 + skipped.distance),
                1.0 - (skipped.position as f32 / 10000.0).min(1.0),
                skipped.attr_match,
            ];

            for i in 0..3 {
                self.weights[i] += self.lr * diff * (clicked_feats[i] - skipped_feats[i]);
            }

            // 归一化权重
            let sum: f32 = self.weights.iter().map(|w| w.abs()).sum();
            if sum > 0.0 {
                for w in &mut self.weights {
                    *w /= sum;
                }
            }
        }
    }

    /// 计算重排序分数
    pub fn score(&self, feat: &RerankFeatures) -> f32 {
        let dist_score = 1.0 / (1.0 + feat.distance);
        let pos_score = 1.0 - (feat.position as f32 / 10000.0).min(1.0);
        self.weights[0] * dist_score
            + self.weights[1] * pos_score
            + self.weights[2] * feat.attr_match
    }
}
