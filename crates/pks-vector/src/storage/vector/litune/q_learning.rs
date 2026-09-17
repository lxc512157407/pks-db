//! Q-learning 强化学习模块
//!
//! 实现成熟度: [Partial]
//!
//! 实现 LITune 的核心 RL 自动调参逻辑：
//! - LiTuneOptimizer: Q-learning 优化器主体
//! - 状态哈希、奖励计算、动作选择（epsilon-greedy）
//! - Q 值更新、参数动作应用、预热训练

use std::collections::{HashMap, VecDeque};

use super::core::{LiTuneConfig, LiTuneStats, QueryObservation, TunableParam};

/// 参数动作
#[derive(Debug, Clone, Copy)]
enum ParamAction {
    /// 增大参数
    Increase,
    /// 减小参数
    Decrease,
    /// 保持不变
    Hold,
}

/// Q-table 条目：参数状态 → 各动作的 Q 值
#[derive(Debug, Clone, Default)]
struct QEntry {
    increase_q: f32,
    decrease_q: f32,
    hold_q: f32,
}

/// LITune RL 自动调参器
pub struct LiTuneOptimizer {
    pub(super) config: LiTuneConfig,
    /// 当前参数值
    current_params: HashMap<TunableParam, usize>,
    /// Q-table：参数状态哈希 → Q 值
    q_table: HashMap<u64, QEntry>,
    /// 最近观测值
    last_observation: Option<QueryObservation>,
    /// 累计奖励
    total_reward: f32,
    /// 训练轮数
    training_steps: usize,
    /// 当前探索率
    epsilon: f32,
    /// 奖励历史（滑动窗口）
    reward_history: VecDeque<f32>,
    /// DOT 旋钮选择器：自动识别重要参数（VLDB 2025）
    dot_selector: super::tuning::DotKnobSelector,
}

impl LiTuneOptimizer {
    /// 创建新的优化器
    pub fn new(config: LiTuneConfig) -> Self {
        let mut current_params = HashMap::new();
        current_params.insert(TunableParam::EfSearch, 100);
        current_params.insert(TunableParam::M, 16);
        current_params.insert(TunableParam::Nprobe, 8);

        Self {
            epsilon: config.initial_epsilon,
            config,
            current_params,
            q_table: HashMap::new(),
            last_observation: None,
            total_reward: 0.0,
            training_steps: 0,
            reward_history: VecDeque::new(),
            dot_selector: super::tuning::DotKnobSelector::new(),
        }
    }

    /// 获取当前参数值
    pub fn get_param(&self, param: TunableParam) -> usize {
        self.current_params.get(&param).copied().unwrap_or(0)
    }

    /// 获取所有当前参数
    pub fn get_params(&self) -> &HashMap<TunableParam, usize> {
        &self.current_params
    }

    /// 设置单个参数的当前值（将经验模型推荐值注入 RL 起点）
    pub fn set_param(&mut self, param: TunableParam, value: usize) {
        if let Some(range) = self.config.param_ranges.get(&param) {
            let clamped = value.clamp(range.min, range.max);
            self.current_params.insert(param, clamped);
        } else {
            self.current_params.insert(param, value);
        }
    }

    /// 状态哈希（基于当前参数值）
    fn state_hash(&self) -> u64 {
        let mut h: u64 = 0;
        for (param, &value) in &self.current_params {
            h = h
                .wrapping_mul(31)
                .wrapping_add(*param as u64)
                .wrapping_add(value as u64);
        }
        h
    }

    /// 计算奖励
    ///
    /// R = recall_weight * recall + latency_weight * latency_score
    /// 其中 latency_score = 1.0 - min(latency / target_latency, 1.0)
    fn compute_reward(&self, obs: &QueryObservation) -> f32 {
        let recall_score = obs.recall;
        // BugHunt-12 FIX: target_latency_us=0 时 latency/0.0=NaN，
        // 导致 reward 为 NaN，污染 Q-table 全部后续训练。
        // 修正：target_latency=0 时 latency_score 直接取 1.0（latency 已是最优）。
        let latency_score = if self.config.target_latency_us > 0.0 {
            1.0 - (obs.latency_us / self.config.target_latency_us).min(1.0)
        } else {
            1.0
        };
        self.config.recall_weight * recall_score + self.config.latency_weight * latency_score
    }

    /// 选择动作（epsilon-greedy 策略）
    fn select_action(&self, state: u64) -> ParamAction {
        let entry = self.q_table.get(&state);

        let rand_val = super::q_learning_helpers::simple_rand(self.training_steps);
        if rand_val < self.epsilon {
            match self.training_steps % 3 {
                0 => ParamAction::Increase,
                1 => ParamAction::Decrease,
                _ => ParamAction::Hold,
            }
        } else {
            let entry = entry.cloned().unwrap_or_default();
            let max_q = entry.increase_q.max(entry.decrease_q).max(entry.hold_q);
            if entry.hold_q == max_q {
                ParamAction::Hold
            } else if entry.increase_q == max_q {
                ParamAction::Increase
            } else {
                ParamAction::Decrease
            }
        }
    }

    /// 更新 Q 值
    fn update_q_value(&mut self, state: u64, action: ParamAction, reward: f32, next_state: u64) {
        let max_next_q = self
            .q_table
            .get(&next_state)
            .map(|e| e.increase_q.max(e.decrease_q).max(e.hold_q))
            .unwrap_or(0.0);

        let entry = self.q_table.entry(state).or_default();
        let old_q = match action {
            ParamAction::Increase => &mut entry.increase_q,
            ParamAction::Decrease => &mut entry.decrease_q,
            ParamAction::Hold => &mut entry.hold_q,
        };

        let lr = self.config.learning_rate;
        let gamma = self.config.discount_factor;
        *old_q = *old_q + lr * (reward + gamma * max_next_q - *old_q);
    }

    /// 应用动作到参数
    fn apply_action(&mut self, action: ParamAction, param: TunableParam) {
        let range = match self.config.param_ranges.get(&param) {
            Some(r) => r,
            None => return,
        };
        let current = self.current_params.entry(param).or_insert(range.min);
        match action {
            ParamAction::Increase => {
                *current = (*current + range.step).min(range.max);
            }
            ParamAction::Decrease => {
                *current = current.saturating_sub(range.step).max(range.min);
            }
            ParamAction::Hold => {}
        }
    }

    /// 反馈查询性能，触发一轮 RL 训练
    ///
    /// 调用方式：每次执行一批查询后调用此方法
    pub fn observe_and_update(&mut self, observation: QueryObservation) {
        let reward = self.compute_reward(&observation);
        self.total_reward += reward;
        self.reward_history.push_back(reward);
        if self.reward_history.len() > 1000 {
            self.reward_history.pop_front();
        }

        // DOT: 记录每个参数的当前值与延迟观测
        for (param, value) in &self.current_params {
            self.dot_selector
                .record_observation(*param, *value, observation.latency_us);
        }
        // 每 10 步重新评估一次参数重要性
        if self.training_steps.is_multiple_of(10) {
            self.dot_selector.evaluate_importance();
        }

        // DOT 剪枝：只调整重要参数，跳过不重要参数以加速收敛
        let important: std::collections::HashSet<TunableParam> =
            self.dot_selector.important_params().into_iter().collect();

        // 记录被 DOT 剪枝跳过的不重要参数（VLDB 2025）
        if self.dot_selector.is_evaluated() {
            let skipped = self.dot_selector.unimportant_params();
            if !skipped.is_empty() {
                tracing::debug!(
                    step = self.training_steps,
                    skipped = ?skipped,
                    "DOT pruning: skipping unimportant parameters to speed up convergence"
                );
            }
        }

        // 对每个可调参数独立训练（DOT 剪枝后）
        let state = self.state_hash();
        let params: Vec<TunableParam> = self.config.param_ranges.keys().copied().collect();
        for param in params {
            // 初始阶段（未评估）或参数重要时才调整
            if !self.dot_selector.is_evaluated() || important.contains(&param) {
                let action = self.select_action(state);
                self.apply_action(action, param);
                let next_state = self.state_hash();
                self.update_q_value(state, action, reward, next_state);
            }
        }

        // 衰减探索率
        self.epsilon = (self.epsilon * self.config.epsilon_decay).max(self.config.min_epsilon);
        self.training_steps += 1;
        self.last_observation = Some(observation);
    }

    /// 快速优化：批量模拟训练（不需要真实查询）
    ///
    /// 使用先验知识初始化 Q-table，加速收敛
    pub fn warmup(&mut self, n_steps: usize) {
        let scenarios = [
            QueryObservation {
                latency_us: 200.0,
                recall: 0.95,
                query_count: 100,
            },
            QueryObservation {
                latency_us: 50.0,
                recall: 0.70,
                query_count: 100,
            },
            QueryObservation {
                latency_us: 100.0,
                recall: 0.90,
                query_count: 100,
            },
            QueryObservation {
                latency_us: 300.0,
                recall: 0.98,
                query_count: 100,
            },
            QueryObservation {
                latency_us: 30.0,
                recall: 0.60,
                query_count: 100,
            },
        ];

        for i in 0..n_steps {
            let obs = scenarios[i % scenarios.len()].clone();
            self.observe_and_update(obs);
        }
    }

    /// 获取优化器统计
    pub fn stats(&self) -> LiTuneStats {
        LiTuneStats {
            training_steps: self.training_steps,
            epsilon: self.epsilon,
            total_reward: self.total_reward,
            avg_reward: if self.reward_history.is_empty() {
                0.0
            } else {
                self.reward_history.iter().sum::<f32>() / self.reward_history.len() as f32
            },
            q_table_size: self.q_table.len(),
            current_params: self.current_params.clone(),
        }
    }

    /// 获取 DOT 参数重要性排名（VLDB 2025）
    pub fn param_importance(&self) -> Vec<(TunableParam, f32)> {
        self.dot_selector.ranked_params()
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 20：litune/q_learning.rs 首覆盖——Q 学习调优器训练闭环。

    use super::*;
    use super::super::core::{QueryObservation, TunableParam};

    fn obs(latency_us: f32, recall: f32) -> QueryObservation {
        QueryObservation { latency_us, recall, query_count: 10 }
    }

    #[test]
    fn initial_params_defaults() {
        let opt = LiTuneOptimizer::new(LiTuneConfig::default());
        assert_eq!(opt.get_param(TunableParam::EfSearch), 100);
        assert_eq!(opt.get_param(TunableParam::M), 16);
        assert_eq!(opt.get_param(TunableParam::Nprobe), 8);
        assert_eq!(opt.get_param(TunableParam::PqM), 0, "未初始化参数返回 0");
    }

    #[test]
    fn set_param_clamps_to_range() {
        let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
        opt.set_param(TunableParam::EfSearch, 999999); // 超 max=500
        assert_eq!(opt.get_param(TunableParam::EfSearch), 500, "钳位到上限");
        opt.set_param(TunableParam::EfSearch, 1); // 低于 min=10
        assert_eq!(opt.get_param(TunableParam::EfSearch), 10, "钳位到下限");
        opt.set_param(TunableParam::EfSearch, 200);
        assert_eq!(opt.get_param(TunableParam::EfSearch), 200);
    }

    #[test]
    fn training_accumulates_reward_and_steps() {
        let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
        let s0 = opt.stats();
        assert_eq!(s0.training_steps, 0);

        for i in 0..20 {
            opt.observe_and_update(obs(50.0 + i as f32, 0.9));
        }
        let s1 = opt.stats();
        assert_eq!(s1.training_steps, 20, "每观测一步训练");
        assert!(s1.total_reward > 0.0, "正奖励累计");
        assert!(s1.q_table_size > 0, "Q 表有条目");
    }

    #[test]
    fn epsilon_decays_but_floored() {
        let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
        for _ in 0..500 {
            opt.observe_and_update(obs(80.0, 0.85));
        }
        let s = opt.stats();
        assert!(s.epsilon >= opt.config.min_epsilon, "衰减不低于下限：{}", s.epsilon);
        assert!(s.epsilon <= opt.config.initial_epsilon, "单调不增");
    }

    #[test]
    fn zero_target_latency_no_nan_reward() {
        // BugHunt-12 FIX 回归锚：target_latency_us=0 时 reward 不得 NaN
        let mut cfg = LiTuneConfig::default();
        cfg.target_latency_us = 0.0;
        let mut opt = LiTuneOptimizer::new(cfg);
        for _ in 0..10 {
            opt.observe_and_update(obs(123.0, 0.8));
        }
        let s = opt.stats();
        assert!(s.total_reward.is_finite(), "零延迟目标下奖励有限（BugHunt-12）");
        assert!(s.avg_reward.is_finite());
    }

    #[test]
    fn warmup_populates_q_table() {
        let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
        opt.warmup(30);
        let s = opt.stats();
        assert!(s.training_steps >= 30, "warmup 至少训练 30 步");
        assert!(s.q_table_size > 0);
    }

    #[test]
    fn params_stay_in_range_after_training() {
        // 训练后所有参数仍在配置范围内（Increase/Decrease 不越界）
        let cfg = LiTuneConfig::default();
        let mut opt = LiTuneOptimizer::new(cfg.clone());
        for i in 0..100 {
            opt.observe_and_update(obs(30.0 + (i % 50) as f32, 0.7 + (i % 3) as f32 * 0.1));
        }
        for (param, range) in &cfg.param_ranges {
            let v = opt.get_param(*param);
            assert!(
                range.min <= v && v <= range.max,
                "{param:?}={v} 越界 [{}, {}]",
                range.min, range.max
            );
        }
    }

    #[test]
    fn param_importance_ranked() {
        let mut opt = LiTuneOptimizer::new(LiTuneConfig::default());
        opt.warmup(20);
        let imp = opt.param_importance();
        assert!(!imp.is_empty(), "重要性排名非空");
        // 至少包含已初始化的参数之一
        assert!(imp.iter().any(|(p, _)| *p == TunableParam::EfSearch || *p == TunableParam::M || *p == TunableParam::Nprobe));
    }
}
