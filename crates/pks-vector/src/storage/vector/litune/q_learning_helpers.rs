//! Q-learning 辅助函数（从 q_learning.rs 拆分）
//!
//! 伪随机数生成器独立存放，避免引入外部 rand 库依赖。

/// 简易伪随机数生成器（不依赖外部 rand 库）
///
/// 基于 splitmix64 算法，用于 epsilon-greedy 策略的探索决策。
pub(super) fn simple_rand(step: usize) -> f32 {
    let mut h = (step as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    (h as f32) / (u64::MAX as f32)
}
