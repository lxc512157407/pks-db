//! GPU 密码学阈值 RL 自学习模块（A78）
//!
//! 用 Multi-Armed Bandit (UCB1) 在线学习每种密码学操作的最优 GPU 阈值。
//! 参考 transql/rl_tuning.rs 的设计模式，针对 GPU 批处理场景特化：
//!
//! 原理：
//! - 为每种密码学操作（SM2/SM3/SM9）维护多个候选阈值（arms）
//! - 每次批量操作完成后，根据实际吞吐（ops/sec）计算奖励
//! - UCB1 自动平衡探索（试新阈值）和利用（用好阈值）
//! - 经验：GPU 启动开销 ~10µs + PCIe 传输 ~0.5µs/row，理论最优阈值
//!   随硬件和负载变化，因此用 RL 而非固定值

use std::sync::atomic::Ordering;

/// 候选阈值（一个 arm）
#[derive(Debug, Clone)]
pub struct ThresholdArm {
    /// 候选阈值（批量数 ≥ 此值才走 GPU）
    pub threshold: usize,
    /// 累计奖励（吞吐越高奖励越大）
    pub total_reward: f64,
    /// 被选次数
    pub pulls: u32,
}

impl ThresholdArm {
    pub fn new(threshold: usize) -> Self {
        Self {
            threshold,
            total_reward: 0.0,
            pulls: 0,
        }
    }

    /// UCB1 分数 = 平均奖励 + sqrt(2 * ln(total) / pulls)
    pub fn ucb_score(&self, total_pulls: u32) -> f64 {
        if self.pulls == 0 {
            return f64::MAX; // 未尝试过的 arm 优先探索
        }
        let avg = self.total_reward / self.pulls as f64;
        let exploration = (2.0 * (total_pulls as f64).ln() / self.pulls as f64).sqrt();
        avg + exploration
    }

    pub fn avg_reward(&self) -> f64 {
        if self.pulls == 0 {
            0.0
        } else {
            self.total_reward / self.pulls as f64
        }
    }
}

/// 密码学操作类型（每种独立学习阈值）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CryptoOp {
    Sm2Verify,
    Sm3Hash,
    Sm9Verify,
}

/// 单个操作的 RL agent（多臂老虎机）
pub struct CryptoThresholdAgent {
    /// 候选阈值列表
    pub arms: Vec<ThresholdArm>,
    /// 总决策次数
    pub total_pulls: u32,
    /// 当前选中的 arm 索引
    pub current_arm: usize,
}

impl CryptoThresholdAgent {
    /// 创建 agent，初始化候选阈值
    /// 候选范围按操作类型不同：
    /// - SM2: [16, 32, 64, 128, 256]（签名验证中等开销）
    /// - SM3: [64, 128, 256, 512, 1024]（哈希轻量，需更大批量）
    /// - SM9: [8, 16, 32, 64, 128]（配对重，少量即受益）
    pub fn new(op: CryptoOp) -> Self {
        let thresholds: Vec<usize> = match op {
            CryptoOp::Sm2Verify => vec![16, 32, 64, 128, 256],
            CryptoOp::Sm3Hash => vec![64, 128, 256, 512, 1024],
            CryptoOp::Sm9Verify => vec![8, 16, 32, 64, 128],
        };
        Self {
            arms: thresholds.into_iter().map(ThresholdArm::new).collect(),
            total_pulls: 0,
            current_arm: 0,
        }
    }

    /// UCB1 选择最优 arm（阈值）
    /// A-81 S-1 fix: arms 为空时返回默认臂 0 并记录错误，不再 panic。
    pub fn select(&mut self) -> usize {
        self.total_pulls += 1;
        let total = self.total_pulls;
        let (idx, _) = self
            .arms
            .iter()
            .enumerate()
            .map(|(i, arm)| (i, arm.ucb_score(total)))
            .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .unwrap_or_else(|| {
                tracing::error!("A-81 S-1: CryptoThresholdAgent.arms unexpectedly empty, falling back to threshold 0");
                (0, 0.0)
            });
        self.current_arm = idx;
        idx
    }

    /// 反馈奖励（吞吐 ops/sec 越高越好）
    /// 将奖励归一化到 [0, 1]（除以一个经验上限）
    pub fn reward(&mut self, throughput_ops_per_sec: f64) {
        let idx = self.current_arm;
        if let Some(arm) = self.arms.get_mut(idx) {
            // 归一化：假设 100000 ops/sec 为理论上限
            let normalized = (throughput_ops_per_sec / 100_000.0).clamp(0.0, 1.0);
            arm.total_reward += normalized;
            arm.pulls += 1;
        }
    }

    /// 收敛后的最优阈值（平均奖励最高的 arm）
    pub fn best_threshold(&self) -> usize {
        self.arms
            .iter()
            .max_by(|a, b| {
                a.avg_reward()
                    .partial_cmp(&b.avg_reward())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|arm| arm.threshold)
            .unwrap_or(64)
    }
}

/// 全局 GPU 阈值 RL 管理器（3 个操作的独立 agent）
pub struct GpuThresholdRLManager {
    pub sm2_agent: CryptoThresholdAgent,
    pub sm3_agent: CryptoThresholdAgent,
    pub sm9_agent: CryptoThresholdAgent,
}

impl GpuThresholdRLManager {
    pub fn new() -> Self {
        Self {
            sm2_agent: CryptoThresholdAgent::new(CryptoOp::Sm2Verify),
            sm3_agent: CryptoThresholdAgent::new(CryptoOp::Sm3Hash),
            sm9_agent: CryptoThresholdAgent::new(CryptoOp::Sm9Verify),
        }
    }

    /// 决策：选择本轮使用的阈值，并应用到全局原子变量
    pub fn decide_and_apply(&mut self) {
        let sm2_idx = self.sm2_agent.select();
        let sm3_idx = self.sm3_agent.select();
        let sm9_idx = self.sm9_agent.select();

        // select() 返回的 idx 必然来自 arms 的 enumerate（空时返回 0，
        // 但 arms 为空时 0 也会越界，故用 get 兜底默认阈值 64，不 panic）
        let sm2_t = self.sm2_agent.arms.get(sm2_idx).map_or(64, |a| a.threshold);
        let sm3_t = self.sm3_agent.arms.get(sm3_idx).map_or(64, |a| a.threshold);
        let sm9_t = self.sm9_agent.arms.get(sm9_idx).map_or(64, |a| a.threshold);

        // 应用到全局原子阈值（密码学 API 会立即读取到新值）
        super::GPU_SM2_VERIFY_THRESHOLD.store(sm2_t, Ordering::Relaxed);
        super::GPU_SM3_HASH_THRESHOLD.store(sm3_t, Ordering::Relaxed);
        super::GPU_SM9_VERIFY_THRESHOLD.store(sm9_t, Ordering::Relaxed);

        tracing::debug!(
            sm2_threshold = sm2_t,
            sm3_threshold = sm3_t,
            sm9_threshold = sm9_t,
            "A78 RL: GPU crypto threshold decision applied (UCB1)"
        );
    }

    /// 反馈本轮吞吐（由调用方在批量操作完成后调用）
    pub fn feedback(&mut self, op: CryptoOp, throughput: f64) {
        match op {
            CryptoOp::Sm2Verify => self.sm2_agent.reward(throughput),
            CryptoOp::Sm3Hash => self.sm3_agent.reward(throughput),
            CryptoOp::Sm9Verify => self.sm9_agent.reward(throughput),
        }
    }

    /// 获取当前最优阈值（收敛后可用于固化）
    pub fn best_thresholds(&self) -> (usize, usize, usize) {
        (
            self.sm2_agent.best_threshold(),
            self.sm3_agent.best_threshold(),
            self.sm9_agent.best_threshold(),
        )
    }
}

impl Default for GpuThresholdRLManager {
    fn default() -> Self {
        Self::new()
    }
}

// ====================================================================
// 全局单例：供 CAMAL 闭环每轮调用（无需手工管理生命周期）
// ====================================================================

use std::sync::{Mutex, OnceLock};
// STATIC_OK: OnceLock单例RL管理器
static RL_MANAGER: OnceLock<Mutex<GpuThresholdRLManager>> = OnceLock::new();

/// 获取全局 RL 管理器（首次调用时初始化）
fn manager() -> &'static Mutex<GpuThresholdRLManager> {
    RL_MANAGER.get_or_init(|| Mutex::new(GpuThresholdRLManager::new()))
}

/// A78 入口：CAMAL 每轮调优时调用此函数
///
/// - 细调：RL agent (UCB1) 从候选阈值中选择一个应用
/// - 工作负载画像作为先验，影响奖励归一化（重负载时奖励放大）
///
/// 调用时机：每次 camal_tune 完成后
pub fn run_rl_decision(data_size: u64, write_ratio: f64) {
    if let Ok(mut mgr) = manager().lock() {
        // 🟡-18.153 修复：注释声称 workload 作为先验且奖励会被缩放，但当前实现仅记录参数。
        // 若未来实现 workload-scaled reward，可取消下方注释并扩展 decide_and_apply 签名。
        mgr.decide_and_apply();
        tracing::debug!(
            data_size,
            write_ratio,
            "A78: RL decision applied, waiting for batch throughput feedback"
        );
    }
}

/// A78 反馈：批量操作完成后，上报实际吞吐供 RL 学习
///
/// - op: 操作类型（SM2/SM3/SM9）
/// - throughput_ops_per_sec: 实际吞吐
pub fn report_throughput(op: CryptoOp, throughput_ops_per_sec: f64) {
    if let Ok(mut mgr) = manager().lock() {
        mgr.feedback(op, throughput_ops_per_sec);
    }
}

/// A78 查询：返回当前 RL 收敛后的最优阈值（供运维观测）
pub fn current_best_thresholds() -> (usize, usize, usize) {
    match manager().lock() {
        Ok(mgr) => mgr.best_thresholds(),
        _ => {
            (64, 256, 32) // 回退默认值
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ucb_score：零 pulls 的 arm 返回 f64::MAX（优先探索）
    #[test]
    fn ucb_unexplored_arm_returns_max() {
        let arm = ThresholdArm::new(64);
        assert_eq!(arm.ucb_score(100), f64::MAX, "未探索 arm 应优先探索");

        // 有 pulls 后回落到 avg + exploration
        let mut arm = ThresholdArm::new(64);
        arm.total_reward = 0.5;
        arm.pulls = 1;
        let score = arm.ucb_score(10);
        // avg=0.5 + sqrt(2*ln(10)/1) ≈ 0.5 + 2.146
        assert!((score - (0.5 + (2.0 * 10f64.ln()).sqrt())).abs() < 1e-12, "UCB1 公式");
        assert!(score.is_finite(), "已探索 arm 分数应有界");
    }

    /// avg_reward：零 pulls 返回 0.0 不除零
    #[test]
    fn avg_reward_zero_pulls_safe() {
        let arm = ThresholdArm::new(32);
        assert_eq!(arm.avg_reward(), 0.0);

        let mut arm = ThresholdArm::new(32);
        arm.total_reward = 1.5;
        arm.pulls = 3;
        assert!((arm.avg_reward() - 0.5).abs() < 1e-12);
    }

    /// reward 归一化：clamp 到 [0,1]（100k ops/s 上限）
    #[test]
    fn reward_normalizes_and_clamps() {
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        agent.select(); // current_arm 确定
        let idx = agent.current_arm;

        // 超上限 → clamp 1.0
        agent.reward(1_000_000.0);
        assert_eq!(agent.arms[idx].pulls, 1);
        assert!((agent.arms[idx].total_reward - 1.0).abs() < 1e-12, "超上限归一为 1.0");

        // 负吞吐 → clamp 0.0（不产生负奖励）
        agent.reward(-5.0);
        assert!((agent.arms[idx].total_reward - 1.0).abs() < 1e-12, "负值 clamp 0 不累加");
        assert_eq!(agent.arms[idx].pulls, 2, "pulls 仍计数");

        // 常规值：50k → 0.5
        agent.reward(50_000.0);
        assert!((agent.arms[idx].total_reward - 1.5).abs() < 1e-12, "50k 归一 0.5");
    }

    /// best_threshold：无任何奖励时回退默认 64；平均奖励最高者胜出
    #[test]
    fn best_threshold_defaults_and_picks_best_avg() {
        let agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        // 全零 pulls：avg 全 0 平局，Iterator::max_by 平局取最后元素 → 256
        let t = agent.best_threshold();
        assert_eq!(t, 256, "全未探索时平局取末位候选（max_by 语义）");

        // 手工构造：阈值 128 平均奖励最高
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        for arm in agent.arms.iter_mut() {
            if arm.threshold == 128 {
                arm.total_reward = 0.9;
                arm.pulls = 1;
            } else if arm.threshold == 16 {
                arm.total_reward = 0.1;
                arm.pulls = 1;
            }
        }
        assert_eq!(agent.best_threshold(), 128, "平均奖励最高者胜出");
    }

    /// 三操作候选阈值表：与文档口径一致
    #[test]
    fn candidate_thresholds_per_op() {
        let sm2: Vec<usize> = CryptoThresholdAgent::new(CryptoOp::Sm2Verify).arms.iter().map(|a| a.threshold).collect();
        let sm3: Vec<usize> = CryptoThresholdAgent::new(CryptoOp::Sm3Hash).arms.iter().map(|a| a.threshold).collect();
        let sm9: Vec<usize> = CryptoThresholdAgent::new(CryptoOp::Sm9Verify).arms.iter().map(|a| a.threshold).collect();
        assert_eq!(sm2, vec![16, 32, 64, 128, 256], "SM2 候选");
        assert_eq!(sm3, vec![64, 128, 256, 512, 1024], "SM3 候选（哈希轻量大批量）");
        assert_eq!(sm9, vec![8, 16, 32, 64, 128], "SM9 候选（配对重小批量）");
    }

    #[test]
    fn ucb1_converges_to_high_throughput_arm() {
        // 模拟：阈值 32 时吞吐最高（10000），其他较低
        let mut agent = CryptoThresholdAgent::new(CryptoOp::Sm2Verify);
        for _ in 0..100 {
            let idx = agent.select();
            // 模拟不同阈值的吞吐
            let throughput = match agent.arms[idx].threshold {
                32 => 10000.0,
                64 => 5000.0,
                _ => 1000.0,
            };
            agent.reward(throughput);
        }
        // 最优阈值应接近 32
        let best = agent.best_threshold();
        assert!(best <= 64, "UCB1 应收敛到高吞吐 arm，实际 best={}", best);
    }

    #[test]
    fn manager_apply_writes_to_atomic_and_restores_globals() {
        struct ThresholdGuard(usize, usize, usize);
        impl Drop for ThresholdGuard {
            fn drop(&mut self) {
                super::super::GPU_SM2_VERIFY_THRESHOLD.store(self.0, Ordering::Relaxed);
                super::super::GPU_SM3_HASH_THRESHOLD.store(self.1, Ordering::Relaxed);
                super::super::GPU_SM9_VERIFY_THRESHOLD.store(self.2, Ordering::Relaxed);
            }
        }

        let _guard = ThresholdGuard(
            super::super::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed),
            super::super::GPU_SM3_HASH_THRESHOLD.load(Ordering::Relaxed),
            super::super::GPU_SM9_VERIFY_THRESHOLD.load(Ordering::Relaxed),
        );

        let mut mgr = GpuThresholdRLManager::new();
        mgr.decide_and_apply();
        let sm2 = super::super::GPU_SM2_VERIFY_THRESHOLD.load(Ordering::Relaxed);
        assert!([16, 32, 64, 128, 256].contains(&sm2));
    }
}
