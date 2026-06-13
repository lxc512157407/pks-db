/// Pipeline 工作流引擎
///
/// Pipeline 是比 Saga 更通用的操作编排机制：
///   - Saga：顺序执行 + 失败补偿（适用于跨表事务）
///   - Pipeline：顺序/条件/并行 + 变量传递 + 错误处理
///
/// DSQP v1.5 when 条件示例（JSON 结构化）：
/// ```json
/// {
///   "name": "查VIP",
///   "operation": "query",
///   "table": "vip",
///   "when": {
///     "and": [
///       {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
///       {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
///     ]
///   }
/// }
/// ```

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;

use super::pipeline_condition::WhenCondition;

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
pub enum ErrorPolicy {
    FailFast,
    Continue,
    Abort,
}

impl Default for ErrorPolicy {
    fn default() -> Self { ErrorPolicy::FailFast }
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

/// Pipeline 执行器
pub struct PipelineExecutor;

impl PipelineExecutor {
    /// 评估 when 条件（支持 JSON 结构化和旧格式字符串）
    pub fn evaluate_condition(
        condition: &WhenCondition,
        context: &HashMap<String, Value>,
    ) -> bool {
        condition.evaluate(context)
    }

    pub fn success(step_results: Vec<PipelineStepResult>) -> PipelineResult {
        let total = step_results.len();
        PipelineResult {
            status: PipelineStatus::Completed,
            total_steps: total,
            completed_steps: total,
            failed_step: None,
            error: None,
            error_handler_triggered: false,
            step_results,
        }
    }

    pub fn failure(
        step_results: Vec<PipelineStepResult>,
        failed_name: String,
        error: String,
        error_handler_triggered: bool,
    ) -> PipelineResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        PipelineResult {
            status: if completed > 0 {
                PipelineStatus::PartiallyCompleted
            } else {
                PipelineStatus::Failed
            },
            total_steps: step_results.len(),
            completed_steps: completed,
            failed_step: Some(failed_name),
            error: Some(error),
            error_handler_triggered,
            step_results,
        }
    }
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod pipeline_tests;
