//! Q-learning 边界值测试（简化版）

use pks_db::storage::vector::litune::{
    LiTuneConfig, LiTuneOptimizer, QueryObservation, TunableParam,
};
use proptest::prelude::*;

fn make_config(
    learning_rate: f32,
    discount_factor: f32,
    initial_epsilon: f32,
    target_latency_us: f32,
) -> LiTuneConfig {
    LiTuneConfig {
        learning_rate,
        discount_factor,
        initial_epsilon,
        target_latency_us,
        ..LiTuneConfig::default()
    }
}

proptest! {
    /// Reward 计算：target_latency_us=0 不产生 NaN
    #[test]
    fn proptest_reward_no_nan_with_zero_target_latency(latency in 0.0f32..10000.0, recall in 0.0f32..1.0) {
        let config = make_config(0.1, 0.95, 0.3, 0.0);
        let mut optimizer = LiTuneOptimizer::new(config);
        let obs = QueryObservation {
            latency_us: latency,
            recall,
            query_count: 10,
        };

        optimizer.observe_and_update(obs);

        let stats = optimizer.stats();
        prop_assert!(stats.total_reward.is_finite());
    }
}
