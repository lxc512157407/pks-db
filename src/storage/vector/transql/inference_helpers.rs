//! TranSQL+ 推理引擎辅助函数
//!
//! 纯函数集合，从 [`super::inference`] 拆分而来，便于独立测试与复用。
//! 这些函数不依赖 `TransqlEngine` 状态，仅做无副作用的计算：
//! - 意图选择与历史融合（A7+Q53 连续加权）
//! - 余弦相似度、重排序打分
//! - 多引擎投票聚合与排序

use std::collections::HashMap;

use super::super::hnsw::VectorId;
use super::intent::{QueryIntent, RerankFeatures};
use crate::storage::vector::SearchIntentParams;

/// 从分类器概率分布中选出概率最高的意图
///
/// probs 固定为 3 维：[Exact, Exploratory, Fuzzy]
/// 返回 (意图, 最大概率)，并列时按 Exact > Exploratory > Fuzzy 的优先级取舍。
pub(super) fn select_intent_from_probs(probs: &[f32; 3]) -> (QueryIntent, f32) {
    let max_prob = probs[0].max(probs[1]).max(probs[2]);
    let intent = if probs[0] >= probs[1] && probs[0] >= probs[2] {
        QueryIntent::Exact
    } else if probs[1] >= probs[2] {
        QueryIntent::Exploratory
    } else {
        QueryIntent::Fuzzy
    };
    (intent, max_prob)
}

/// 将历史推荐策略与分类器意图融合（A7+Q53 连续加权）
///
/// - `recommended` 为 `recommend_strategy` 的返回值引用，形如 `(strategy, est_latency)`
/// - 意见一致：直接采用分类器意图
/// - 意见冲突：分类器置信度 ≥0.7 时信任分类器；否则按 (0.7-max_prob)/0.7 加权，
///   权重 >0.5 时由历史主导（覆盖低置信度分类器）
pub(super) fn merge_history_recommendation(
    intent: QueryIntent,
    recommended: Option<&(String, u64)>,
    max_prob: f32,
) -> QueryIntent {
    let Some((strategy, _est_latency)) = recommended else {
        return intent;
    };
    let history_intent = match strategy.as_str() {
        "search" | "hnsw" => QueryIntent::Exact,
        "search_shg" => QueryIntent::Exploratory,
        "search_leann" | "search_radius" => QueryIntent::Fuzzy,
        _ => return intent,
    };
    // 历史/分类器意见一致：无需调整
    if history_intent == intent {
        return intent;
    }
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
            "A7+Q53: historical recommendation policy overrides low-confidence classifier (continuously weighted fusion)"
        );
        history_intent
    } else {
        intent
    }
}

/// 计算两个向量的余弦相似度
///
/// 任一为零向量（范数 < 1e-10）时返回 `None`，避免除零。
pub(super) fn cosine_similarity(a: &[f32], b: &[f32]) -> Option<f32> {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a < 1e-10 || norm_b < 1e-10 {
        return None;
    }
    Some(dot / (norm_a * norm_b))
}

/// 计算单条结果的重排序得分（距离 + 位置 + 属性匹配的加权和）
///
/// - `dist`：原始距离，转换为 dist_score = 1/(1+dist)
/// - `feat`：重排序特征；缺失时位置/属性分数取中性值 0.5
/// - `weights`：[距离权重, 位置权重, 属性权重]
pub(super) fn rerank_score(dist: f32, feat: Option<&RerankFeatures>, weights: [f32; 3]) -> f32 {
    let dist_score = 1.0 / (1.0 + dist);
    let pos_score = feat
        .map(|f| 1.0 - (f.position as f32 / 10000.0).min(1.0))
        .unwrap_or(0.5);
    let attr_score = feat.map(|f| f.attr_match).unwrap_or(0.5);
    weights[0] * dist_score + weights[1] * pos_score + weights[2] * attr_score
}

/// 聚合多引擎结果为投票映射 `{id: (距离累加, 投票数)}`
///
/// 每个引擎的结果列表中，每出现一次 id 即记一票，距离累加。
pub(super) fn aggregate_votes(
    engine_results: &[Vec<(VectorId, f32)>],
) -> HashMap<VectorId, (f32, usize)> {
    let mut vote_map: HashMap<VectorId, (f32, usize)> = HashMap::new();
    for results in engine_results {
        for &(id, dist) in results.iter() {
            let entry = vote_map.entry(id).or_insert((0.0, 0));
            entry.0 += dist;
            entry.1 += 1;
        }
    }
    vote_map
}

/// 将投票映射排序为 `(id, 平均距离, 投票数)`
///
/// 排序规则：先按投票数降序，投票数相同时按平均距离升序。
pub(super) fn rank_votes(vote_map: HashMap<VectorId, (f32, usize)>) -> Vec<(VectorId, f32, usize)> {
    let mut ranked: Vec<(VectorId, f32, usize)> = vote_map
        .into_iter()
        .map(|(id, (total_dist, votes))| {
            let avg_dist = total_dist / votes as f32;
            (id, avg_dist, votes)
        })
        .collect();
    ranked.sort_by(|a, b| match b.2.cmp(&a.2) {
        std::cmp::Ordering::Equal => a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal),
        other => other,
    });
    ranked
}

/// 构造搜索意图参数（RL 自动调参结果 → SearchIntentParams）
///
/// - Exact 意图不启用重排序；其余意图启用
/// - description 同时记录当前 arm 与历史最优 arm，便于监控对比
pub(super) fn build_search_params(
    intent: QueryIntent,
    ef: f32,
    nprobe: f32,
    arm_idx: usize,
    best_ef: f32,
    best_nprobe: f32,
) -> SearchIntentParams {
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
