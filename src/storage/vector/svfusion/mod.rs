//! 实现成熟度: [Partial]
mod engine;
mod engine_helpers;
/// SVFusion — CPU-GPU-Disk 协同实时向量搜索模块 (VLDB 2026)
///
/// 模块拆分为：
/// - `types`: 配置、统计和枚举类型
/// - `engine`: SVFusionEngine 核心实现
mod types;

pub use engine::SVFusionEngine;
pub use types::{SVFusionConfig, SVFusionStats};
