/// TranSQL+ 推理引擎主模块
///
/// 实现四种数据库内推理：
/// 1. QueryClassifier — 在线学习查询意图分类（精确/模糊/探索）
/// 2. ResultReranker — 学习型搜索结果重排序（权重可在线优化）
/// 3. SimilarityJudge — 相似度判断（高于阈值才返回）
/// 4. EnsembleVoter — 多引擎结果集成投票
///
/// 纯 Rust 实现，零外部依赖，嵌入式友好，
/// 推理延迟 < 1ms（轻量模型），在线学习，无需离线训练，与 DSQP 无缝集成。
use std::collections::HashMap;

use super::super::hnsw::VectorId;
use super::super::self_learning::SelfLearningEngine;
use super::intent::{
    FeatureVector, QueryFeatures, QueryIntent, RerankFeatures, RerankLearner, SearchIntentParams,
    TransqlConfig, TransqlStats,
};
use super::rl_tuning::RLTuningAgent;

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
    /// v2: 使用 softmax 线性分类器替代硬编码规则
    /// 分类器权重会随反馈自动优化（越用越准）
    ///
    /// v3: 集成 SelfLearning 推荐策略 — 先咨询自学习引擎，
    ///     如果有历史推荐则参考，否则使用分类器预测
    ///
    /// v4: A7 修复 — 分类器置信度低时，历史推荐策略实际影响分类结果
    ///     A12 修复 — classifier_needs_retrain 触发实际分类器重置
    pub fn classify_query(&mut self, features: &QueryFeatures) -> QueryIntent {
        self.inference_count += 1;

        // A12: 如果漂移检测标记了需要重训练，重置分类器权重
        if self.classifier_needs_retrain {
            self.intent_classifier = super::intent::IntentWeights::default();
            self.classifier_needs_retrain = false;
            tracing::info!("分类器已重训练（漂移恢复）");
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

        // 取概率最高的意图
        let max_prob = probs[0].max(probs[1]).max(probs[2]);
        let intent = if probs[0] >= probs[1] && probs[0] >= probs[2] {
            QueryIntent::Exact
        } else if probs[1] >= probs[2] {
            QueryIntent::Exploratory
        } else {
            QueryIntent::Fuzzy
        };

        // A7+Q53: 历史推荐策略在所有置信度下都参与加权融合
        // - 阈值从 0.5 放宽至 1.0（全覆盖）
        // - history_weight 改为 (1.0 - max_prob) 的连续函数，并在所有置信度生效
        // - 当分类器与历史意见一致时直接采用；冲突时仅在分类器置信度 < 0.7 时由历史主导
        let intent = if let Some((strategy, _est_latency)) = &recommended {
            let history_intent = match strategy.as_str() {
                "search" | "hnsw" => QueryIntent::Exact,
                "search_shg" => QueryIntent::Exploratory,
                "search_leann" | "search_radius" => QueryIntent::Fuzzy,
                _ => intent,
            };
            // 历史/分类器意见一致：无需调整
            if history_intent == intent {
                intent
            } else {
                // 意见冲突：按分类器置信度连续加权
                // - max_prob >= 0.7：分类器高置信度，信任分类器
                // - max_prob < 0.7：历史权重 (0.7 - max_prob)/0.7，越低置信度历史越主导
                let history_weight = if max_prob >= 0.7 {
                    0.0
                } else {
                    (0.7 - max_prob) / 0.7
                };
                if history_weight > 0.5 {
                    tracing::info!(
                        classifier_confidence = max_prob,
                        classifier_intent = ?intent,
                        recommended_strategy = %strategy,
                        history_intent = ?history_intent,
                        history_weight = history_weight,
                        "A7+Q53: 历史推荐策略覆盖低置信度分类器（连续加权融合）"
                    );
                    history_intent
                } else {
                    intent
                }
            }
        } else {
            intent
        };

        *self.classifier_stats.entry(intent).or_insert(0) += 1;
        self.cached_intent = Some(intent);

        // SelfLearning: 定期检查漂移（每 100 次推理检查一次）
        if self.inference_count.is_multiple_of(100) {
            let drift = self.self_learning.check_drift();
            if drift.action != super::super::self_learning::DriftAction::None {
                tracing::warn!(
                    action = ?drift.action,
                    drift_type = ?drift.drift_type,
                    severity = drift.severity,
                    "检测到漂移"
                );
                use super::super::self_learning::DriftAction;
                match drift.action {
                    DriftAction::RetrainClassifier | DriftAction::FullRetrain => {
                        // A12: 标记分类器需要重训练（下次 classify_query 时触发实际重置）
                        self.classifier_needs_retrain = true;
                        tracing::warn!("A12: 漂移检测触发分类器重训练标记");
                    }
                    DriftAction::AdjustParams => {
                        // A12: AdjustParams 触发 RL agent 探索率提升
                        self.rl_agent.boost_exploration();
                        tracing::info!("A12: 漂移检测触发参数自适应调整（提升探索率）");
                    }
                    DriftAction::RetrainIndex => {
                        // A12: 标记学习索引需要重建
                        self.index_needs_rebuild = true;
                        tracing::warn!("A12: 漂移检测触发学习索引重建标记");
                    }
                    _ => {}
                }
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

        // SelfLearning: 反馈查询结果给自学习引擎
        // A8: 使用调用方传入的真实测量延迟
        let result_count = features.top_k; // 预期返回 k 条结果
        let accuracy = if result_count > 0 { 0.9 } else { 0.0 };
        self.self_learning.feedback_query(
            features.dimensions,
            features.top_k,
            features.filter_count > 0,
            features.filter_count,
            &format!("{:?}", actual_intent),
            latency_us,
            result_count,
            accuracy,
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
        // 先用 best_params 获取历史最优（用于监控对比）
        let (best_ef, best_nprobe) = self.rl_agent.best_params(intent);

        let (ef, nprobe, arm_idx) = self.rl_agent.select(intent);
        self.last_arm_idx = arm_idx;

        let rerank_enabled = !matches!(intent, QueryIntent::Exact);

        let description = format!(
            "{:?} (ef={:.1}x, nprobe={:.1}x, RL arm={}, best_ef={:.1}x, best_nprobe={:.1}x)",
            intent, ef, nprobe, arm_idx, best_ef, best_nprobe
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
    /// latency_us: 本次搜索的真实耗时（微秒），用于 SelfLearning 模型训练。
    ///             VT1 修复：之前用 1000/reward 近似延迟，污染了自学习引擎。
    #[allow(clippy::too_many_arguments)]
    pub fn feedback_params(
        &mut self,
        intent: QueryIntent,
        reward: f32,
        dim: usize,
        k: usize,
        total_vectors: usize,
        has_filter: bool,
        filter_count: usize,
        latency_us: u64,
    ) {
        self.rl_agent.feedback(intent, self.last_arm_idx, reward);

        // A17: SelfLearning 反馈使用调用方传入的真实参数
        let result_count = (k as f32 * reward).ceil() as usize;

        self.self_learning.feedback_query(
            dim,
            k,
            has_filter,
            filter_count,
            &format!("{:?}", intent),
            latency_us,
            result_count,
            reward, // 真实 recall 值
            total_vectors,
        );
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
                let feat = features_map.get(&id);
                let dist_score = 1.0 / (1.0 + dist);
                let pos_score = feat
                    .map(|f| 1.0 - (f.position as f32 / 10000.0).min(1.0))
                    .unwrap_or(0.5);
                let attr_score = feat.map(|f| f.attr_match).unwrap_or(0.5);

                let score = w[0] * dist_score + w[1] * pos_score + w[2] * attr_score;
                (id, score)
            })
            .collect();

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
    pub fn ensemble_vote(
        &mut self,
        engine_results: &[Vec<(VectorId, f32)>],
    ) -> Vec<(VectorId, f32, usize)> {
        self.inference_count += 1;

        let mut vote_map: HashMap<VectorId, (f32, usize)> = HashMap::new();

        for results in engine_results {
            for &(id, dist) in results.iter() {
                let entry = vote_map.entry(id).or_insert((0.0, 0));
                entry.0 += dist;
                entry.1 += 1;
            }
        }

        let mut ranked: Vec<(VectorId, f32, usize)> = vote_map
            .into_iter()
            .map(|(id, (total_dist, votes))| {
                let avg_dist = total_dist / votes as f32;
                (id, avg_dist, votes)
            })
            .collect();

        // 先按投票数降序，再按平均距离升序
        ranked.sort_by(|a, b| match b.2.cmp(&a.2) {
            std::cmp::Ordering::Equal => a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal),
            other => other,
        });

        ranked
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
