/// SVFusion — CPU-GPU-Disk 协同实时向量搜索模块 (VLDB 2026)
///
/// 模块拆分为：
/// - `types`: 配置、统计和枚举类型
/// - `engine`: SVFusionEngine 核心实现
mod types;
mod engine;

pub use types::{Device, SVFusionConfig, SVFusionStats};
pub use engine::SVFusionEngine;
