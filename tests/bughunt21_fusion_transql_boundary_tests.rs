//! ROUND-BugHunt-21: 边界/异常 bug 猎杀
//!
//! 目标模块:
//! 1. svfusion/engine_helpers.rs — batch_search 空查询除零 → Inf
//! 2. transql/intent.rs — IntentWeights 极端特征值 → softmax NaN/梯度溢出

use pks_db::storage::vector::SVFusionConfig;
use pks_db::storage::vector::SVFusionEngine;
use pks_db::storage::vector::transql::intent::{
    FeatureVector, IntentWeights, RerankFeatures, RerankLearner,
};

// ===========================================================================
// 模块 1: SVFusionEngine batch_search 空查询除零 → Inf
// ===========================================================================

mod svfusion_empty_query_tests {
    use super::*;

    fn make_engine() -> SVFusionEngine {
        let mut engine = SVFusionEngine::new(SVFusionConfig {
            gpu_available: false,
            ssd_available: false,
            ..SVFusionConfig::default()
        });
        engine.insert(1, vec![1.0_f32; 128]);
        engine.insert(2, vec![2.0_f32; 128]);
        engine
    }

    #[test]
    fn batch_search_empty_queries_no_panic() {
        let mut engine = make_engine();
        let results = engine.batch_search(&[], 5, 100);
        assert!(results.is_empty(), "空查询应返回空结果");
    }

    #[test]
    fn batch_search_empty_queries_stats_not_inf() {
        // BUG-8: n=0 时 elapsed / 0.0 = Inf 污染 avg_latency_us
        let mut engine = make_engine();
        engine.batch_search(&[], 5, 100);

        let stats = engine.stats();
        assert!(
            stats.avg_latency_us.is_finite(),
            "BUG: 空查询后 avg_latency_us 应为有限值，实际为 {}（除零导致 Inf）",
            stats.avg_latency_us
        );
    }

    #[test]
    fn batch_search_single_query_stats_normal() {
        let mut engine = make_engine();
        engine.batch_search(&[vec![0.5_f32; 128]], 2, 100);

        let stats = engine.stats();
        assert!(stats.avg_latency_us.is_finite());
        assert_eq!(stats.total_queries, 1);
    }

    #[test]
    fn batch_search_empty_after_normal_queries() {
        let mut engine = make_engine();
        engine.batch_search(&[vec![0.5_f32; 128]], 1, 100);
        let before = engine.stats().avg_latency_us;
        assert!(before.is_finite());

        engine.batch_search(&[], 5, 100);
        let after = engine.stats().avg_latency_us;
        assert!(
            after.is_finite(),
            "BUG: 正常查询后 avg_latency_us={} 有限，空查询后变 {}（除零污染）",
            before, after
        );
    }

    #[test]
    fn batch_search_empty_no_vectors_no_panic() {
        let mut engine = SVFusionEngine::new(SVFusionConfig {
            gpu_available: false,
            ssd_available: false,
            ..SVFusionConfig::default()
        });
        let results = engine.batch_search(&[], 5, 100);
        assert!(results.is_empty());
        assert!(
            engine.stats().avg_latency_us.is_finite(),
            "无向量时 avg_latency_us 应为有限值"
        );
    }

    #[test]
    fn batch_search_empty_total_queries_not_incremented() {
        let mut engine = make_engine();
        engine.batch_search(&[], 5, 100);
        assert_eq!(
            engine.stats().total_queries, 0,
            "空查询时 total_queries 不应增加"
        );
    }
}

// ===========================================================================
// 模块 2: IntentWeights::predict 极端特征值 → NaN
// ===========================================================================

mod intent_weights_predict_tests {
    use super::*;

    #[test]
    fn predict_normal_features_returns_valid_probs() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([1.0, 2.0, 3.0, 0.0, 1.0]);
        let probs = weights.predict(&feats);
        let sum: f32 = probs.iter().sum();
        assert!((sum - 1.0).abs() < 0.001, "概率和应为 1.0，实际 {}", sum);
        for (i, &p) in probs.iter().enumerate() {
            assert!(p >= 0.0 && p <= 1.0, "概率[{}]={} 不在 [0,1]", i, p);
        }
    }

    #[test]
    fn predict_zero_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([0.0; 5]);
        let probs = weights.predict(&feats);
        let sum: f32 = probs.iter().sum();
        assert!((sum - 1.0).abs() < 0.001);
    }

    #[test]
    fn predict_large_positive_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([1e6_f32; 5]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(!p.is_nan(), "大正特征不应产生 NaN");
            assert!(p.is_finite(), "大正特征不应产生 Inf");
        }
    }

    #[test]
    fn predict_large_negative_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([-1e6_f32; 5]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(!p.is_nan(), "大负特征不应产生 NaN");
            assert!(p.is_finite(), "大负特征不应产生 Inf");
        }
    }

    #[test]
    fn predict_all_infinity_features() {
        // BUG-9: 所有特征为 +Inf 时
        // dot 产生 +Inf，scores = [Inf, Inf, Inf]
        // (Inf - Inf).exp() = NaN.exp() = NaN → 所有 probs 变 NaN
        let weights = IntentWeights::default();
        let feats = FeatureVector([f32::INFINITY; 5]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(
                !p.is_nan(),
                "BUG: 所有特征为 +Inf 时 predict 不应返回 NaN，实际 {}",
                p
            );
        }
    }

    #[test]
    fn predict_all_neg_infinity_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([f32::NEG_INFINITY; 5]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(
                !p.is_nan(),
                "BUG: 所有特征为 NEG_INFINITY 时 predict 不应返回 NaN"
            );
        }
    }

    #[test]
    fn predict_mixed_infinity_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([f32::INFINITY, f32::NEG_INFINITY, 0.0, f32::INFINITY, 0.0]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(
                !p.is_nan(),
                "BUG: 混合 Inf 特征时 predict 不应返回 NaN"
            );
        }
    }

    #[test]
    fn predict_extreme_range_features() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([f32::MAX, f32::MIN, f32::MAX / 2.0, f32::MIN / 2.0, 0.0]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(!p.is_nan(), "极端有限特征不应产生 NaN");
            assert!(p.is_finite(), "极端有限特征不应产生 Inf");
        }
    }

    #[test]
    fn predict_single_infinity_feature() {
        let weights = IntentWeights::default();
        let feats = FeatureVector([f32::INFINITY, 1.0, 2.0, 3.0, 4.0]);
        let probs = weights.predict(&feats);
        for &p in &probs {
            assert!(!p.is_nan(), "单个 Inf 特征不应产生 NaN");
        }
    }
}

// ===========================================================================
// 模块 3: IntentWeights::update 梯度溢出 → 权重 Inf/NaN
// ===========================================================================

mod intent_weights_update_tests {
    use super::*;

    #[test]
    fn update_normal_case_weights_finite() {
        let mut weights = IntentWeights::default();
        let feats = FeatureVector([1.0, 2.0, 3.0, 0.0, 1.0]);
        weights.update(&feats, 0, 0.01);

        for row in &weights.weights {
            for &w in row {
                assert!(w.is_finite(), "更新后权重应保持有限");
            }
        }
    }

    #[test]
    fn update_extreme_lr_weights_finite() {
        // BUG-10: 高学习率 + 大特征值 → 梯度 f32 溢出
        let mut weights = IntentWeights::default();
        let feats = FeatureVector([f32::MAX / 10.0; 5]);
        weights.update(&feats, 0, 1.0);

        for row in &weights.weights {
            for &w in row {
                assert!(
                    w.is_finite(),
                    "BUG: 极端 lr + 大特征值时权重应保持有限，实际 {}",
                    w
                );
            }
        }
    }

    #[test]
    fn update_infinity_features_weights_not_nan() {
        // BUG-10: 特征为 Inf 时梯度溢出
        let mut weights = IntentWeights::default();
        let feats = FeatureVector([f32::INFINITY; 5]);
        weights.update(&feats, 0, 0.01);

        for row in &weights.weights {
            for &w in row {
                assert!(
                    !w.is_nan(),
                    "BUG: Inf 特征更新后权重不应为 NaN"
                );
                assert!(
                    w.is_finite(),
                    "BUG: Inf 特征更新后权重应保持有限，实际 {}",
                    w
                );
            }
        }
    }

    #[test]
    fn update_extreme_feature_max_lr() {
        let mut weights = IntentWeights::default();
        let feats = FeatureVector([f32::MAX; 5]);
        weights.update(&feats, 0, 1.0);

        for row in &weights.weights {
            for &w in row {
                assert!(
                    w.is_finite(),
                    "BUG: f32::MAX 特征 + lr=1.0 更新后权重应有限"
                );
            }
        }
    }

    #[test]
    fn update_does_not_produce_nan_after_multiple_calls() {
        let mut weights = IntentWeights::default();
        for _ in 0..100 {
            weights.update(&FeatureVector([10.0, 20.0, 30.0, 0.0, 5.0]), 1, 0.01);
            for row in &weights.weights {
                for &w in row {
                    assert!(w.is_finite(), "多次更新后不应产生非有限值");
                }
            }
        }
    }

    #[test]
    fn update_zero_lr_preserves_weights() {
        let mut weights = IntentWeights::default();
        let original = weights.weights;
        let feats = FeatureVector([100.0; 5]);
        weights.update(&feats, 2, 0.0);
        assert_eq!(weights.weights, original, "lr=0 时权重不应改变");
    }
}

// ===========================================================================
// 模块 4: RerankLearner 边界测试
// ===========================================================================

mod rerank_learner_boundary_tests {
    use super::*;

    #[test]
    fn rerank_new_default_weights_finite() {
        let learner = RerankLearner::new([1.0, 0.5, 0.3], 0.01);
        assert_eq!(learner.sample_count, 0);
        for &w in &learner.weights {
            assert!(w.is_finite());
        }
    }

    #[test]
    fn rerank_update_with_zero_weights() {
        let mut learner = RerankLearner::new([0.0, 0.0, 0.0], 0.01);
        let clicked = RerankFeatures {
            distance: 0.5,
            position: 3,
            attr_match: 1.0,
        };
        let skipped = RerankFeatures {
            distance: 0.1,
            position: 9,
            attr_match: 0.0,
        };
        learner.update_from_feedback(&clicked, &skipped);
        assert_eq!(learner.sample_count, 1);
        assert!(learner.weights.iter().all(|&w| w.is_finite()));
    }

    #[test]
    fn rerank_update_extreme_features() {
        let mut learner = RerankLearner::new([1.0, 1.0, 1.0], 0.01);
        let clicked = RerankFeatures {
            distance: f32::MAX,
            position: usize::MAX,
            attr_match: f32::MAX,
        };
        let skipped = RerankFeatures {
            distance: 0.0,
            position: 0,
            attr_match: 0.0,
        };
        learner.update_from_feedback(&clicked, &skipped);
        assert_eq!(learner.sample_count, 1);
        for &w in &learner.weights {
            assert!(
                w.is_finite(),
                "BUG: 极端特征更新后 RerankLearner 权重应保持有限"
            );
        }
    }

    #[test]
    fn rerank_score_normal() {
        let learner = RerankLearner::new([0.5, 0.3, 0.2], 0.01);
        let feats = RerankFeatures {
            distance: 0.8,
            position: 2,
            attr_match: 1.0,
        };
        let score = learner.score(&feats);
        assert!(score.is_finite(), "score 应为有限值");
    }

    #[test]
    fn rerank_multiple_updates_weights_remain_finite() {
        let mut learner = RerankLearner::new([0.5, 0.3, 0.2], 0.01);
        for i in 0..50 {
            let clicked = RerankFeatures {
                distance: 0.1 * i as f32,
                position: 5,
                attr_match: 1.0,
            };
            let skipped = RerankFeatures {
                distance: 0.9,
                position: 9,
                attr_match: 0.0,
            };
            learner.update_from_feedback(&clicked, &skipped);
            for &w in &learner.weights {
                assert!(w.is_finite(), "第 {} 次更新后权重应有限", i);
            }
        }
    }
}
