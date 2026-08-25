//! TranSQL intent.rs 专项覆盖率测试
//!
//! 覆盖 FeatureVector 归一化、IntentWeights softmax 预测/梯度更新、
//! RerankLearner 在线学习以及全部公开数据类型的构造与字段访问。
//! 铁律 17 §4 方案 2：通过 `#[doc(hidden)] pub` 暴露 pub(crate) 类型。

use pks_db::storage::vector::transql::intent::{
    FeatureVector, InferenceModel, IntentWeights, QueryFeatures, QueryIntent, RerankFeatures,
    RerankLearner, SearchIntentParams, TransqlConfig, TransqlStats,
};
use std::collections::HashMap;

// ─── 公开枚举/结构体构造 ───

/// QueryIntent 三变体可构造且互不等价
#[test]
fn query_intent_variants_are_distinct() {
    assert_ne!(QueryIntent::Exact, QueryIntent::Fuzzy);
    assert_ne!(QueryIntent::Exact, QueryIntent::Exploratory);
    assert_ne!(QueryIntent::Fuzzy, QueryIntent::Exploratory);
}

/// InferenceModel 四变体 Debug 格式互异
#[test]
fn inference_model_variants_debug_distinct() {
    let models = [
        InferenceModel::QueryClassifier,
        InferenceModel::ResultReranker,
        InferenceModel::SimilarityJudge,
        InferenceModel::EnsembleVoter,
    ];
    let debugs: Vec<String> = models.iter().map(|m| format!("{:?}", m)).collect();
    for i in 0..debugs.len() {
        for j in (i + 1)..debugs.len() {
            assert_ne!(debugs[i], debugs[j], "Debug 输出不应相同");
        }
    }
}

/// QueryFeatures 可正常构造并读取全部 5 字段
#[test]
fn query_features_construct_all_fields() {
    let qf = QueryFeatures {
        query_norm: 5.0,
        filter_count: 3,
        top_k: 50,
        dataset_size: 100_000,
        dimensions: 768,
    };
    assert_eq!(qf.query_norm, 5.0);
    assert_eq!(qf.filter_count, 3);
    assert_eq!(qf.top_k, 50);
    assert_eq!(qf.dataset_size, 100_000);
    assert_eq!(qf.dimensions, 768);
}

/// RerankFeatures 可正常构造并读取全部 3 字段
#[test]
fn rerank_features_construct_all_fields() {
    let rf = RerankFeatures {
        distance: 0.25,
        position: 42,
        attr_match: 0.9,
    };
    assert_eq!(rf.distance, 0.25);
    assert_eq!(rf.position, 42);
    assert_eq!(rf.attr_match, 0.9);
}

// ─── TransqlConfig::default ───

/// TransqlConfig::default 设置合理的默认值
#[test]
fn transql_config_default_values() {
    let cfg = TransqlConfig::default();
    assert!((cfg.classifier_threshold - 0.5).abs() < 1e-6);
    assert_eq!(cfg.rerank_weights, [0.6, 0.1, 0.3]);
    assert!((cfg.similarity_threshold - 0.7).abs() < 1e-6);
    assert_eq!(cfg.enabled_models.len(), 4);
    assert!((cfg.learning_rate - 0.01).abs() < 1e-6);
}

/// TransqlConfig::default 包含全部 4 个推理模型（通过 Debug 字符串匹配）
#[test]
fn transql_config_default_all_models_enabled() {
    let cfg = TransqlConfig::default();
    let debugs: Vec<String> = cfg
        .enabled_models
        .iter()
        .map(|m| format!("{:?}", m))
        .collect();
    assert!(debugs.iter().any(|d| d == "QueryClassifier"));
    assert!(debugs.iter().any(|d| d == "ResultReranker"));
    assert!(debugs.iter().any(|d| d == "SimilarityJudge"));
    assert!(debugs.iter().any(|d| d == "EnsembleVoter"));
}

// ─── SearchIntentParams / TransqlStats 构造 ───

/// SearchIntentParams 可构造并读取全部字段
#[test]
fn search_intent_params_construct_and_read() {
    let p = SearchIntentParams {
        ef_multiplier: 2.0,
        nprobe_multiplier: 1.5,
        rerank_enabled: true,
        description: "aggressive".to_string(),
    };
    assert!((p.ef_multiplier - 2.0).abs() < 1e-6);
    assert!((p.nprobe_multiplier - 1.5).abs() < 1e-6);
    assert!(p.rerank_enabled);
    assert_eq!(p.description, "aggressive");
}

/// TransqlStats 可构造并使用 HashMap
#[test]
fn transql_stats_construct_with_hashmap() {
    let mut classifier_stats = HashMap::new();
    classifier_stats.insert(QueryIntent::Exact, 10);
    classifier_stats.insert(QueryIntent::Fuzzy, 5);
    let stats = TransqlStats {
        inference_count: 100,
        classifier_stats,
        rerank_samples: 20,
        current_rerank_weights: [0.5, 0.2, 0.3],
    };
    assert_eq!(stats.inference_count, 100);
    assert_eq!(stats.classifier_stats.get(&QueryIntent::Exact), Some(&10));
    assert_eq!(stats.rerank_samples, 20);
    assert_eq!(stats.current_rerank_weights, [0.5, 0.2, 0.3]);
}

// ─── FeatureVector::from_query 归一化 ───

/// 全零特征归一化后全零
#[test]
fn feature_vector_from_zero_features() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    for &v in &fv.0 {
        assert!(v.abs() < 1e-6, "零特征应归一化为 0");
    }
}

/// top_k=100 → 归一化 1.0（上界），top_k=50 → 0.5
#[test]
fn feature_vector_top_k_normalization() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 100,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!((fv.0[0] - 1.0).abs() < 1e-6, "top_k=100 应归一化为 1.0");

    let qf2 = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 50,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv2 = FeatureVector::from_query(&qf2);
    assert!((fv2.0[0] - 0.5).abs() < 1e-6, "top_k=50 应归一化为 0.5");
}

/// top_k=200 超过上界，应被 clamp 到 1.0
#[test]
fn feature_vector_top_k_clamped_above_100() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 200,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!((fv.0[0] - 1.0).abs() < 1e-6, "top_k=200 应被 clamp 到 1.0");
}

/// filter_count=10 → 归一化 1.0
#[test]
fn feature_vector_filter_count_normalization() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 10,
        top_k: 0,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[1] - 1.0).abs() < 1e-6,
        "filter_count=10 应归一化为 1.0"
    );
}

/// filter_count=20 超过上界，应被 clamp 到 1.0
#[test]
fn feature_vector_filter_count_clamped() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 20,
        top_k: 0,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[1] - 1.0).abs() < 1e-6,
        "filter_count=20 应被 clamp 到 1.0"
    );
}

/// query_norm=10.0 → 归一化 1.0；query_norm=5.0 → 0.5
#[test]
fn feature_vector_query_norm_normalization() {
    let qf = QueryFeatures {
        query_norm: 10.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!((fv.0[2] - 1.0).abs() < 1e-6, "query_norm=10 应归一化为 1.0");

    let qf2 = QueryFeatures {
        query_norm: 5.0,
        ..qf
    };
    let fv2 = FeatureVector::from_query(&qf2);
    assert!((fv2.0[2] - 0.5).abs() < 1e-6, "query_norm=5 应归一化为 0.5");
}

/// query_norm=15 超过上界 10，应被 clamp 到 1.0
#[test]
fn feature_vector_query_norm_clamped() {
    let qf = QueryFeatures {
        query_norm: 15.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 0,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[2] - 1.0).abs() < 1e-6,
        "query_norm=15 应被 clamp 到 1.0"
    );
}

/// dataset_size=1_000_000 → 归一化 1.0
#[test]
fn feature_vector_dataset_size_normalization() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 1_000_000,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[3] - 1.0).abs() < 1e-6,
        "dataset_size=1M 应归一化为 1.0"
    );
}

/// dataset_size=2_000_000 超过上界，应被 clamp 到 1.0
#[test]
fn feature_vector_dataset_size_clamped() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 2_000_000,
        dimensions: 0,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[3] - 1.0).abs() < 1e-6,
        "dataset_size=2M 应被 clamp 到 1.0"
    );
}

/// dimensions=2048 → 归一化 1.0；dimensions=1024 → 0.5
#[test]
fn feature_vector_dimensions_normalization() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 0,
        dimensions: 2048,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[4] - 1.0).abs() < 1e-6,
        "dimensions=2048 应归一化为 1.0"
    );

    let qf2 = QueryFeatures {
        dimensions: 1024,
        ..qf
    };
    let fv2 = FeatureVector::from_query(&qf2);
    assert!(
        (fv2.0[4] - 0.5).abs() < 1e-6,
        "dimensions=1024 应归一化为 0.5"
    );
}

/// dimensions=4096 超过上界，应被 clamp 到 1.0
#[test]
fn feature_vector_dimensions_clamped() {
    let qf = QueryFeatures {
        query_norm: 0.0,
        filter_count: 0,
        top_k: 0,
        dataset_size: 0,
        dimensions: 4096,
    };
    let fv = FeatureVector::from_query(&qf);
    assert!(
        (fv.0[4] - 1.0).abs() < 1e-6,
        "dimensions=4096 应被 clamp 到 1.0"
    );
}

/// 全部特征取中值，归一化结果正确
#[test]
fn feature_vector_all_features_midpoint() {
    let qf = QueryFeatures {
        query_norm: 5.0,
        filter_count: 5,
        top_k: 50,
        dataset_size: 500_000,
        dimensions: 1024,
    };
    let fv = FeatureVector::from_query(&qf);
    for &v in &fv.0 {
        assert!((v - 0.5).abs() < 1e-5, "全中值应归一化为 ~0.5，实际 {}", v);
    }
}

// ─── FeatureVector::dot ───

/// 点积运算与手算结果一致
#[test]
fn feature_vector_dot_product_correct() {
    let fv = FeatureVector([1.0, 2.0, 3.0, 4.0, 5.0]);
    let weights = [1.0, 1.0, 1.0, 1.0, 1.0];
    let result = fv.dot(&weights);
    assert!(
        (result - 15.0).abs() < 1e-5,
        "1+2+3+4+5=15，实际 {}",
        result
    );
}

/// 点积为零向量时结果为零
#[test]
fn feature_vector_dot_with_zero_weights() {
    let fv = FeatureVector([1.0, 2.0, 3.0, 4.0, 5.0]);
    let weights = [0.0; 5];
    let result = fv.dot(&weights);
    assert!(result.abs() < 1e-6, "零权重点积应为 0");
}

/// 点积为零特征向量时结果为零
#[test]
fn feature_vector_dot_with_zero_features() {
    let fv = FeatureVector([0.0; 5]);
    let weights = [1.0, 2.0, 3.0, 4.0, 5.0];
    let result = fv.dot(&weights);
    assert!(result.abs() < 1e-6, "零特征点积应为 0");
}

// ─── IntentWeights ───

/// IntentWeights::default 的初始权重正确
#[test]
fn intent_weights_default_values() {
    let iw = IntentWeights::default();
    // Exact 行：top_k 负相关
    assert!((iw.weights[0][0] - (-0.8)).abs() < 1e-6);
    // Exploratory 行：top_k 正相关
    assert!((iw.weights[1][0] - 0.7).abs() < 1e-6);
    // Fuzzy 行：query_norm 正相关
    assert!((iw.weights[2][2] - 0.3).abs() < 1e-6);
}

/// IntentWeights::predict 输出三个概率之和为 1（softmax 性质）
#[test]
fn intent_weights_predict_sums_to_one() {
    let iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 3.0,
        filter_count: 2,
        top_k: 30,
        dataset_size: 500_000,
        dimensions: 768,
    };
    let fv = FeatureVector::from_query(&qf);
    let probs = iw.predict(&fv);
    let sum: f32 = probs.iter().sum();
    assert!(
        (sum - 1.0).abs() < 1e-5,
        "softmax 输出概率和应为 1，实际 {}",
        sum
    );
}

/// IntentWeights::predict 每个概率在 [0, 1] 范围内
#[test]
fn intent_weights_predict_probabilities_bounded() {
    let iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 8.0,
        filter_count: 8,
        top_k: 80,
        dataset_size: 900_000,
        dimensions: 1536,
    };
    let fv = FeatureVector::from_query(&qf);
    let probs = iw.predict(&fv);
    for &p in &probs {
        assert!((0.0..=1.0).contains(&p), "概率应在 [0,1]，实际 {}", p);
    }
}

/// 小 top_k + 无过滤 → Fuzzy 意图得分最高
///
/// 分析默认权重：Exact 行每一维权重都 ≤ Fuzzy 行（-0.9/−0.6/−0.1/−0.1/−0.3 的差值恒 ≤ 0），
/// 因此非负特征下 Exact 永远无法超过 Fuzzy；小规模查询落入 Fuzzy。
#[test]
fn intent_weights_predict_fuzzy_dominant_for_small_scale() {
    let iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 1.0,
        filter_count: 0,
        top_k: 5,
        dataset_size: 100,
        dimensions: 128,
    };
    let fv = FeatureVector::from_query(&qf);
    let probs = iw.predict(&fv);
    assert!(
        probs[2] >= probs[0] && probs[2] >= probs[1],
        "小规模查询应预测 Fuzzy 最高，实际 {:?}",
        probs
    );
}

/// 大 top_k + 多过滤 → Exploratory 意图得分最高
#[test]
fn intent_weights_predict_exploratory_dominant_for_large_topk() {
    let iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 1.0,
        filter_count: 9,
        top_k: 95,
        dataset_size: 900_000,
        dimensions: 512,
    };
    let fv = FeatureVector::from_query(&qf);
    let probs = iw.predict(&fv);
    assert!(
        probs[1] >= probs[0] && probs[1] >= probs[2],
        "大 top_k + 多过滤应预测 Exploratory 最高，实际 {:?}",
        probs
    );
}

/// IntentWeights::update 后，目标意图的概率应增大（梯度下降方向正确）
#[test]
fn intent_weights_update_increases_target_probability() {
    let mut iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 3.0,
        filter_count: 2,
        top_k: 30,
        dataset_size: 500_000,
        dimensions: 768,
    };
    let fv = FeatureVector::from_query(&qf);
    let before = iw.predict(&fv);
    // 训练目标 = Exact (0)，多次迭代
    for _ in 0..100 {
        iw.update(&fv, 0, 0.1);
    }
    let after = iw.predict(&fv);
    assert!(
        after[0] > before[0],
        "训练 Exact 后其概率应增大：before={}, after={}",
        before[0],
        after[0]
    );
}

/// IntentWeights::update 多次迭代后目标意图概率趋于 1
#[test]
fn intent_weights_update_converges_to_target() {
    let mut iw = IntentWeights::default();
    let qf = QueryFeatures {
        query_norm: 2.0,
        filter_count: 1,
        top_k: 20,
        dataset_size: 100_000,
        dimensions: 256,
    };
    let fv = FeatureVector::from_query(&qf);
    // 大量迭代训练 Fuzzy (2)
    for _ in 0..1000 {
        iw.update(&fv, 2, 0.5);
    }
    let probs = iw.predict(&fv);
    assert!(
        probs[2] > 0.9,
        "1000 次迭代后 Fuzzy 概率应 >0.9，实际 {}",
        probs[2]
    );
}

// ─── RerankLearner ───

/// RerankLearner::new 初始化权重和学习率
#[test]
fn rerank_learner_new_initializes_correctly() {
    let learner = RerankLearner::new([0.5, 0.3, 0.2], 0.01);
    assert_eq!(learner.weights, [0.5, 0.3, 0.2]);
    assert!((learner.lr - 0.01).abs() < 1e-6);
    assert_eq!(learner.sample_count, 0);
}

/// RerankLearner::score 距离越小分数越高
#[test]
fn rerank_learner_score_smaller_distance_higher() {
    let learner = RerankLearner::new([1.0, 0.0, 0.0], 0.01);
    let close = RerankFeatures {
        distance: 0.1,
        position: 0,
        attr_match: 0.0,
    };
    let far = RerankFeatures {
        distance: 5.0,
        position: 0,
        attr_match: 0.0,
    };
    let close_score = learner.score(&close);
    let far_score = learner.score(&far);
    assert!(
        close_score > far_score,
        "距离小的分数应更高: close={}, far={}",
        close_score,
        far_score
    );
}

/// RerankLearner::score 位置越靠前分数越高
#[test]
fn rerank_learner_score_smaller_position_higher() {
    let learner = RerankLearner::new([0.0, 1.0, 0.0], 0.01);
    let front = RerankFeatures {
        distance: 0.0,
        position: 10,
        attr_match: 0.0,
    };
    let back = RerankFeatures {
        distance: 0.0,
        position: 9000,
        attr_match: 0.0,
    };
    let front_score = learner.score(&front);
    let back_score = learner.score(&back);
    assert!(
        front_score > back_score,
        "位置靠前的分数应更高: front={}, back={}",
        front_score,
        back_score
    );
}

/// RerankLearner::score 属性匹配度越高分数越高
#[test]
fn rerank_learner_score_higher_attr_match_higher() {
    let learner = RerankLearner::new([0.0, 0.0, 1.0], 0.01);
    let matched = RerankFeatures {
        distance: 0.0,
        position: 0,
        attr_match: 1.0,
    };
    let unmatched = RerankFeatures {
        distance: 0.0,
        position: 0,
        attr_match: 0.0,
    };
    assert!(learner.score(&matched) > learner.score(&unmatched));
}

/// update_from_feedback 在 skipped_score > clicked_score 时调整权重
#[test]
fn rerank_learner_update_adjusts_weights_when_skipped_better() {
    let mut learner = RerankLearner::new([0.4, 0.3, 0.3], 0.1);
    // clicked 距离远 + 位置靠后 → score 低
    let clicked = RerankFeatures {
        distance: 5.0,
        position: 9000,
        attr_match: 0.1,
    };
    // skipped 距离近 + 位置靠前 → score 高
    let skipped = RerankFeatures {
        distance: 0.1,
        position: 10,
        attr_match: 0.9,
    };
    let before = learner.weights;
    learner.update_from_feedback(&clicked, &skipped);
    assert_eq!(learner.sample_count, 1);
    // 权重应该发生了变化（归一化后可能方向变化）
    assert_ne!(learner.weights, before, "权重应在 update 后变化");
}

/// update_from_feedback 在 clicked_score >= skipped_score 时不调整权重
#[test]
fn rerank_learner_update_noop_when_clicked_better() {
    let mut learner = RerankLearner::new([0.4, 0.3, 0.3], 0.1);
    let before = learner.weights;
    // clicked 距离近 + 位置靠前 → score 高
    let clicked = RerankFeatures {
        distance: 0.1,
        position: 10,
        attr_match: 0.9,
    };
    // skipped 距离远 + 位置靠后 → score 低
    let skipped = RerankFeatures {
        distance: 5.0,
        position: 9000,
        attr_match: 0.1,
    };
    learner.update_from_feedback(&clicked, &skipped);
    assert_eq!(learner.sample_count, 1);
    assert_eq!(learner.weights, before, "clicked 分数更高时权重不应变化");
}

/// 多次 update_from_feedback 后 sample_count 累加
#[test]
fn rerank_learner_update_increments_sample_count() {
    let mut learner = RerankLearner::new([0.4, 0.3, 0.3], 0.05);
    let clicked = RerankFeatures {
        distance: 3.0,
        position: 5000,
        attr_match: 0.2,
    };
    let skipped = RerankFeatures {
        distance: 0.5,
        position: 100,
        attr_match: 0.8,
    };
    for _ in 0..5 {
        learner.update_from_feedback(&clicked, &skipped);
    }
    assert_eq!(learner.sample_count, 5);
}

/// score 公式验证：手动计算与函数结果一致
#[test]
fn rerank_learner_score_formula_verification() {
    let learner = RerankLearner::new([0.6, 0.1, 0.3], 0.01);
    let feat = RerankFeatures {
        distance: 1.0,
        position: 1000,
        attr_match: 0.5,
    };
    // 手算: dist_score = 1/(1+1) = 0.5
    //        pos_score = 1 - (1000/10000) = 0.9
    //        score = 0.6*0.5 + 0.1*0.9 + 0.3*0.5 = 0.3 + 0.09 + 0.15 = 0.54
    let expected = 0.6 * 0.5 + 0.1 * 0.9 + 0.3 * 0.5;
    let actual = learner.score(&feat);
    assert!(
        (actual - expected).abs() < 1e-5,
        "score 公式不匹配: expected={}, actual={}",
        expected,
        actual
    );
}

/// position=10000 时 pos_score 被 clamp 到 0
#[test]
fn rerank_learner_score_position_clamped_at_10000() {
    let learner = RerankLearner::new([0.0, 1.0, 0.0], 0.01);
    let feat = RerankFeatures {
        distance: 0.0,
        position: 10000,
        attr_match: 0.0,
    };
    let score = learner.score(&feat);
    assert!(score.abs() < 1e-6, "position=10000 时 pos_score 应为 0");
}

/// position=20000 超过上界，pos_score 被 clamp 到 0
#[test]
fn rerank_learner_score_position_clamped_above_10000() {
    let learner = RerankLearner::new([0.0, 1.0, 0.0], 0.01);
    let feat = RerankFeatures {
        distance: 0.0,
        position: 20000,
        attr_match: 0.0,
    };
    let score = learner.score(&feat);
    assert!(score.abs() < 1e-6, "position=20000 时 pos_score 应为 0");
}
