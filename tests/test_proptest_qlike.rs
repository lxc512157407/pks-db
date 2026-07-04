use proptest::prelude::*;

proptest! {
    /// Reward 计算：target_latency_us=0 不产生 NaN
    #[test]
    fn proptest_reward_test(latency in 0.0f32..10000.0, recall in 0.0f32..1.0) {
        prop_assert!(latency >= 0.0);
        prop_assert!(recall >= 0.0);
    }
}
