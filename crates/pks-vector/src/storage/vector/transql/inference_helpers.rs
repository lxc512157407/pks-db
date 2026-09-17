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
use crate::vector::SearchIntentParams;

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

// ────────────────── 覆盖测试（纯函数全量）──────────────────

#[cfg(test)]
mod inference_helpers_tests {
    use super::*;

    // ── select_intent_from_probs ──

    /// 三意图各自最高
    #[test]
    fn select_intent_picks_argmax() {
        let (i, p) = select_intent_from_probs(&[0.9, 0.05, 0.05]);
        assert_eq!(i, QueryIntent::Exact);
        assert!((p - 0.9).abs() < 1e-6);

        let (i, _) = select_intent_from_probs(&[0.1, 0.8, 0.1]);
        assert_eq!(i, QueryIntent::Exploratory);

        let (i, _) = select_intent_from_probs(&[0.1, 0.05, 0.85]);
        assert_eq!(i, QueryIntent::Fuzzy);
    }

    /// 并列时 Exact > Exploratory > Fuzzy 优先级
    #[test]
    fn select_intent_tie_prefers_exact_then_exploratory() {
        // 全相等 → Exact
        let (i, _) = select_intent_from_probs(&[0.5, 0.5, 0.5]);
        assert_eq!(i, QueryIntent::Exact);
        // Exploratory == Fuzzy（Exact 低）→ Exploratory
        let (i, _) = select_intent_from_probs(&[0.1, 0.45, 0.45]);
        assert_eq!(i, QueryIntent::Exploratory);
    }

    // ── merge_history_recommendation ──

    fn strat(s: &str) -> Option<(String, u64)> {
        Some((s.to_string(), 100))
    }

    /// 无历史推荐 → 分类器意图原样
    #[test]
    fn merge_no_history_keeps_classifier() {
        let i = merge_history_recommendation(QueryIntent::Fuzzy, None, 0.3);
        assert_eq!(i, QueryIntent::Fuzzy);
    }

    /// 历史/分类器一致 → 原样
    #[test]
    fn merge_agreement_keeps_result() {
        let i = merge_history_recommendation(
            QueryIntent::Fuzzy,
            strat("search_leann").as_ref(),
            0.9,
        );
        assert_eq!(i, QueryIntent::Fuzzy);
    }

    /// 冲突 + 分类器高置信（≥0.7）→ 信任分类器
    #[test]
    fn merge_conflict_high_confidence_trusts_classifier() {
        // 历史 search→Exact，分类器 Fuzzy，置信 0.9
        let i = merge_history_recommendation(
            QueryIntent::Fuzzy,
            strat("search").as_ref(),
            0.9,
        );
        assert_eq!(i, QueryIntent::Fuzzy, "高置信分类器胜");
    }

    /// 冲突 + 分类器低置信（历史权重 >0.5）→ 历史覆盖
    #[test]
    fn merge_conflict_low_confidence_history_overrides() {
        // max_prob=0.1 → 历史权重 (0.7-0.1)/0.7 ≈ 0.857 > 0.5 → 历史主导
        let i = merge_history_recommendation(
            QueryIntent::Exact,
            strat("search_leann").as_ref(),
            0.1,
        );
        assert_eq!(i, QueryIntent::Fuzzy, "低置信分类器被历史覆盖");
    }

    /// 冲突 + 边界置信（权重恰 0.5 不大于 0.5）→ 分类器保留
    #[test]
    fn merge_conflict_boundary_weight_keeps_classifier() {
        // max_prob=0.35 → 权重 (0.7-0.35)/0.7 = 0.5，不 > 0.5 → 分类器
        let i = merge_history_recommendation(
            QueryIntent::Exact,
            strat("search").as_ref(),
            0.35,
        );
        assert_eq!(i, QueryIntent::Exact, "边界权重平局归分类器");
    }

    /// 未知策略名 → 不映射，分类器原样
    #[test]
    fn merge_unknown_strategy_keeps_classifier() {
        let i = merge_history_recommendation(
            QueryIntent::Exact,
            strat(" quantum_flux ").as_ref(),
            0.1,
        );
        assert_eq!(i, QueryIntent::Exact);
    }

    // ── cosine_similarity ──

    /// 正交 0 / 同向 1 / 反向 -1
    #[test]
    fn cosine_anchors() {
        let a = [1.0f32, 0.0];
        let b = [0.0f32, 1.0];
        assert!((cosine_similarity(&a, &b).unwrap()).abs() < 1e-6, "正交=0");
        assert!((cosine_similarity(&a, &a).unwrap() - 1.0).abs() < 1e-6, "同向=1");
        let neg = [-1.0f32, 0.0];
        assert!((cosine_similarity(&a, &neg).unwrap() + 1.0).abs() < 1e-6, "反向=-1");
    }

    /// 零向量 → None（除零保护）
    #[test]
    fn cosine_zero_vector_none() {
        assert!(cosine_similarity(&[0.0; 4], &[1.0, 2.0, 3.0, 4.0]).is_none());
        assert!(cosine_similarity(&[1.0, 2.0], &[0.0, 0.0]).is_none());
    }

    // ── rerank_score ──

    /// 无特征：位置/属性取中性 0.5
    #[test]
    fn rerank_without_features_neutral() {
        // dist=1 → dist_score=0.5；pos=0.5, attr=0.5；等权 [1/3,1/3,1/3] → 0.5
        let s = rerank_score(1.0, None, [1.0 / 3.0; 3]);
        assert!((s - 0.5).abs() < 1e-6, "全中性等权应 0.5，实际 {s}");
    }

    /// 有特征：dist=0 → dist_score=1；position 归一化截断 min(1.0)
    #[test]
    fn rerank_with_features_weighted_sum() {
        let feat = RerankFeatures { distance: 0.0, position: 999_999, attr_match: 1.0 };
        // pos_score = 1 - min(999999/10000, 1) = 0
        let s = rerank_score(0.0, Some(&feat), [0.5, 0.25, 0.25]);
        // 0.5*1 + 0.25*0 + 0.25*1 = 0.75
        assert!((s - 0.75).abs() < 1e-6, "加权和非对称权重，实际 {s}");
    }

    // ── aggregate_votes + rank_votes ──

    /// 投票累加：同 id 跨引擎票数与距离累加
    #[test]
    fn aggregate_votes_accumulates() {
        let results = vec![
            vec![(1u64, 0.5f32), (2, 1.0)],
            vec![(1u64, 1.5)],
        ];
        let m = aggregate_votes(&results);
        assert_eq!(m.get(&1), Some(&(2.0, 2)), "id1 两票距离累加");
        assert_eq!(m.get(&2), Some(&(1.0, 1)));
        assert!(aggregate_votes(&[]).is_empty(), "空输入空映射");
    }

    /// 排序：票数优先降序，同票平均距离升序
    #[test]
    fn rank_votes_votes_first_then_distance() {
        let mut m = HashMap::new();
        m.insert(1u64, (2.0f32, 2)); // avg 1.0, 2 票
        m.insert(2u64, (3.0f32, 2)); // avg 3.0, 2 票
        m.insert(3u64, (0.1f32, 1)); // avg 0.1, 1 票
        let ranked = rank_votes(m);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].0, 1, "同票距小者先");
        assert_eq!(ranked[1].0, 2);
        assert_eq!(ranked[2].0, 3, "票少者垫底（即使距离更小）");
    }

    // ── build_search_params ──

    /// Exact 意图不启用重排序；其余启用；description 携带诊断字段
    #[test]
    fn build_search_params_rerank_policy_and_description() {
        let p = build_search_params(QueryIntent::Exact, 1.5, 2.0, 3, 4.0, 5.0);
        assert!(!p.rerank_enabled, "Exact 不重排");

        let p = build_search_params(QueryIntent::Fuzzy, 1.5, 2.0, 3, 4.0, 5.0);
        assert!(p.rerank_enabled, "Fuzzy 重排");
        let d = &p.description;
        assert!(d.contains("ef=1.5x"), "description 含 ef：{d}");
        assert!(d.contains("nprobe=2.0x"), "含 nprobe");
        assert!(d.contains("RL arm=3"), "含 arm");
        assert!(d.contains("best_ef=4.0x"), "含 best_ef");
        assert_eq!(p.ef_multiplier, 1.5);
        assert_eq!(p.nprobe_multiplier, 2.0);
    }
}
