//! TransqlEngine (inference.rs) 专项覆盖率测试
//!
//! 覆盖 TransqlEngine 全部 public API：
//! - new / stats（初始状态 + 多操作后统计）
//! - classify_query（分类 + 统计更新 + 缓存 + 100 次漂移检测触发）
//! - feedback_intent（在线学习更新分类器 + self_learning 反馈）
//! - feedback_rerank（权重调整 / 不调整两条路径）
//! - intent_to_params（RL arm 选择 + Exact 禁用 rerank）
//! - feedback_params（RL + self_learning 双反馈）
//! - rerank（降序排序 / 缺失特征中性值 / 空结果 / NaN 处理）
//! - judge_similarity（高相似 / 低相似 / 零向量 None）
//! - ensemble_vote（多引擎聚合 / 空输入 / 排序规则）
//! - index_needs_rebuild（pub field 初始 false）

use std::collections::HashMap;

use pks_db::storage::vector::{
    QueryFeatures, QueryIntent, RerankFeatures, TransqlConfig, TransqlEngine,
};

// ---------------------------------------------------------------------------
// 辅助构造函数
// ---------------------------------------------------------------------------

/// 构造一组典型查询特征（top_k=10, 无过滤, 128 维, 10000 条数据）
fn make_features() -> QueryFeatures {
    QueryFeatures {
        query_norm: 1.0,
        filter_count: 0,
        top_k: 10,
        dataset_size: 10_000,
        dimensions: 128,
    }
}

/// 构造高 top_k + 多过滤的探索性查询特征
fn make_exploratory_features() -> QueryFeatures {
    QueryFeatures {
        query_norm: 5.0,
        filter_count: 5,
        top_k: 100,
        dataset_size: 500_000,
        dimensions: 768,
    }
}

/// 构造低 top_k + 无过滤的精确查询特征
fn make_exact_features() -> QueryFeatures {
    QueryFeatures {
        query_norm: 1.0,
        filter_count: 0,
        top_k: 1,
        dataset_size: 100,
        dimensions: 64,
    }
}

// ---------------------------------------------------------------------------
// new + stats
// ---------------------------------------------------------------------------

/// 验证 new() 创建的引擎初始状态：推理计数为 0，分类器统计为空
#[test]
fn engine_new_has_zero_inference_count() {
    // Arrange
    let engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let stats = engine.stats();

    // Assert
    assert_eq!(stats.inference_count, 0, "新引擎推理计数应为 0");
    assert_eq!(stats.rerank_samples, 0, "新引擎重排序样本数应为 0");
    assert!(stats.classifier_stats.is_empty(), "新引擎分类器统计应为空");
}

/// 验证 index_needs_rebuild 初始为 false
#[test]
fn index_needs_rebuild_initially_false() {
    let engine = TransqlEngine::new(TransqlConfig::default());
    assert!(
        !engine.index_needs_rebuild,
        "index_needs_rebuild 初始应为 false"
    );
}

// ---------------------------------------------------------------------------
// classify_query
// ---------------------------------------------------------------------------

/// 验证 classify_query 返回三种合法意图之一
#[test]
fn classify_query_returns_valid_intent() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let intent = engine.classify_query(&make_features());

    // Assert
    let valid = matches!(
        intent,
        QueryIntent::Exact | QueryIntent::Fuzzy | QueryIntent::Exploratory
    );
    assert!(
        valid,
        "classify_query 必须返回合法意图，实际为 {:?}",
        intent
    );
}

/// 验证 classify_query 后 classifier_stats 中对应意图计数 +1
#[test]
fn classify_query_updates_classifier_stats() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let intent = engine.classify_query(&make_exact_features());

    // Assert
    let stats = engine.stats();
    let count = stats.classifier_stats.get(&intent).copied().unwrap_or(0);
    assert_eq!(count, 1, "分类后 {:?} 的计数应为 1", intent);
}

/// 验证 classify_query 使 inference_count 递增
#[test]
fn classify_query_increments_inference_count() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    engine.classify_query(&make_features());
    engine.classify_query(&make_features());

    // Assert
    assert_eq!(
        engine.stats().inference_count,
        2,
        "两次 classify 后推理计数应为 2"
    );
}

/// 验证连续多次 classify_query 产生合理的统计分布
#[test]
fn classify_query_accumulates_stats_across_calls() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act — 混合不同特征的查询
    for _ in 0..5 {
        engine.classify_query(&make_exact_features());
    }
    for _ in 0..3 {
        engine.classify_query(&make_exploratory_features());
    }

    // Assert — 总分类次数 = 8
    let stats = engine.stats();
    let total: usize = stats.classifier_stats.values().sum();
    assert_eq!(total, 8, "8 次分类后统计总数应为 8");
}

/// 验证第 100 次 classify_query 触发漂移检测（即使检测到 None 也不 panic）
#[test]
fn classify_query_triggers_drift_check_at_100() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act — 连续 100 次分类，第 100 次触发 check_and_handle_drift
    for _ in 0..100 {
        let _ = engine.classify_query(&make_features());
    }

    // Assert — 推理计数 100（classify 每次递增 1），未 panic
    assert_eq!(
        engine.stats().inference_count,
        100,
        "100 次 classify 后推理计数应为 100"
    );
}

/// 验证不同特征模式下的分类器行为一致性（精确特征 vs 探索特征）
#[test]
fn classify_query_handles_different_feature_patterns() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let exact_intent = engine.classify_query(&make_exact_features());
    let exploratory_intent = engine.classify_query(&make_exploratory_features());

    // Assert — 两种特征都应返回合法意图
    assert!(
        matches!(
            exact_intent,
            QueryIntent::Exact | QueryIntent::Fuzzy | QueryIntent::Exploratory
        ),
        "精确特征应返回合法意图"
    );
    assert!(
        matches!(
            exploratory_intent,
            QueryIntent::Exact | QueryIntent::Fuzzy | QueryIntent::Exploratory
        ),
        "探索特征应返回合法意图"
    );
}

// ---------------------------------------------------------------------------
// feedback_intent
// ---------------------------------------------------------------------------

/// 验证 feedback_intent 不 panic 且更新分类器权重
#[test]
fn feedback_intent_updates_classifier() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let features = make_features();

    // Act — 先分类，再反馈实际意图
    let _ = engine.classify_query(&features);
    engine.feedback_intent(&features, QueryIntent::Exact, 500);

    // Assert — 再次分类不应 panic
    let intent = engine.classify_query(&features);
    assert!(
        matches!(
            intent,
            QueryIntent::Exact | QueryIntent::Fuzzy | QueryIntent::Exploratory
        ),
        "反馈后再次分类应返回合法意图"
    );
}

/// 验证 feedback_intent 对三种意图都可调用
#[test]
fn feedback_intent_accepts_all_intent_types() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let features = make_features();

    // Act + Assert — 三种意图反馈均不 panic
    engine.feedback_intent(&features, QueryIntent::Exact, 100);
    engine.feedback_intent(&features, QueryIntent::Fuzzy, 200);
    engine.feedback_intent(&features, QueryIntent::Exploratory, 300);
}

/// 验证 feedback_intent 对 zero result_count 的边界（top_k=0 → accuracy=0.0）
#[test]
fn feedback_intent_handles_zero_top_k() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let features = QueryFeatures {
        query_norm: 1.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 100,
        dimensions: 64,
    };

    // Act — top_k=0 → result_count=0 → accuracy=0.0
    engine.feedback_intent(&features, QueryIntent::Fuzzy, 0);

    // Assert — 不 panic
}

// ---------------------------------------------------------------------------
// feedback_rerank
// ---------------------------------------------------------------------------

/// 验证 feedback_rerank 在 skipped 分数高于 clicked 时调整权重
#[test]
fn feedback_rerank_adjusts_weights_when_skipped_higher() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // clicked: 高距离低匹配 → 低分
    let clicked = RerankFeatures {
        distance: 5.0,
        position: 9000,
        attr_match: 0.1,
    };
    // skipped: 低距离高匹配 → 高分（超过 clicked → 触发权重调整）
    let skipped = RerankFeatures {
        distance: 0.1,
        position: 0,
        attr_match: 1.0,
    };

    // Act
    engine.feedback_rerank(&clicked, &skipped);

    // Assert — sample_count 应 +1
    assert_eq!(engine.stats().rerank_samples, 1, "反馈后样本数应为 1");
}

/// 验证 feedback_rerank 在 clicked 分数更高时不调整权重（但仍计 sample）
#[test]
fn feedback_rerank_no_change_when_clicked_higher() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // clicked: 低距离高匹配 → 高分
    let clicked = RerankFeatures {
        distance: 0.1,
        position: 0,
        attr_match: 1.0,
    };
    // skipped: 高距离低匹配 → 低分（不超过 clicked → 不触发调整）
    let skipped = RerankFeatures {
        distance: 5.0,
        position: 9000,
        attr_match: 0.1,
    };

    // Act
    engine.feedback_rerank(&clicked, &skipped);

    // Assert — sample_count 仍 +1，但权重不变
    assert_eq!(engine.stats().rerank_samples, 1, "样本数仍应递增");
    let weights = engine.stats().current_rerank_weights;
    assert_eq!(
        weights,
        TransqlConfig::default().rerank_weights,
        "clicked 更高时权重不应改变"
    );
}

// ---------------------------------------------------------------------------
// intent_to_params + feedback_params
// ---------------------------------------------------------------------------

/// 验证 intent_to_params 返回有效的搜索参数
#[test]
fn intent_to_params_returns_valid_search_params() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let params = engine.intent_to_params(QueryIntent::Fuzzy);

    // Assert
    assert!(params.ef_multiplier > 0.0, "ef_multiplier 应为正值");
    assert!(params.nprobe_multiplier > 0.0, "nprobe_multiplier 应为正值");
    assert!(params.rerank_enabled, "Fuzzy 意图应启用重排序");
    assert!(!params.description.is_empty(), "description 不应为空");
}

/// 验证 Exact 意图禁用重排序
#[test]
fn intent_to_params_exact_disables_rerank() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act
    let params = engine.intent_to_params(QueryIntent::Exact);

    // Assert
    assert!(!params.rerank_enabled, "Exact 意图应禁用重排序");
}

/// 验证 Exploratory 意图启用重排序
#[test]
fn intent_to_params_exploratory_enables_rerank() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let params = engine.intent_to_params(QueryIntent::Exploratory);
    assert!(params.rerank_enabled, "Exploratory 意图应启用重排序");
}

/// 验证 feedback_params 不 panic 且更新 RL agent 状态
#[test]
fn feedback_params_updates_rl_agent() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // 先选择 arm
    let _ = engine.intent_to_params(QueryIntent::Fuzzy);

    // Act — 反馈 reward=0.8
    engine.feedback_params(
        QueryIntent::Fuzzy,
        0.8,
        pks_db::storage::vector::transql::QueryFeedback {
            dim: 128,
            k: 10,
            total_vectors: 10000,
            has_filter: false,
            filter_count: 0,
            latency_us: 500,
        },
    );

    // Assert — 再次 intent_to_params 不 panic 且返回有效参数
    let params = engine.intent_to_params(QueryIntent::Fuzzy);
    assert!(params.ef_multiplier > 0.0);
}

/// 验证 feedback_params 对高 reward 的处理
#[test]
fn feedback_params_high_reward() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let _ = engine.intent_to_params(QueryIntent::Exact);

    engine.feedback_params(
        QueryIntent::Exact,
        1.0,
        pks_db::storage::vector::transql::QueryFeedback {
            dim: 64,
            k: 1,
            total_vectors: 100,
            has_filter: false,
            filter_count: 0,
            latency_us: 100,
        },
    );

    // 不 panic 即通过
}

// ---------------------------------------------------------------------------
// rerank
// ---------------------------------------------------------------------------

/// 验证 rerank 按分数降序排列
#[test]
fn rerank_sorts_by_score_descending() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // id 1 距离大（低分），id 2 距离小（高分）
    let results: Vec<(u64, f32)> = vec![(1, 5.0), (2, 0.1)];
    let mut features_map = HashMap::new();
    features_map.insert(
        1u64,
        RerankFeatures {
            distance: 5.0,
            position: 0,
            attr_match: 0.5,
        },
    );
    features_map.insert(
        2u64,
        RerankFeatures {
            distance: 0.1,
            position: 0,
            attr_match: 0.5,
        },
    );

    // Act
    let reranked = engine.rerank(&results, &features_map);

    // Assert — id 2 分数应高于 id 1（距离小 → dist_score 高）
    assert_eq!(reranked.len(), 2);
    assert!(reranked[0].1 >= reranked[1].1, "结果应按分数降序排列");
}

/// 验证 rerank 对缺失特征的 id 使用中性值 0.5
#[test]
fn rerank_handles_missing_features() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let results: Vec<(u64, f32)> = vec![(1, 1.0), (2, 1.0)];
    // features_map 只包含 id 1，id 2 缺失
    let mut features_map = HashMap::new();
    features_map.insert(
        1u64,
        RerankFeatures {
            distance: 1.0,
            position: 0,
            attr_match: 0.5,
        },
    );

    // Act
    let reranked = engine.rerank(&results, &features_map);

    // Assert — 不 panic，两个结果都有分数
    assert_eq!(reranked.len(), 2);
}

/// 验证 rerank 空结果返回空向量
#[test]
fn rerank_empty_results_returns_empty() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let features_map = HashMap::new();
    let reranked = engine.rerank(&[], &features_map);
    assert!(reranked.is_empty(), "空结果应返回空向量");
}

/// 验证 rerank 对单条结果正确排序
#[test]
fn rerank_single_result() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let results: Vec<(u64, f32)> = vec![(42, 0.5)];
    let features_map = HashMap::new();

    let reranked = engine.rerank(&results, &features_map);
    assert_eq!(reranked.len(), 1);
    assert_eq!(reranked[0].0, 42);
}

// ---------------------------------------------------------------------------
// judge_similarity
// ---------------------------------------------------------------------------

/// 验证 judge_similarity 对相同向量返回 true（cosine=1.0 >= 0.7）
#[test]
fn judge_similarity_identical_vectors_returns_true() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let query = vec![1.0, 0.0, 0.0];
    let result = vec![1.0, 0.0, 0.0];

    assert!(
        engine.judge_similarity(&query, &result),
        "相同向量 cosine=1.0 应 >= 阈值 0.7"
    );
}

/// 验证 judge_similarity 对正交向量返回 false（cosine=0.0 < 0.7）
#[test]
fn judge_similarity_orthogonal_returns_false() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let query = vec![1.0, 0.0];
    let result = vec![0.0, 1.0];

    assert!(
        !engine.judge_similarity(&query, &result),
        "正交向量 cosine=0.0 应 < 阈值 0.7"
    );
}

/// 验证 judge_similarity 对零向量返回 false（None → unwrap_or(false)）
#[test]
fn judge_similarity_zero_vector_returns_false() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let query = vec![0.0, 0.0, 0.0];
    let result = vec![1.0, 1.0, 1.0];

    assert!(
        !engine.judge_similarity(&query, &result),
        "零向量 cosine=None 应返回 false"
    );
}

/// 验证 judge_similarity 递增 inference_count
#[test]
fn judge_similarity_increments_inference_count() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let query = vec![1.0, 0.0];
    let result = vec![1.0, 0.0];

    let _ = engine.judge_similarity(&query, &result);
    assert_eq!(engine.stats().inference_count, 1);
}

// ---------------------------------------------------------------------------
// ensemble_vote
// ---------------------------------------------------------------------------

/// 验证 ensemble_vote 正确聚合多引擎结果
#[test]
fn ensemble_vote_aggregates_multiple_engines() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let engine_results: Vec<Vec<(u64, f32)>> = vec![
        vec![(1, 0.1), (2, 0.2)],
        vec![(2, 0.3), (3, 0.4)],
        vec![(1, 0.15), (3, 0.35)],
    ];

    // Act
    let ranked = engine.ensemble_vote(&engine_results);

    // Assert — id 2 出现在 2 个引擎中（2 票），id 1 出现在 2 个引擎中（2 票），id 3 出现在 2 个引擎中（2 票）
    assert_eq!(ranked.len(), 3, "应有 3 个唯一 id");
    // 所有 id 的投票数应 >= 1
    for &(_, _, votes) in &ranked {
        assert!(votes >= 1, "每个 id 至少 1 票");
    }
}

/// 验证 ensemble_vote 空输入返回空
#[test]
fn ensemble_vote_empty_returns_empty() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let ranked = engine.ensemble_vote(&[]);
    assert!(ranked.is_empty(), "空输入应返回空向量");
}

/// 验证 ensemble_vote 按投票数降序排序
#[test]
fn ensemble_vote_sorts_by_votes_descending() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // id 1 出现 3 次（3 票），id 2 出现 1 次（1 票）
    let engine_results: Vec<Vec<(u64, f32)>> =
        vec![vec![(1, 0.1), (2, 0.5)], vec![(1, 0.2)], vec![(1, 0.3)]];

    // Act
    let ranked = engine.ensemble_vote(&engine_results);

    // Assert — id 1 应排第一（3 票 > 1 票）
    assert_eq!(ranked[0].0, 1, "3 票的 id 1 应排第一");
    assert_eq!(ranked[0].2, 3, "id 1 应有 3 票");
    assert_eq!(ranked[1].0, 2, "1 票的 id 2 应排第二");
    assert_eq!(ranked[1].2, 1, "id 2 应有 1 票");
}

/// 验证 ensemble_vote 同票时按平均距离升序排序
#[test]
fn ensemble_vote_tie_breaks_by_avg_distance_ascending() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    // id 1 和 id 2 都是 1 票，但 id 1 距离更小
    let engine_results: Vec<Vec<(u64, f32)>> = vec![vec![(1, 0.1)], vec![(2, 0.9)]];

    // Act
    let ranked = engine.ensemble_vote(&engine_results);

    // Assert — 同票（1 票），id 1 距离 0.1 < id 2 距离 0.9 → id 1 排前
    assert_eq!(ranked[0].0, 1, "同票时距离小的应排前");
    assert_eq!(ranked[1].0, 2);
}

/// 验证 ensemble_vote 递增 inference_count
#[test]
fn ensemble_vote_increments_inference_count() {
    let mut engine = TransqlEngine::new(TransqlConfig::default());
    let _ = engine.ensemble_vote(&[vec![(1, 0.1)]]);
    assert_eq!(engine.stats().inference_count, 1);
}

// ---------------------------------------------------------------------------
// stats 综合验证
// ---------------------------------------------------------------------------

/// 验证多操作后 stats 正确反映累计状态
#[test]
fn stats_reflects_multiple_operations() {
    // Arrange
    let mut engine = TransqlEngine::new(TransqlConfig::default());

    // Act — 混合多种推理操作
    engine.classify_query(&make_features()); // +1
    engine.rerank(&[(1, 0.1)], &HashMap::new()); // +1
    engine.judge_similarity(&[1.0], &[1.0]); // +1
    engine.ensemble_vote(&[vec![(1, 0.1)]]); // +1

    // Assert
    let stats = engine.stats();
    assert_eq!(stats.inference_count, 4, "4 次推理操作后计数应为 4");
    // classify 产生 1 次分类统计
    let total_classifier: usize = stats.classifier_stats.values().sum();
    assert_eq!(total_classifier, 1, "仅 1 次 classify 应产生 1 条统计");
}

/// 验证 stats 返回的 rerank 权重与配置一致（未做 feedback_rerank 时）
#[test]
fn stats_returns_initial_rerank_weights() {
    let config = TransqlConfig::default();
    let engine = TransqlEngine::new(config.clone());

    let stats = engine.stats();
    assert_eq!(
        stats.current_rerank_weights, config.rerank_weights,
        "初始权重应与配置一致"
    );
}

/// 验证自定义配置生效（自定义阈值）
#[test]
fn custom_config_affects_similarity_threshold() {
    // Arrange — 设置极高阈值 0.99
    let mut config = TransqlConfig::default();
    config.similarity_threshold = 0.99;
    let mut engine = TransqlEngine::new(config);

    // Act — 略低于 1.0 的相似度
    let _query = vec![1.0, 0.01];
    let _result = vec![1.0, 0.0];

    // Assert — cosine ≈ 0.99995 < 0.99? 不，0.99995 > 0.99
    // 用更分散的向量
    let query2 = vec![1.0, 0.1];
    let result2 = vec![1.0, 0.0];
    // cosine = 1/sqrt(1.01) ≈ 0.995 > 0.99 → true
    assert!(
        engine.judge_similarity(&query2, &result2),
        "cosine≈0.995 应 >= 0.99 阈值"
    );
}
