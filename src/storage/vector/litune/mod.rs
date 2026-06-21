//! LITune — RL 自动调参索引优化器 (PACMMOD 2025)
//!
//! 实现成熟度: [Partial]
//!
//! 核心思想：
//! 用 Deep RL (DRL) 自动调优向量索引参数（ef_search, M, nprobe 等），
//! 不需要人工经验，不需要大量训练数据。
//!
//! 实现方式：
//! 1. 状态空间：当前参数 + 最近查询性能指标（延迟、召回率）
//! 2. 动作空间：增大/减小/保持每个参数
//! 3. 奖励函数：recall / latency 加权组合
//! 4. 策略：Q-learning + epsilon-greedy 探索
//!
//! 优势：
//! - 用户零调参，数据库自优化
//! - 嵌入式也能跑（纯数值计算，不依赖 LLM）
//! - 在线学习，持续适应数据分布变化

mod core;
mod q_learning;
mod q_learning_helpers;
mod tuning;

pub use core::{LiTuneConfig, LiTuneStats, ParamRange, QueryObservation, TunableParam};
pub use q_learning::LiTuneOptimizer;
pub use tuning::DotKnobSelector;
