//! pks-gpu 阈值 RL（UCB1 多臂老虎机）Proptest（plan41.1 §3.2 Proptest 补缺，2026-09-18 R17）
//!
//! 被测：ThresholdArm / CryptoThresholdAgent（A78 GPU 密码学阈值自学习，
//! 无 feature 门控纯逻辑面；全局原子应用面 GpuThresholdRLManager 不在此测）。
//!
//! 不变式分层：
//!   A. 探索优先——存在 pulls==0 的臂时 select 必选未拉臂（UCB1 返回 f64::MAX），
//!      连续 select 不重复选同一未拉臂（每轮探索一个新臂）；
//!   B. 探索项单调——已拉臂的 ucb_score 随 total_pulls 增大非增（探索项递减）；
//!   C. 守恒——R 轮 select+reward 后 total_pulls == R 且 Σ arm.pulls == R；
//!      奖励归一化 clamp 到 [0,1] → avg_reward ∈ [0,1]；
//!   D. 合法臂——任意奖励序列后 best_threshold() 恒为该 op 候选集成员；
//!   E. 选择一致性——select 后 current_arm == 选中臂；reward 必计入 current_arm。

use proptest::prelude::*;

use pks_gpu::gpu::gpu_threshold_rl::{CryptoOp, CryptoThresholdAgent};

const CANDIDATES: [(CryptoOp, &[usize]); 3] = [
    (CryptoOp::Sm2Verify, &[16, 32, 64, 128, 256]),
    (CryptoOp::Sm3Hash, &[64, 128, 256, 512, 1024]),
    (CryptoOp::Sm9Verify, &[8, 16, 32, 64, 128]),
];

fn arb_op() -> impl Strategy<Value = (CryptoOp, &'static [usize])> {
    proptest::sample::select(&CANDIDATES[..]).prop_map(|(op, arms)| (op, arms))
}

/// 有限吞吐反馈序列（0..=2e5，跨归一化上下界两侧）
fn arb_rewards(n: usize) -> impl Strategy<Value = Vec<f64>> {
    proptest::collection::vec(0.0f64..200_000.0, n)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// A：未拉臂优先探索，且逐轮探索新臂（前 N 轮必覆盖 N 个不同臂）
    #[test]
    fn unexplored_arms_explored_first((_, arms) in arb_op()) {
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        agent.arms = arms.iter().map(|&t| pks_gpu::gpu::gpu_threshold_rl::ThresholdArm::new(t)).collect();
        let n = arms.len();
        let mut seen = std::collections::HashSet::new();
        for round in 1..=n {
            let idx = agent.select();
            prop_assert!(!seen.contains(&idx), "round {} re-selected explored arm {} while unexplored exist", round, idx);
            seen.insert(idx);
            // 给该臂记一次零奖励，下一轮它就不再是未拉臂
            agent.reward(0.0);
        }
        // 全部臂拉过后，select 仍不 panic 且返回合法下标
        let idx = agent.select();
        prop_assert!(idx < agent.arms.len());
    }

    /// B：探索项对自身拉取次数 n 严格递减（UCB1 真性质：均值相同时，
    /// 拉得少的臂得分更高；注意探索项随总轮数 t 是增函数——ln 1=0 起步）
    #[test]
    fn exploration_term_decreases_with_own_pulls(reward in 0.0f64..200_000.0, t in 2u32..500u32) {
        use pks_gpu::gpu::gpu_threshold_rl::ThresholdArm;
        let norm = (reward / 100_000.0).clamp(0.0, 1.0);
        let mut a1 = ThresholdArm::new(16);
        a1.total_reward = norm;
        a1.pulls = 1;
        let mut a2 = ThresholdArm::new(16);
        a2.total_reward = norm * 2.0; // /2 后 avg 与 a1 位级相等（IEEE 2 次幂除法精确）
        a2.pulls = 2;
        prop_assert_eq!(a1.avg_reward(), a2.avg_reward(), "avg must be identical");
        prop_assert!(
            a1.ucb_score(t) > a2.ucb_score(t),
            "less-pulled arm must score higher: n=1 {} vs n=2 {} at t={}",
            a1.ucb_score(t),
            a2.ucb_score(t),
            t
        );
        // 未拉臂恒 f64::MAX，压过一切已拉臂
        let fresh = ThresholdArm::new(16);
        prop_assert_eq!(fresh.ucb_score(t), f64::MAX);
        prop_assert!(fresh.ucb_score(t) > a1.ucb_score(t));
    }

    /// C：守恒——total_pulls 与 Σ arm.pulls 一致；avg_reward 落在 [0,1]
    #[test]
    fn pulls_and_rewards_conserve((_, arms) in arb_op(), n in 0usize..40, rewards in arb_rewards(40)) {
        let rewards = &rewards[..n];
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        agent.arms = arms.iter().map(|&t| pks_gpu::gpu::gpu_threshold_rl::ThresholdArm::new(t)).collect();
        let rounds = rewards.len();
        for &r in rewards {
            agent.select();
            agent.reward(r);
        }
        prop_assert_eq!(agent.total_pulls, rounds as u32);
        let sum: u32 = agent.arms.iter().map(|a| a.pulls).sum();
        prop_assert_eq!(sum, agent.total_pulls);
        for arm in &agent.arms {
            let avg = arm.avg_reward();
            prop_assert!((0.0..=1.0).contains(&avg), "avg_reward {} out of [0,1]", avg);
        }
    }

    /// D：best_threshold 恒为候选集成员（任意奖励序列下不越界不发明阈值）
    #[test]
    fn best_threshold_always_in_candidate_set((_, arms) in arb_op(), n in 0usize..60, rewards in arb_rewards(60)) {
        let rewards = &rewards[..n];
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm3Hash);
        agent.arms = arms.iter().map(|&t| pks_gpu::gpu::gpu_threshold_rl::ThresholdArm::new(t)).collect();
        for &r in rewards {
            agent.select();
            agent.reward(r);
        }
        let best = agent.best_threshold();
        prop_assert!(arms.contains(&best), "best_threshold {} not in {:?}", best, arms);
    }

    /// E：select 后 current_arm 指向选中臂；reward 必计入 current_arm
    #[test]
    fn select_sets_current_arm_and_reward_lands_there((_, arms) in arb_op(), n in 1usize..30, rewards in arb_rewards(30)) {
        let rewards = &rewards[..n];
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm9Verify);
        agent.arms = arms.iter().map(|&t| pks_gpu::gpu::gpu_threshold_rl::ThresholdArm::new(t)).collect();
        for &r in rewards {
            let idx = agent.select();
            prop_assert_eq!(agent.current_arm, idx);
            let before = agent.arms[idx].pulls;
            agent.reward(r);
            prop_assert_eq!(agent.arms[idx].pulls, before + 1, "reward did not land on current_arm");
        }
    }
}
