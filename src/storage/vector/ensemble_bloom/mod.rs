//! Ensemble Learned Bloom Filter + Lethe 可塑性持续学习
//!
//! 实现成熟度: [Partial]
//!
//! - Ensemble Learned Bloom Filter (ICML 2025): 多个小模型代替一个大模型
//! - Lethe (KDD 2026): 可塑性感知的在线持续学习，防止灾难性遗忘
//!
//! 设计原则：纯 Rust，零外部依赖，嵌入式友好

mod bloom;
mod learner;

pub use bloom::EnsembleLearnedBloomFilter;
pub use learner::LetheContinualLearner;
