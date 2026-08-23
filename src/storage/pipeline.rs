//! Pipeline 工作流引擎
//!
//! Pipeline 是比 Saga 更通用的操作编排机制：
//!   - Saga：顺序执行 + 失败补偿（适用于跨表事务）
//!   - Pipeline：顺序/条件/并行 + 变量传递 + 错误处理
//!
//! （Plan34 S3-b 预清：数据类型 + WhenCondition 求值器 + PipelineExecutor
//! 薄构造器已整体下沉 pks-common::pipeline_types，原位 re-export 保持
//! `crate::storage::pipeline::X` 零改动——protocol/request.rs transact 面
//! 与 executor/pipeline 执行域是主要消费者。）

pub use pks_common::pipeline_types::{
    ConditionNode, ErrorPolicy, PipelineExecutor, PipelineResult, PipelineStatus, PipelineStep,
    PipelineStepResult, RepeatPolicy, RetryPolicy, WhenCondition,
};
