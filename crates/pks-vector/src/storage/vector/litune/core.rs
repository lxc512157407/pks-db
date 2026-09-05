//! LITune 核心类型与配置定义
//!
//! 实现成熟度: [Partial]
//!
//! 定义 RL 自动调参所需的基础类型：
//! - TunableParam: 可调参数枚举（ef_search、M、nprobe、pq_m）
//! - ParamRange: 参数取值范围
//! - QueryObservation: 查询性能观测值
//! - LiTuneConfig: 优化器配置
//! - LiTuneStats: 优化器统计信息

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
            learning_rate: crate::storage::vector::learning_params::effective_litune_learning_rate(0.1),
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
