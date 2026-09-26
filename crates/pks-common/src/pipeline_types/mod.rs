//! Pipeline 线上类型（Plan34 S3-b 预清：自 src/storage/pipeline.rs 数据段 +
//! pipeline_condition.rs 全文下沉）
//!
//! 纯 serde 数据契约 + 自含条件求值器（无 crate:: 依赖）；原位
//! src/storage/pipeline.rs 改 re-export shim，全库
//! `crate::storage::pipeline::PipelineStep` 等引用零改动
//! （protocol/request.rs transact 面是主要消费者）。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

/// Pipeline 步骤定义
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStep {
    /// 步骤名称（用于条件引用和变量传递）
    pub name: String,
    /// DSQP 操作类型
    pub operation: String,
    /// 目标表
    #[serde(default)]
    pub table: String,
    /// 过滤条件（支持变量插值）
    #[serde(default)]
    pub filters: HashMap<String, Value>,
    /// 操作数据（支持变量插值）
    #[serde(default)]
    pub data: HashMap<String, Value>,
    /// 条件表达式（JSON 结构化或旧格式字符串，为 None 时无条件执行）
    #[serde(default)]
    pub when: Option<WhenCondition>,
    /// 重试策略
    #[serde(default)]
    pub retry: Option<RetryPolicy>,
    /// 循环策略
    #[serde(default)]
    pub repeat: Option<RepeatPolicy>,
    /// 向量数据（可选）
    #[serde(default)]
    pub vector: Option<Vec<f32>>,
    /// 文本数据（可选）
    #[serde(default)]
    pub query_text: Option<String>,
}

/// 重试策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetryPolicy {
    pub max_attempts: u32,
    #[serde(default)]
    pub delay_ms: u64,
}

/// 循环策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepeatPolicy {
    pub max: u32,
    #[serde(default)]
    pub until: Option<String>,
}

/// 错误处理策略
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum ErrorPolicy {
    #[default]
    FailFast,
    Continue,
    Abort,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineResult {
    pub status: PipelineStatus,
    pub total_steps: usize,
    pub completed_steps: usize,
    pub failed_step: Option<String>,
    pub error: Option<String>,
    pub error_handler_triggered: bool,
    pub step_results: Vec<PipelineStepResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PipelineStatus {
    Completed,
    Failed,
    PartiallyCompleted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineStepResult {
    pub name: String,
    pub success: bool,
    pub skipped: bool,
    pub rows_affected: u64,
    pub attempts: u32,
    pub error: Option<String>,
    #[serde(default)]
    pub output: Vec<Value>,
}

/// Pipeline 执行器（薄构造器：success/failure 结果组装 + 条件求值转发）
pub struct PipelineExecutor;

mod condition;
mod executor;

pub use condition::*;
pub use executor::*;
