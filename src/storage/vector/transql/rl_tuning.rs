//! 实现成熟度: [Partial]
/// RL 自动调参模块 (DobLIX VLDB 2025)
///
/// 用 Multi-Armed Bandit (UCB1) 算法自动优化搜索参数。
/// DobLIX 在 RocksDB 中用 RL agent 动态调参，吞吐提升 1.19-2.21x。
///
/// 原理：
/// - 为每种意图维护多组候选参数（arms）
/// - 每次查询后根据结果质量（recall/延迟）计算奖励
/// - UCB1 自动平衡探索（试新参数）和利用（用好参数）
/// - 经过 N 次查询后收敛到最优参数
use std::collections::HashMap;

use super::intent::QueryIntent;

/// 参数候选（一个 arm）
#[derive(Debug, Clone)]
pub(crate) struct ParamArm {
    /// ef 搜索宽度倍率
    pub(crate) ef_multiplier: f32,
    /// nprobe 探测数量倍率
    pub(crate) nprobe_multiplier: f32,
    /// 累计奖励
    pub(crate) total_reward: f32,
    /// 被选次数
    pub(crate) pulls: u32,
}

impl ParamArm {
    /// 创建新的参数候选
    pub(crate) fn new(ef: f32, nprobe: f32) -> Self {
        Self {
            ef_multiplier: ef,
            nprobe_multiplier: nprobe,
            total_reward: 0.0,
            pulls: 0,
        }
    }

    /// UCB1 分数 = 平均奖励 + sqrt(2 * ln(total) / pulls)
    pub(crate) fn ucb_score(&self, total_pulls: u32) -> f32 {
        if self.pulls == 0 {
            return f32::MAX; // 未尝试过的 arm 优先探索
        }
        let avg = self.total_reward / self.pulls as f32;
        let exploration = (2.0 * (total_pulls as f32).ln() / self.pulls as f32).sqrt();
        avg + exploration
    }

    /// 平均奖励
    pub(crate) fn avg_reward(&self) -> f32 {
        if self.pulls == 0 {
            0.0
        } else {
            self.total_reward / self.pulls as f32
        }
    }
}

/// RL 自动调参 Agent
///
/// 为每种查询意图维护一组候选参数，通过 UCB1 自动选择最优参数。
pub struct RLTuningAgent {
    /// 每种意图的候选参数组
    pub(crate) arms: HashMap<QueryIntent, Vec<ParamArm>>,
    /// 总查询次数
    pub(crate) total_pulls: u32,
}

impl RLTuningAgent {
    /// 创建 RL 自动调参 Agent，初始化各意图的候选参数
    pub(crate) fn new() -> Self {
        let mut arms = HashMap::new();

        // Exact 意图：低 ef 快速搜索
        arms.insert(
            QueryIntent::Exact,
            vec![
                ParamArm::new(0.3, 0.3),
                ParamArm::new(0.5, 0.5),
                ParamArm::new(0.7, 0.7),
                ParamArm::new(1.0, 1.0),
            ],
        );

        // Fuzzy 意图：中等 ef
        arms.insert(
            QueryIntent::Fuzzy,
            vec![
                ParamArm::new(0.8, 0.8),
                ParamArm::new(1.0, 1.0),
                ParamArm::new(1.2, 1.2),
                ParamArm::new(1.5, 1.5),
            ],
        );

        // Exploratory 意图：高 ef 精确搜索
        arms.insert(
            QueryIntent::Exploratory,
            vec![
                ParamArm::new(1.5, 1.5),
                ParamArm::new(2.0, 2.0),
                ParamArm::new(2.5, 2.5),
                ParamArm::new(3.0, 3.0),
            ],
        );

        Self {
            arms,
            total_pulls: 0,
        }
    }

    /// 用 UCB1 选择最优参数
    ///
    /// 返回 (ef_multiplier, nprobe_multiplier, arm_index)
    pub(crate) fn select(&mut self, intent: QueryIntent) -> (f32, f32, usize) {
        self.total_pulls += 1;
        let arms = self.arms.get(&intent).unwrap_or_else(|| {
            static DEFAULT: std::sync::OnceLock<Vec<ParamArm>> = std::sync::OnceLock::new();
            DEFAULT.get_or_init(|| vec![ParamArm::new(1.0, 1.0)])
        });

        let best_idx = arms
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| {
                a.ucb_score(self.total_pulls)
                    .partial_cmp(&b.ucb_score(self.total_pulls))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i)
            .unwrap_or(0);

        let arm = &arms[best_idx];
        (arm.ef_multiplier, arm.nprobe_multiplier, best_idx)
    }

    /// 反馈搜索结果质量（用于更新 arm 奖励）
    ///
    /// reward: 0.0~1.0，综合 recall 和延迟
    ///   - recall 高 + 延迟低 → reward 接近 1.0
    ///   - recall 低或延迟高 → reward 接近 0.0
    pub(crate) fn feedback(&mut self, intent: QueryIntent, arm_idx: usize, reward: f32) {
        if let Some(arms) = self.arms.get_mut(&intent)
            && let Some(arm) = arms.get_mut(arm_idx)
        {
            arm.total_reward += reward;
            arm.pulls += 1;
        }
    }

    /// A12: 提升探索率 — 漂移检测到参数需调整时，
    /// 重置所有 arm 的 pulls 计数（保留奖励历史），
    /// 让 UCB1 重新探索各参数候选。
    pub(crate) fn boost_exploration(&mut self) {
        for arms in self.arms.values_mut() {
            for arm in arms.iter_mut() {
                // 保留奖励值但重置 pulls，让探索项变大
                // 奖励历史不变，avg_reward 会因为 pulls 变小而放大波动
                if arm.pulls > 1 {
                    arm.pulls = (arm.pulls / 2).max(1); // 减半但不归零
                }
            }
        }
        self.total_pulls /= 2;
        tracing::info!("A12: RL agent exploration rate increased (pulls halved)");
    }

    /// 获取当前每种意图的最优参数
    ///
    /// 返回 (ef_multiplier, nprobe_multiplier)
    pub(crate) fn best_params(&self, intent: QueryIntent) -> (f32, f32) {
        let arms = self.arms.get(&intent);
        match arms {
            Some(arms) => {
                let best = arms.iter().max_by(|a, b| {
                    a.avg_reward()
                        .partial_cmp(&b.avg_reward())
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                match best {
                    Some(arm) => (arm.ef_multiplier, arm.nprobe_multiplier),
                    None => (1.0, 1.0),
                }
            }
            None => (1.0, 1.0),
        }
    }
}
