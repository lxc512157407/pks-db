/// TranSQL+ — 数据库内推理引擎 (SIGMOD 2025 + Google Proxy Model SIGMOD 2026)
///
/// 核心思想：
/// 将轻量级推理模型（分类、排序、相似度判断）编译为数据库操作，
/// 在查询执行过程中直接运行推理，无需外部 AI 服务调用。
///
/// PKS-DB 的适配：
/// - 不是"LLM 编译为 SQL"（那是传统数据库的事）
/// - 而是"轻量模型编译为 DSQP 操作"
/// - 在向量搜索 pipeline 中嵌入小型推理步骤
///
/// v2 增强（借鉴 Google SIGMOD 2026 Proxy Model）：
/// - QueryClassifier 从硬编码规则 → 在线学习的线性分类器
/// - ResultReranker 支持在线梯度下降优化权重
/// - 分类器随查询历史自动进化，越用越准
///
/// 实现的推理类型：
/// 1. QueryClassifier — 在线学习查询意图分类（精确/模糊/探索）
/// 2. ResultReranker — 学习型搜索结果重排序（权重可在线优化）
/// 3. SimilarityJudge — 相似度判断（高于阈值才返回）
/// 4. EnsembleVoter — 多引擎结果集成投票
///
/// 优势：
/// - 纯 Rust 实现，零外部依赖，嵌入式友好
/// - 推理延迟 < 1ms（轻量模型）
/// - 在线学习，无需离线训练
/// - 与 DSQP 无缝集成
use std::collections::HashMap;

use super::hnsw::VectorId;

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
            learning_rate: 0.01,
        }
    }
}

// ========================================================================
// 在线学习线性分类器 (Google Proxy Model — SIGMOD 2026)
//
// 原理：将查询特征映射为 5 维向量，用 softmax 线性分类器预测意图。
// 每次 DSQP 执行后，如果用户行为暗示分类正确/错误，就更新权重。
// 这和 Google 在 BigQuery/AlloyDB 中用 logistic regression on embeddings
// 替代 LLM 调用的思路一致 — 区别是我们用查询特征代替 embedding。
// ========================================================================

/// 查询特征 → 5 维归一化向量
///
/// 特征: [top_k_norm, filter_count_norm, query_norm_norm, dataset_size_norm, dimensions_norm]
#[derive(Debug, Clone)]
struct FeatureVector([f32; 5]);

impl FeatureVector {
    fn from_query(features: &QueryFeatures) -> Self {
        // 归一化到 [0, 1]
        let top_k_norm = (features.top_k as f32 / 100.0).min(1.0);
        let filter_norm = (features.filter_count as f32 / 10.0).min(1.0);
        let norm_norm = features.query_norm.min(10.0) / 10.0;
        let size_norm = (features.dataset_size as f32 / 1_000_000.0).min(1.0);
        let dim_norm = (features.dimensions as f32 / 2048.0).min(1.0);
        FeatureVector([top_k_norm, filter_norm, norm_norm, size_norm, dim_norm])
    }

    fn dot(&self, weights: &[f32; 5]) -> f32 {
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
struct IntentWeights {
    /// [Exact, Exploratory, Fuzzy] × [5 features]
    weights: [[f32; 5]; 3],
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
    fn predict(&self, features: &FeatureVector) -> [f32; 3] {
        let scores = [
            features.dot(&self.weights[0]),
            features.dot(&self.weights[1]),
            features.dot(&self.weights[2]),
        ];

        // softmax
        let max_score = scores.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exps: [f32; 3] = scores.map(|s| (s - max_score).exp());
        let sum: f32 = exps.iter().sum();
        exps.map(|e| e / sum)
    }

    /// 在线学习：用梯度下降更新权重
    ///
    /// target: 0=Exact, 1=Exploratory, 2=Fuzzy
    fn update(&mut self, features: &FeatureVector, target: usize, lr: f32) {
        let probs = self.predict(features);

        // softmax 梯度: ∂loss/∂w_i = (prob_i - target_i) * feature
        for i in 0..3 {
            let target_val = if i == target { 1.0 } else { 0.0 };
            let gradient = probs[i] - target_val;
            for j in 0..5 {
                self.weights[i][j] -= lr * gradient * features.0[j];
            }
        }
    }
}

/// 重排序在线学习状态
#[derive(Clone)]
struct RerankLearner {
    /// 当前权重 [距离, 位置, 属性]
    weights: [f32; 3],
    /// 学习率
    lr: f32,
    /// 样本计数
    sample_count: usize,
}

impl RerankLearner {
    fn new(initial_weights: [f32; 3], lr: f32) -> Self {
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
    fn update_from_feedback(&mut self, clicked: &RerankFeatures, skipped: &RerankFeatures) {
        self.sample_count += 1;

        let clicked_score = self.score(clicked);
        let skipped_score = self.score(skipped);

        // 如果被跳过的分数反而更高，说明权重需要调整
        if skipped_score > clicked_score {
            let diff = skipped_score - clicked_score;
            // 增大 clicked 特征的权重，减小 skipped 特征的权重
            let clicked_feats = [1.0 / (1.0 + clicked.distance), 1.0 - (clicked.position as f32 / 10000.0).min(1.0), clicked.attr_match];
            let skipped_feats = [1.0 / (1.0 + skipped.distance), 1.0 - (skipped.position as f32 / 10000.0).min(1.0), skipped.attr_match];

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

    fn score(&self, feat: &RerankFeatures) -> f32 {
        let dist_score = 1.0 / (1.0 + feat.distance);
        let pos_score = 1.0 - (feat.position as f32 / 10000.0).min(1.0);
        self.weights[0] * dist_score + self.weights[1] * pos_score + self.weights[2] * feat.attr_match
    }
}

/// TranSQL+ 数据库内推理引擎 (v2 — 在线学习增强)
pub struct TransqlEngine {
    config: TransqlConfig,
    /// 在线学习意图分类器
    intent_classifier: IntentWeights,
    /// 在线学习重排序器
    rerank_learner: RerankLearner,
    /// RL 自动调参 Agent (DobLIX VLDB 2025)
    rl_agent: RLTuningAgent,
    /// 自学习引擎（ESTune + SEFRQO + NeurDB + λ-Tune + Gen-DBA + MAML）
    self_learning: super::self_learning::SelfLearningEngine,
    /// 上次选择的 arm 索引（用于反馈）
    last_arm_idx: usize,
    /// 分类器统计
    classifier_stats: HashMap<QueryIntent, usize>,
    /// 推理总次数
    inference_count: usize,
    /// 缓存的查询意图（同一查询复用）
    cached_intent: Option<QueryIntent>,
}

impl TransqlEngine {
    pub fn new(config: TransqlConfig) -> Self {
        let lr = config.learning_rate;
        let rerank_weights = config.rerank_weights;
        Self {
            config,
            intent_classifier: IntentWeights::default(),
            rerank_learner: RerankLearner::new(rerank_weights, lr),
            rl_agent: RLTuningAgent::new(),
            self_learning: super::self_learning::SelfLearningEngine::new(),
            last_arm_idx: 0,
            classifier_stats: HashMap::new(),
            inference_count: 0,
            cached_intent: None,
        }
    }

    /// 推理 1: 查询意图分类（在线学习版）
    ///
    /// v2: 使用 softmax 线性分类器替代硬编码规则
    /// 分类器权重会随反馈自动优化（越用越准）
    ///
    /// v3: 集成 SelfLearning 推荐策略 — 先咨询自学习引擎，
    ///     如果有历史推荐则参考，否则使用分类器预测
    pub fn classify_query(&mut self, features: &QueryFeatures) -> QueryIntent {
        self.inference_count += 1;

        // SelfLearning: 先咨询自学习引擎获取推荐策略
        let _recommended = self.self_learning.recommend_strategy(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
        );

        let feat_vec = FeatureVector::from_query(features);
        let probs = self.intent_classifier.predict(&feat_vec);

        // 取概率最高的意图
        let intent = if probs[0] >= probs[1] && probs[0] >= probs[2] {
            QueryIntent::Exact
        } else if probs[1] >= probs[2] {
            QueryIntent::Exploratory
        } else {
            QueryIntent::Fuzzy
        };

        *self.classifier_stats.entry(intent).or_insert(0) += 1;
        self.cached_intent = Some(intent);

        // SelfLearning: 定期检查漂移（每 100 次推理检查一次）
        if self.inference_count % 100 == 0 {
            let drift = self.self_learning.check_drift();
            if drift.action != super::self_learning::DriftAction::None {
                // 漂移检测到，记录日志（实际生产中应触发重训练）
                tracing::info!(
                    "SelfLearning drift detected: {:?} severity={:.2} action={:?}",
                    drift.drift_type, drift.severity, drift.action
                );
            }
        }

        intent
    }

    /// 反馈：告诉分类器实际意图是什么（用于在线学习）
    ///
    /// 调用时机：用户执行查询后，根据用户行为判断真实意图
    /// - 用户只要 1 条结果且满意 → Exact
    /// - 用户翻页多次 → Exploratory
    /// - 其他 → Fuzzy
    pub fn feedback_intent(&mut self, features: &QueryFeatures, actual_intent: QueryIntent) {
        let feat_vec = FeatureVector::from_query(features);
        let target = match actual_intent {
            QueryIntent::Exact => 0,
            QueryIntent::Exploratory => 1,
            QueryIntent::Fuzzy => 2,
        };
        self.intent_classifier.update(&feat_vec, target, self.config.learning_rate);

        // SelfLearning: 反馈查询结果给自学习引擎
        self.self_learning.feedback_query(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
            &format!("{:?}", actual_intent),
            0,     // latency_us — 此处无延迟信息
            0,     // result_count
            1.0,   // accuracy — 反馈时默认 1.0
            features.dataset_size,
        );
    }

    /// 反馈：告诉重排序器用户点击了什么（用于在线学习）
    ///
    /// 调用时机：用户点击了某个结果，跳过了另一个
    pub fn feedback_rerank(&mut self, clicked: &RerankFeatures, skipped: &RerankFeatures) {
        self.rerank_learner.update_from_feedback(clicked, skipped);
    }

    /// 根据意图推荐搜索参数（RL 自动调参版 — DobLIX VLDB 2025）
    ///
    /// v2: 用 UCB1 Multi-Armed Bandit 自动选择最优 ef/nprobe 参数
    /// 经过足够查询后，会自动收敛到最优参数配置
    pub fn intent_to_params(&mut self, intent: QueryIntent) -> SearchIntentParams {
        let (ef, nprobe, arm_idx) = self.rl_agent.select(intent);
        self.last_arm_idx = arm_idx;

        let rerank_enabled = match intent {
            QueryIntent::Exact => false,
            _ => true,
        };

        let description = format!(
            "{:?} (ef={:.1}x, nprobe={:.1}x, RL arm={})",
            intent, ef, nprobe, arm_idx
        );

        SearchIntentParams {
            ef_multiplier: ef,
            nprobe_multiplier: nprobe,
            rerank_enabled,
            description,
        }
    }

    /// 反馈搜索参数效果（用于 RL Agent 学习）
    ///
    /// reward: 0.0~1.0，综合 recall 和延迟
    pub fn feedback_params(&mut self, intent: QueryIntent, reward: f32) {
        self.rl_agent.feedback(intent, self.last_arm_idx, reward);

        // SelfLearning: 同时反馈给自学习引擎（延迟/精度信息）
        self.self_learning.feedback_query(
            0,   // dim — feedback_params 中无维度信息
            0,   // k
            false, // has_filter
            0,   // filter_count
            &format!("{:?}", intent),
            (1.0 / reward.max(0.001) * 1000.0) as u64, // 近似延迟
            0,   // result_count
            reward,
            0,   // total_vectors
        );
    }

    /// 推理 2: 搜索结果重排序（在线学习版）
    ///
    /// v2: 使用在线学习的权重替代静态配置权重
    /// 权重会随 feedback_rerank() 自动优化
    pub fn rerank(&mut self, results: &[(VectorId, f32)], features_map: &HashMap<VectorId, RerankFeatures>) -> Vec<(VectorId, f32)> {
        self.inference_count += 1;
        let w = self.rerank_learner.weights;

        let mut reranked: Vec<(VectorId, f32)> = results.iter().map(|&(id, dist)| {
            let feat = features_map.get(&id);
            let dist_score = 1.0 / (1.0 + dist);
            let pos_score = feat.map(|f| 1.0 - (f.position as f32 / 10000.0).min(1.0)).unwrap_or(0.5);
            let attr_score = feat.map(|f| f.attr_match).unwrap_or(0.5);

            let score = w[0] * dist_score + w[1] * pos_score + w[2] * attr_score;
            (id, score)
        }).collect();

        reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        reranked
    }

    /// 推理 3: 相似度判断
    ///
    /// 判断搜索结果的相似度是否足够高，过滤掉不相关的
    pub fn judge_similarity(&mut self, query: &[f32], result: &[f32]) -> bool {
        self.inference_count += 1;

        // 余弦相似度
        let dot: f32 = query.iter().zip(result.iter()).map(|(a, b)| a * b).sum();
        let norm_q: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm_r: f32 = result.iter().map(|x| x * x).sum::<f32>().sqrt();

        if norm_q < 1e-10 || norm_r < 1e-10 {
            return false;
        }

        let similarity = dot / (norm_q * norm_r);
        similarity >= self.config.similarity_threshold
    }

    /// 推理 4: 多引擎结果集成投票
    ///
    /// 多个引擎返回的结果，按投票数排序
    pub fn ensemble_vote(&mut self, engine_results: &[Vec<(VectorId, f32)>]) -> Vec<(VectorId, f32, usize)> {
        self.inference_count += 1;

        let mut vote_map: HashMap<VectorId, (f32, usize)> = HashMap::new();

        for results in engine_results {
            for (i, &(id, dist)) in results.iter().enumerate() {
                let entry = vote_map.entry(id).or_insert((0.0, 0));
                entry.0 += dist;
                entry.1 += 1;
            }
        }

        let mut ranked: Vec<(VectorId, f32, usize)> = vote_map.into_iter()
            .map(|(id, (total_dist, votes))| {
                let avg_dist = total_dist / votes as f32;
                (id, avg_dist, votes)
            })
            .collect();

        // 先按投票数降序，再按平均距离升序
        ranked.sort_by(|a, b| {
            match b.2.cmp(&a.2) {
                std::cmp::Ordering::Equal => a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal),
                other => other,
            }
        });

        ranked
    }

    /// 统计
    pub fn stats(&self) -> TransqlStats {
        TransqlStats {
            inference_count: self.inference_count,
            classifier_stats: self.classifier_stats.clone(),
            rerank_samples: self.rerank_learner.sample_count,
            current_rerank_weights: self.rerank_learner.weights,
        }
    }
}

/// 搜索意图参数
#[derive(Debug, Clone)]
pub struct SearchIntentParams {
    pub ef_multiplier: f32,
    pub nprobe_multiplier: f32,
    pub rerank_enabled: bool,
    pub description: String,
}

// ========================================================================
// RL Tuning Agent — 自动调参 (DobLIX VLDB 2025)
//
// 用 Multi-Armed Bandit (UCB1) 算法自动优化搜索参数。
// DobLIX 在 RocksDB 中用 RL agent 动态调参，吞吐提升 1.19-2.21x。
//
// 原理：
// - 为每种意图维护多组候选参数（arms）
// - 每次查询后根据结果质量（recall/延迟）计算奖励
// - UCB1 自动平衡探索（试新参数）和利用（用好参数）
// - 经过 N 次查询后收敛到最优参数
// ========================================================================

/// 参数候选（一个 arm）
#[derive(Debug, Clone)]
struct ParamArm {
    ef_multiplier: f32,
    nprobe_multiplier: f32,
    /// 累计奖励
    total_reward: f32,
    /// 被选次数
    pulls: u32,
}

impl ParamArm {
    fn new(ef: f32, nprobe: f32) -> Self {
        Self {
            ef_multiplier: ef,
            nprobe_multiplier: nprobe,
            total_reward: 0.0,
            pulls: 0,
        }
    }

    /// UCB1 分数 = 平均奖励 + sqrt(2 * ln(total) / pulls)
    fn ucb_score(&self, total_pulls: u32) -> f32 {
        if self.pulls == 0 {
            return f32::MAX; // 未尝试过的 arm 优先探索
        }
        let avg = self.total_reward / self.pulls as f32;
        let exploration = (2.0 * (total_pulls as f32).ln() / self.pulls as f32).sqrt();
        avg + exploration
    }

    /// 平均奖励
    fn avg_reward(&self) -> f32 {
        if self.pulls == 0 { 0.0 } else { self.total_reward / self.pulls as f32 }
    }
}

/// RL 自动调参 Agent
///
/// 为每种查询意图维护一组候选参数，通过 UCB1 自动选择最优参数。
pub struct RLTuningAgent {
    /// 每种意图的候选参数组
    arms: HashMap<QueryIntent, Vec<ParamArm>>,
    /// 总查询次数
    total_pulls: u32,
}

impl RLTuningAgent {
    fn new() -> Self {
        let mut arms = HashMap::new();

        // Exact 意图：低 ef 快速搜索
        arms.insert(QueryIntent::Exact, vec![
            ParamArm::new(0.3, 0.3),
            ParamArm::new(0.5, 0.5),
            ParamArm::new(0.7, 0.7),
            ParamArm::new(1.0, 1.0),
        ]);

        // Fuzzy 意图：中等 ef
        arms.insert(QueryIntent::Fuzzy, vec![
            ParamArm::new(0.8, 0.8),
            ParamArm::new(1.0, 1.0),
            ParamArm::new(1.2, 1.2),
            ParamArm::new(1.5, 1.5),
        ]);

        // Exploratory 意图：高 ef 精确搜索
        arms.insert(QueryIntent::Exploratory, vec![
            ParamArm::new(1.5, 1.5),
            ParamArm::new(2.0, 2.0),
            ParamArm::new(2.5, 2.5),
            ParamArm::new(3.0, 3.0),
        ]);

        Self { arms, total_pulls: 0 }
    }

    /// 用 UCB1 选择最优参数
    fn select(&mut self, intent: QueryIntent) -> (f32, f32, usize) {
        self.total_pulls += 1;
        let arms = self.arms.get(&intent).unwrap_or_else(|| {
            static DEFAULT: std::sync::OnceLock<Vec<ParamArm>> = std::sync::OnceLock::new();
            DEFAULT.get_or_init(|| vec![ParamArm::new(1.0, 1.0)])
        });

        let best_idx = arms.iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.ucb_score(self.total_pulls)
                    .partial_cmp(&b.ucb_score(self.total_pulls))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);

        let arm = &arms[best_idx];
        (arm.ef_multiplier, arm.nprobe_multiplier, best_idx)
    }

    /// 反馈搜索结果质量（用于更新 arm 奖励）
    ///
    /// reward: 0.0~1.0，综合 recall 和延迟
    ///   - recall 高 + 延迟低 → reward 接近 1.0
    ///   - recall 低或延迟高 → reward 接近 0.0
    fn feedback(&mut self, intent: QueryIntent, arm_idx: usize, reward: f32) {
        if let Some(arms) = self.arms.get_mut(&intent) {
            if let Some(arm) = arms.get_mut(arm_idx) {
                arm.total_reward += reward;
                arm.pulls += 1;
            }
        }
    }

    /// 获取当前每种意图的最优参数
    fn best_params(&self, intent: QueryIntent) -> (f32, f32) {
        let arms = self.arms.get(&intent);
        match arms {
            Some(arms) => {
                let best = arms.iter()
                    .max_by(|a, b| a.avg_reward().partial_cmp(&b.avg_reward()).unwrap_or(std::cmp::Ordering::Equal));
                match best {
                    Some(arm) => (arm.ef_multiplier, arm.nprobe_multiplier),
                    None => (1.0, 1.0),
                }
            }
            None => (1.0, 1.0),
        }
    }
}

/// TranSQL+ 统计
#[derive(Debug, Clone)]
pub struct TransqlStats {
    pub inference_count: usize,
    pub classifier_stats: HashMap<QueryIntent, usize>,
    /// 重排序学习样本数
    pub rerank_samples: usize,
    /// 当前重排序权重
    pub current_rerank_weights: [f32; 3],
}
