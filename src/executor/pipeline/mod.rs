/// Pipeline/Saga 模块 - 负责处理工作流编排和事务编排
///
/// 职责：
/// 1. Saga：跨表事务编排，失败时自动补偿
/// 2. Pipeline：工作流编排，支持条件路由、重试、错误处理

mod saga_ops;
mod pipeline_ops;
mod pipeline_parallel;
mod pipeline_serial;
mod pipeline_result;

pub use saga_ops::*;
pub use pipeline_ops::*;
