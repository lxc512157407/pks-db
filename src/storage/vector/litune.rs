/// LITune — RL 自动调参索引优化器 (PACMMOD 2025)
///
/// 核心思想：
/// 用 Deep RL (DRL) 自动调优向量索引参数（ef_search, M, nprobe 等），
/// 不需要人工经验，不需要大量训练数据。
///
/// 实现方式：
/// 1. 状态空间：当前参数 + 最近查询性能指标（延迟、召回率）
/// 2. 动作空间：增大/减小/保持每个参数
/// 3. 奖励函数：recall / latency 加权组合
/// 4. 策略：Q-learning + epsilon-greedy 探索
///
/// 优势：
/// - 用户零调参，数据库自优化
/// - 嵌入式也能跑（纯数值计算，不依赖 LLM）
/// - 在线学习，持续适应数据分布变化
use std::collections::HashMap;

/// 可调参数类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TunableParam {
    /// HNSW ef_search（搜索宽度）
    EfSearch,
    /// HNSW M（每层最大连接数）
    M,
    /// IVF nprobe（搜索时扫描的聚类数）
    Nprobe,
    /// PQ m（子空间数量）
    PqM,
}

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

/// 参数范围
#[derive(Debug, Clone)]
pub struct ParamRange {
    pub min: usize,
    pub max: usize,
    pub step: usize,
}

/// 查询性能观测值
#[derive(Debug, Clone)]
pub struct QueryObservation {
    /// 平均延迟（微秒）
    pub latency_us: f32,
    /// 召回率（0.0~1.0）
    pub recall: f32,
    /// 查询数量
    pub query_count: usize,
}

/// LITune 配置
#[derive(Debug, Clone)]
pub struct LiTuneConfig {
    /// 学习率
    pub learning_rate: f32,
    /// 折扣因子（未来奖励的权重）
    pub discount_factor: f32,
    /// 初始探索率
    pub initial_epsilon: f32,
    /// 探索率衰减
    pub epsilon_decay: f32,
    /// 最小探索率
    pub min_epsilon: f32,
    /// recall 权重（0.0~1.0，越大越重视召回率）
    pub recall_weight: f32,
    /// 延迟权重
    pub latency_weight: f32,
    /// 目标延迟（微秒），低于此值延迟不再是瓶颈
    pub target_latency_us: f32,
    /// 参数范围
    pub param_ranges: HashMap<TunableParam, ParamRange>,
}

impl Default for LiTuneConfig {
    fn default() -> Self {
        let mut param_ranges = HashMap::new();
        param_ranges.insert(
            TunableParam::EfSearch,
            ParamRange {
                min: 10,
                max: 500,
                step: 10,
            },
        );
        param_ranges.insert(
            TunableParam::M,
            ParamRange {
                min: 4,
                max: 64,
                step: 4,
            },
        );
        param_ranges.insert(
            TunableParam::Nprobe,
            ParamRange {
                min: 1,
                max: 64,
                step: 1,
            },
        );

        Self {
            learning_rate: 0.1,
            discount_factor: 0.95,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
            min_epsilon: 0.05,
            recall_weight: 0.7,
            latency_weight: 0.3,
            target_latency_us: 100.0,
            param_ranges,
        }
    }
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
    config: LiTuneConfig,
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
    reward_history: Vec<f32>,
}

impl LiTuneOptimizer {
    pub fn new(config: LiTuneConfig) -> Self {
        let mut current_params = HashMap::new();
        // 默认初始参数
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
            reward_history: Vec::new(),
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

    /// 状态哈希（基于当前参数值）
    fn state_hash(&self) -> u64 {
        let mut h: u64 = 0;
        for (param, &value) in &self.current_params {
            h = h
                .wrapping_mul(31)
                .wrapping_add(*param as u64 as u64)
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
        let latency_score = 1.0 - (obs.latency_us / self.config.target_latency_us).min(1.0);
        self.config.recall_weight * recall_score + self.config.latency_weight * latency_score
    }

    /// 选择动作（epsilon-greedy 策略）
    fn select_action(&self, state: u64) -> ParamAction {
        let entry = self.q_table.get(&state);

        // 简易随机数
        let rand_val = simple_rand(self.training_steps);
        if rand_val < self.epsilon {
            // 随机探索
            match (self.training_steps % 3) as usize {
                0 => ParamAction::Increase,
                1 => ParamAction::Decrease,
                _ => ParamAction::Hold,
            }
        } else {
            // 贪心：选 Q 值最大的动作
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
        // Get next state Q values first (before mutable borrow)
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
        self.reward_history.push(reward);
        if self.reward_history.len() > 1000 {
            self.reward_history.remove(0);
        }

        // 对每个可调参数独立训练
        let state = self.state_hash();
        let params: Vec<TunableParam> = self.config.param_ranges.keys().copied().collect();
        for param in params {
            let action = self.select_action(state);
            self.apply_action(action, param);
            let next_state = self.state_hash();
            self.update_q_value(state, action, reward, next_state);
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
        // 模拟一些典型的查询观测值
        let scenarios = vec![
            QueryObservation {
                latency_us: 200.0,
                recall: 0.95,
                query_count: 100,
            }, // 高延迟高召回
            QueryObservation {
                latency_us: 50.0,
                recall: 0.70,
                query_count: 100,
            }, // 低延迟低召回
            QueryObservation {
                latency_us: 100.0,
                recall: 0.90,
                query_count: 100,
            }, // 平衡
            QueryObservation {
                latency_us: 300.0,
                recall: 0.98,
                query_count: 100,
            }, // 过度搜索
            QueryObservation {
                latency_us: 30.0,
                recall: 0.60,
                query_count: 100,
            }, // 搜索不足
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
}

/// 简易伪随机数生成器（不依赖外部 rand 库）
fn simple_rand(step: usize) -> f32 {
    let mut h = (step as u64)
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51afd7ed558ccd);
    h ^= h >> 33;
    (h as f32) / (u64::MAX as f32)
}

/// LITune 统计
#[derive(Debug, Clone)]
pub struct LiTuneStats {
    pub training_steps: usize,
    pub epsilon: f32,
    pub total_reward: f32,
    pub avg_reward: f32,
    pub q_table_size: usize,
    pub current_params: HashMap<TunableParam, usize>,
}

// ========================================================================
// DOT — 动态旋钮选择 + RFECV 剪枝 (VLDB 2025, Orange/Inria)
//
// 核心思想：
// - 数据库有数百个可调参数，但只有少数对性能有显著影响
// - 用递归特征消除（RFECV）自动识别重要参数
// - 用似然比检验（LRT）平衡探索与利用
// - 减少搜索空间 → 调参收敛更快
//
// 与 LITune 的关系：
// - LITune 搜索所有参数空间
// - DOT 先剪掉不重要的参数，再交给 LITune 搜索
// - 两阶段：DOT 剪枝 → LITune 精调
// ========================================================================

/// DOT 参数重要性评估器
#[derive(Debug, Clone)]
pub struct DotKnobSelector {
    /// 参数重要性分数
    importance_scores: HashMap<TunableParam, f32>,
    /// 每个参数的性能观测（参数值 → 延迟）
    observations: HashMap<TunableParam, Vec<(usize, f32)>>,
    /// 重要参数阈值（高于此值的参数被认为重要）
    importance_threshold: f32,
    /// 是否已完成初始评估
    evaluated: bool,
}

impl Default for DotKnobSelector {
    fn default() -> Self {
        let mut importance_scores = HashMap::new();
        let mut observations = HashMap::new();

        // 初始化所有参数（所有参数默认同等重要）
        for param in [
            TunableParam::EfSearch,
            TunableParam::M,
            TunableParam::Nprobe,
            TunableParam::PqM,
        ] {
            importance_scores.insert(param, 1.0);
            observations.insert(param, Vec::new());
        }

        Self {
            importance_scores,
            observations,
            importance_threshold: 0.1,
            evaluated: false,
        }
    }
}

impl DotKnobSelector {
    pub fn new() -> Self {
        Self::default()
    }

    /// 记录一次参数-性能观测
    pub fn record_observation(&mut self, param: TunableParam, value: usize, latency_us: f32) {
        if let Some(obs) = self.observations.get_mut(&param) {
            obs.push((value, latency_us));
            // 只保留最近 50 条
            if obs.len() > 50 {
                obs.remove(0);
            }
        }
    }

    /// RFECV：递归特征消除计算参数重要性
    ///
    /// 对每个参数，计算"改变该参数值时性能变化的方差"
    /// 方差越大 → 该参数对性能影响越大 → 越重要
    pub fn evaluate_importance(&mut self) {
        for (param, obs) in &self.observations {
            if obs.len() < 3 {
                continue;
            }

            // 计算不同参数值下的平均性能
            let mut value_groups: HashMap<usize, Vec<f32>> = HashMap::new();
            for (val, lat) in obs {
                value_groups.entry(*val).or_default().push(*lat);
            }

            // 如果只有一个值 → 无法评估重要性
            if value_groups.len() < 2 {
                continue;
            }

            // 计算组间方差（不同参数值导致的性能差异）
            let group_means: Vec<f32> = value_groups
                .values()
                .map(|lats| lats.iter().sum::<f32>() / lats.len() as f32)
                .collect();

            let overall_mean = group_means.iter().sum::<f32>() / group_means.len() as f32;
            let between_variance: f32 = group_means
                .iter()
                .map(|m| (m - overall_mean).powi(2))
                .sum::<f32>()
                / group_means.len() as f32;

            // 归一化到 [0, 1]
            self.importance_scores
                .insert(*param, between_variance.sqrt().min(1.0));
        }

        self.evaluated = true;
    }

    /// 获取重要参数列表（超过阈值的）
    pub fn important_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score > self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 获取不重要参数列表（可以忽略的）
    pub fn unimportant_params(&self) -> Vec<TunableParam> {
        self.importance_scores
            .iter()
            .filter(|(_, score)| **score <= self.importance_threshold)
            .map(|(param, _)| *param)
            .collect()
    }

    /// 获取参数重要性排名
    pub fn ranked_params(&self) -> Vec<(TunableParam, f32)> {
        let mut ranked: Vec<_> = self
            .importance_scores
            .iter()
            .map(|(p, s)| (*p, *s))
            .collect();
        ranked.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        ranked
    }

    /// 是否已完成评估
    pub fn is_evaluated(&self) -> bool {
        self.evaluated
    }
}
