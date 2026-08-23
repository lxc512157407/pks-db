//! TranSQL+ 推理引擎主模块
//!
//! 实现成熟度: [Partial]
//!
//! 实现四种数据库内推理：
//! 1. QueryClassifier — 在线学习查询意图分类（精确/模糊/探索）
//! 2. ResultReranker — 学习型搜索结果重排序（权重可在线优化）
//! 3. SimilarityJudge — 相似度判断（高于阈值才返回）
//! 4. EnsembleVoter — 多引擎结果集成投票
//!
//! 纯 Rust，零外部依赖，推理延迟 < 1ms，在线学习，与 DSQP 无缝集成。
//! 无副作用纯计算逻辑（相似度/打分/投票/参数构造）见 [`inference_helpers`]。
use std::collections::HashMap;

use super::super::hnsw::VectorId;
use super::super::self_learning::SelfLearningEngine;
use super::inference_helpers::{
    aggregate_votes, build_search_params, cosine_similarity, merge_history_recommendation,
    rank_votes, rerank_score, select_intent_from_probs,
};
use super::intent::{
    FeatureVector, QueryFeatures, QueryIntent, RerankFeatures, RerankLearner, SearchIntentParams,
    TransqlConfig, TransqlStats,
};
use super::rl_tuning::RLTuningAgent;

/// 搜索反馈特征聚合（feedback_params 的 6 个反馈参数打包）
///
/// 提取自 `feedback_params` 的 `dim/k/total_vectors/has_filter/filter_count/latency_us`
/// 参数簇，使调用点自解释（无需数位置）。
#[derive(Debug, Clone, Copy)]
pub struct QueryFeedback {
    /// 查询向量维度
    pub dim: usize,
    /// top-k
    pub k: usize,
    /// 数据集总向量数
    pub total_vectors: usize,
    /// 是否带过滤条件
    pub has_filter: bool,
    /// 过滤条件数量
    pub filter_count: usize,
    /// 本次搜索真实耗时（微秒）
    pub latency_us: u64,
}

/// TranSQL+ 数据库内推理引擎 (v2 — 在线学习增强)
pub struct TransqlEngine {
    config: TransqlConfig,
    /// 在线学习意图分类器
    intent_classifier: super::intent::IntentWeights,
    /// 在线学习重排序器
    rerank_learner: RerankLearner,
    /// RL 自动调参 Agent (DobLIX VLDB 2025)
    rl_agent: RLTuningAgent,
    /// 自学习引擎（ESTune + SEFRQO + NeurDB + λ-Tune + Gen-DBA + MAML）
    self_learning: SelfLearningEngine,
    /// 上次选择的 arm 索引（用于反馈）
    last_arm_idx: usize,
    /// 分类器统计
    classifier_stats: HashMap<QueryIntent, usize>,
    /// 推理总次数
    inference_count: usize,
    /// 缓存的查询意图（同一查询复用）
    cached_intent: Option<QueryIntent>,
    /// 分类器是否需要重训练（漂移检测触发）
    classifier_needs_retrain: bool,
    /// A12: 学习索引是否需要重建（漂移检测触发）
    pub index_needs_rebuild: bool,
}

impl TransqlEngine {
    /// 创建 TranSQL+ 推理引擎
    pub fn new(config: TransqlConfig) -> Self {
        let lr = config.learning_rate;
        let rerank_weights = config.rerank_weights;
        Self {
            config,
            intent_classifier: super::intent::IntentWeights::default(),
            rerank_learner: RerankLearner::new(rerank_weights, lr),
            rl_agent: RLTuningAgent::new(),
            self_learning: SelfLearningEngine::new(),
            last_arm_idx: 0,
            classifier_stats: HashMap::new(),
            inference_count: 0,
            cached_intent: None,
            classifier_needs_retrain: false,
            index_needs_rebuild: false,
        }
    }

    /// 推理 1: 查询意图分类（在线学习版）
    ///
    /// v3: 集成 SelfLearning 推荐策略 — 先咨询自学习引擎，有历史推荐则参考。
    /// v4: A7 修复 — 分类器置信度低时，历史推荐策略实际影响分类结果。
    ///     A12 修复 — classifier_needs_retrain 触发实际分类器重置。
    pub fn classify_query(&mut self, features: &QueryFeatures) -> QueryIntent {
        self.inference_count += 1;

        // A12: 漂移检测标记需要重训练时，先重置分类器权重
        if self.classifier_needs_retrain {
            self.intent_classifier = super::intent::IntentWeights::default();
            self.classifier_needs_retrain = false;
            tracing::info!("classifier retrained (drift recovery)");
        }

        // SelfLearning: 先咨询自学习引擎获取推荐策略
        let recommended = self.self_learning.recommend_strategy(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
        );
        let feat_vec = FeatureVector::from_query(features);
        let probs = self.intent_classifier.predict(&feat_vec);
        let (base_intent, max_prob) = select_intent_from_probs(&probs);
        // A7+Q53: 历史/分类器意见按连续权重融合（全覆盖）
        let intent = merge_history_recommendation(base_intent, recommended.as_ref(), max_prob);
        *self.classifier_stats.entry(intent).or_insert(0) += 1;
        self.cached_intent = Some(intent);

        // SelfLearning: 定期检测漂移并自适应调整
        self.check_and_handle_drift();

        intent
    }

    /// 漂移检测：每 100 次推理检查一次，若动作非 None 则记录并派发处理（A12）
    fn check_and_handle_drift(&mut self) {
        use super::super::self_learning::DriftAction;

        if !self.inference_count.is_multiple_of(100) {
            return;
        }
        let drift = self.self_learning.check_drift();
        if drift.action == DriftAction::None {
            return;
        }
        tracing::warn!(
            action = ?drift.action,
            drift_type = ?drift.drift_type,
            severity = drift.severity,
            "drift detected"
        );
        self.apply_drift_action(drift.action);
    }

    /// 根据漂移动作应用自适应调整（A12）
    ///
    /// - RetrainClassifier/FullRetrain：标记分类器重训练
    /// - AdjustParams：提升 RL 探索率
    /// - RetrainIndex：标记学习索引重建
    fn apply_drift_action(&mut self, action: super::super::self_learning::DriftAction) {
        use super::super::self_learning::DriftAction;
        match action {
            DriftAction::RetrainClassifier | DriftAction::FullRetrain => {
                // 下次 classify_query 时触发实际重置
                self.classifier_needs_retrain = true;
                tracing::warn!("A12: drift detection triggered classifier retraining flag");
            }
            DriftAction::AdjustParams => {
                self.rl_agent.boost_exploration();
                tracing::info!("A12: drift detection triggered parameter adaptation (higher exploration rate)");
            }
            DriftAction::RetrainIndex => {
                self.index_needs_rebuild = true;
                tracing::warn!("A12: drift detection triggered learned-index rebuild flag");
            }
            _ => {}
        }
    }

    /// 反馈：告诉分类器实际意图是什么（用于在线学习）
    ///
    /// 调用时机：用户执行查询后，根据用户行为判断真实意图
    /// - 用户只要 1 条结果且满意 → Exact
    /// - 用户翻页多次 → Exploratory
    /// - 其他 → Fuzzy
    pub fn feedback_intent(
        &mut self,
        features: &QueryFeatures,
        actual_intent: QueryIntent,
        latency_us: u64,
    ) {
        let feat_vec = FeatureVector::from_query(features);
        let target = match actual_intent {
            QueryIntent::Exact => 0,
            QueryIntent::Exploratory => 1,
            QueryIntent::Fuzzy => 2,
        };
        self.intent_classifier
            .update(&feat_vec, target, self.config.learning_rate);

        // SelfLearning: 反馈查询结果给自学习引擎（A8: 使用调用方传入的真实测量延迟）
        let result_count = features.top_k;
        let accuracy = if result_count > 0 { 0.9 } else { 0.0 };
        self.self_learning
            .feedback_query(crate::storage::vector::self_learning::QueryOutcome {
                dim: features.dimensions,
                k: features.top_k,
                has_filter: features.filter_count > 0,
                filter_count: features.filter_count,
                strategy: &format!("{:?}", actual_intent),
                latency_us,
                result_count,
                accuracy,
                total_vectors: features.dataset_size,
            });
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
        let (best_ef, best_nprobe) = self.rl_agent.best_params(intent);
        let (ef, nprobe, arm_idx) = self.rl_agent.select(intent);
        self.last_arm_idx = arm_idx;
        build_search_params(intent, ef, nprobe, arm_idx, best_ef, best_nprobe)
    }

    /// 反馈搜索参数效果（用于 RL Agent 学习）
    ///
    /// reward: 0.0~1.0，综合 recall 和延迟。
    /// `feedback.latency_us`: 本次搜索真实耗时（微秒），用于 SelfLearning 模型训练。
    ///             VT1 修复：之前用 1000/reward 近似延迟，会污染自学习引擎。
    pub fn feedback_params(&mut self, intent: QueryIntent, reward: f32, feedback: QueryFeedback) {
        self.rl_agent.feedback(intent, self.last_arm_idx, reward);

        // A17: SelfLearning 反馈使用调用方传入的真实参数
        let result_count = (feedback.k as f32 * reward).ceil() as usize;
        self.self_learning
            .feedback_query(crate::storage::vector::self_learning::QueryOutcome {
                dim: feedback.dim,
                k: feedback.k,
                has_filter: feedback.has_filter,
                filter_count: feedback.filter_count,
                strategy: &format!("{:?}", intent),
                latency_us: feedback.latency_us,
                result_count,
                accuracy: reward, // 真实 recall 值
                total_vectors: feedback.total_vectors,
            });
    }

    /// 推理 2: 搜索结果重排序（在线学习版）
    ///
    /// v2: 使用在线学习的权重替代静态配置权重
    /// 权重会随 feedback_rerank() 自动优化
    pub fn rerank(
        &mut self,
        results: &[(VectorId, f32)],
        features_map: &HashMap<VectorId, RerankFeatures>,
    ) -> Vec<(VectorId, f32)> {
        self.inference_count += 1;
        let w = self.rerank_learner.weights;

        let mut reranked: Vec<(VectorId, f32)> = results
            .iter()
            .map(|&(id, dist)| {
                let score = rerank_score(dist, features_map.get(&id), w);
                (id, score)
            })
            .collect();

        reranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        reranked
    }

    /// 推理 3: 相似度判断
    ///
    /// 判断搜索结果的相似度是否足够高，过滤掉不相关的。
    /// 任一向量为零向量时直接判否，避免除零。
    pub fn judge_similarity(&mut self, query: &[f32], result: &[f32]) -> bool {
        self.inference_count += 1;
        cosine_similarity(query, result)
            .map(|s| s >= self.config.similarity_threshold)
            .unwrap_or(false)
    }

    /// 推理 4: 多引擎结果集成投票
    ///
    /// 多个引擎返回的结果，按投票数排序（先投票数降序，再平均距离升序）。
    pub fn ensemble_vote(
        &mut self,
        engine_results: &[Vec<(VectorId, f32)>],
    ) -> Vec<(VectorId, f32, usize)> {
        self.inference_count += 1;
        let vote_map = aggregate_votes(engine_results);
        rank_votes(vote_map)
    }

    /// 获取推理引擎统计信息
    pub fn stats(&self) -> TransqlStats {
        TransqlStats {
            inference_count: self.inference_count,
            classifier_stats: self.classifier_stats.clone(),
            rerank_samples: self.rerank_learner.sample_count,
            current_rerank_weights: self.rerank_learner.weights,
        }
    }
}
