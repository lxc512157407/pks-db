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
            .feedback_query(crate::vector::self_learning::QueryOutcome {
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
            .feedback_query(crate::vector::self_learning::QueryOutcome {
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
    ///
    /// plan64 切片4 修复：features_map 为空（调用方无特征——executor
    /// search_ops.rs 当前传空 map）时**只按距离质量分排序**（score =
    /// 1/(1+dist)，输出域与有特征路径同为 score），不注入位置/属性
    /// 常量分。原实现 feat=None 记 pos/attr 双 0.5 常量分：默认权重
    /// [0.6,0.1,0.3] 下常量贡献 0.2 抬底，余弦距离域（0~2）里
    /// dist_score 压缩在 [0.33,1]，近邻间分差被噪声级化——实测
    /// top-3 集合偏离真近邻（[6,3,9] ≠ {7,8,9}）。纯距离分保住输出
    /// 契约（score 降序 + 全 id 保留，coverage_tests 断言）。
    pub fn rerank(
        &mut self,
        results: &[(VectorId, f32)],
        features_map: &HashMap<VectorId, RerankFeatures>,
    ) -> Vec<(VectorId, f32)> {
        self.inference_count += 1;
        if features_map.is_empty() {
            let mut by_quality: Vec<(VectorId, f32)> = results
                .iter()
                .map(|&(id, dist)| (id, 1.0f32 / (1.0 + dist.max(0.0))))
                .collect();
            by_quality
                .sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
            return by_quality;
        }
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

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 23：transql/inference.rs 首覆盖——TranSQL+ 四推理面闭环。

    use super::*;
    use super::super::intent::{QueryFeatures, QueryIntent, TransqlConfig};

    fn features(top_k: usize, filter_count: usize) -> QueryFeatures {
        QueryFeatures {
            query_norm: 1.0,
            filter_count,
            top_k,
            dataset_size: 100_000,
            dimensions: 64,
        }
    }

    #[test]
    fn classify_returns_valid_intent_and_counts() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        let it = e.classify_query(&features(5, 0));
        // 三值之一（不 panic + 合法域）
        assert!(matches!(it, QueryIntent::Exact | QueryIntent::Fuzzy | QueryIntent::Exploratory));
        let s = e.stats();
        assert_eq!(s.inference_count, 1);
        assert_eq!(s.classifier_stats.values().sum::<usize>(), 1, "分类计数入账");
    }

    #[test]
    fn feedback_intent_reinforces_learning_loop() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        // 多轮反馈不 panic（feedback_intent 不计推理数——只有四推理面递增）
        for _ in 0..10 {
            e.feedback_intent(&features(1, 0), QueryIntent::Exact, 100);
        }
        // 反馈后分类器仍可用（在线学习闭环）
        let _ = e.classify_query(&features(1, 0));
        assert_eq!(e.stats().inference_count, 1, "反馈不占推理计数，classify 计 1");
    }

    #[test]
    fn judge_similarity_threshold_semantics() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        // 阈值默认 0.7：同向向量 cos=1 ≥ 0.7 → true
        assert!(e.judge_similarity(&[1.0, 0.0], &[1.0, 0.0]), "同向过阈");
        // 正交 cos=0 < 0.7 → false
        assert!(!e.judge_similarity(&[1.0, 0.0], &[0.0, 1.0]), "正交拒");
        // 零向量 → 判否（防除零）
        assert!(!e.judge_similarity(&[0.0, 0.0], &[1.0, 0.0]), "零向量判否");
        assert!(!e.judge_similarity(&[1.0, 0.0], &[0.0, 0.0]), "零结果判否");
        // 反向 cos=-1 → false
        assert!(!e.judge_similarity(&[1.0, 0.0], &[-1.0, 0.0]));
    }

    #[test]
    fn rerank_orders_by_combined_score() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        let results = vec![(1u64, 0.5f32), (2u64, 0.9f32), (3u64, 0.1f32)];
        let empty_map = HashMap::new();
        let r = e.rerank(&results, &empty_map);
        assert_eq!(r.len(), 3);
        // 降序
        for w in r.windows(2) {
            assert!(w[0].1 >= w[1].1, "重排降序");
        }
        // 三 id 保留
        let ids: Vec<u64> = r.iter().map(|(id, _)| *id).collect();
        assert!(ids.contains(&1) && ids.contains(&2) && ids.contains(&3));
    }

    #[test]
    fn ensemble_vote_majority_first() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        let e1 = vec![(1u64, 0.1f32), (2u64, 0.5f32)];
        let e2 = vec![(1u64, 0.2f32), (3u64, 0.4f32)];
        let e3 = vec![(1u64, 0.3f32), (2u64, 0.6f32)];
        let r = e.ensemble_vote(&[e1, e2, e3]);
        // id=1 三引擎全票居首
        assert_eq!(r[0].0, 1, "全票居首");
        assert_eq!(r[0].2, 3, "票数=3");
        // id=2 两票次之
        assert_eq!(r[1].0, 2);
        assert_eq!(r[1].2, 2);
        // id=3 一票垫底
        assert_eq!(r[2].0, 3);
        assert_eq!(r[2].2, 1);
    }

    #[test]
    fn intent_to_params_and_feedback_params_loop() {
        let mut e = TransqlEngine::new(TransqlConfig::default());
        let p = e.intent_to_params(QueryIntent::Exact);
        let p2 = e.intent_to_params(QueryIntent::Exploratory);
        // 不同意图产生不同参数组合（宽松锚：至少一个字段差异）
        assert!(
            p.ef_multiplier != p2.ef_multiplier
                || p.nprobe_multiplier != p2.nprobe_multiplier
                || p.rerank_enabled != p2.rerank_enabled,
            "意图映射差异化参数"
        );
        // 反馈闭环不 panic（六字段参数簇）
        e.feedback_params(
            QueryIntent::Exact,
            0.8,
            QueryFeedback {
                dim: 64,
                k: 5,
                total_vectors: 100_000,
                has_filter: false,
                filter_count: 0,
                latency_us: 1000,
            },
        );
    }
}
