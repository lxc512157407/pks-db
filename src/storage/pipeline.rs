/// Pipeline 工作流引擎
///
/// Pipeline 是比 Saga 更通用的操作编排机制：
///   - Saga：顺序执行 + 失败补偿（适用于跨表事务）
///   - Pipeline：顺序/条件/循环 + 变量传递 + 错误处理（适用于 AI Agent 工作流）
///
/// 核心能力：
///   1. 有序步骤执行（每个步骤是一个 DSQP 操作）
///   2. 条件路由（基于前一步结果选择分支）
///   3. 循环支持（repeat/retry 语义）
///   4. 变量传递（步骤间数据传递，${prev.result} 引用）
///   5. 错误处理策略（fail_fast / continue / retry）
///
/// DSQP 请求示例：
/// ```json
/// {
///   "operation": "pipeline",
///   "steps": [
///     {"name": "get_user", "operation": "select", "table": "users", "filters": {"id": 1}},
///     {
///       "name": "check_balance",
///       "operation": "select",
///       "table": "accounts",
///       "filters": {"user_id": "${get_user.result[0].id}"},
///       "when": "${get_user.result[0].vip} == true"
///     },
///     {"name": "create_order", "operation": "insert", "table": "orders", "data": {"item": "book"}}
///   ],
///   "error_policy": "fail_fast",
///   "on_error": [
///     {"name": "notify_failure", "operation": "insert", "table": "logs", "data": {"msg": "pipeline failed"}}
///   ]
/// }
/// ```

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
    /// 条件表达式（为 None 或空字符串时无条件执行）
    #[serde(default)]
    pub when: Option<String>,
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
    /// 最大重试次数
    pub max_attempts: u32,
    /// 重试间隔（毫秒），目前为 0（立即重试）
    #[serde(default)]
    pub delay_ms: u64,
}

/// 循环策略
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepeatPolicy {
    /// 最大循环次数
    pub max: u32,
    /// 循环条件（可选，为空时固定循环 max 次）
    #[serde(default)]
    pub until: Option<String>,
}

/// 错误处理策略
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ErrorPolicy {
    /// 遇到错误立即停止
    FailFast,
    /// 跳过错误步骤继续执行
    Continue,
}

impl Default for ErrorPolicy {
    fn default() -> Self { ErrorPolicy::FailFast }
}

/// Pipeline 执行结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineResult {
    /// Pipeline 状态
    pub status: PipelineStatus,
    /// 总步骤数
    pub total_steps: usize,
    /// 成功步骤数
    pub completed_steps: usize,
    /// 失败步骤（如果有）
    pub failed_step: Option<String>,
    /// 失败原因
    pub error: Option<String>,
    /// 是否执行了 on_error
    pub error_handler_triggered: bool,
    /// 每步执行结果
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
    /// 步骤输出数据（用于后续步骤变量引用）
    #[serde(default)]
    pub output: Vec<Value>,
}

/// Pipeline 执行器
pub struct PipelineExecutor;

impl PipelineExecutor {
    /// 检查条件表达式是否满足（简化实现）
    ///
    /// 支持的表达式：
    ///   - "${step_name.result[0].field} == value"
    ///   - "${step_name.result[0].field} != value"
    ///   - "${step_name.rows_affected} > 0"
    ///   - 空字符串或 None → 无条件执行
    pub fn evaluate_condition(condition: &str, context: &HashMap<String, Value>) -> bool {
        if condition.is_empty() {
            return true;
        }

        // 简化条件解析：${var} == value / ${var} != value / ${var} > number
        if let Some(var_path) = Self::extract_var(condition) {
            if let Some(var_value) = Self::resolve_var(&var_path, context) {
                // 检查 == 比较
                if let Some(eq_idx) = condition.find("==") {
                    let expected = condition[eq_idx + 2..].trim();
                    return var_value == expected;
                }
                // 检查 != 比较
                if let Some(ne_idx) = condition.find("!=") {
                    let expected = condition[ne_idx + 2..].trim();
                    return var_value != expected;
                }
                // 布尔值：非空即 true
                return var_value != "null" && var_value != "false" && var_value != "0";
            }
            // 变量未找到 → 条件不满足
            return false;
        }

        // 无变量引用 → 常规布尔判断
        condition == "true"
    }

    /// 从条件表达式中提取变量路径
    fn extract_var(condition: &str) -> Option<String> {
        if condition.starts_with("${") {
            if let Some(end) = condition.find('}') {
                return Some(condition[2..end].to_string());
            }
        }
        None
    }

    /// 将 Value 转换为无引号字符串（JSON 字符串去除引号）
    fn value_to_string(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        }
    }

    /// 解析变量路径（简化版）
    fn resolve_var(path: &str, context: &HashMap<String, Value>) -> Option<String> {
        // 格式: "step_name.result[0].field" 或 "step_name.rows_affected"
        let parts: Vec<&str> = path.splitn(2, '.').collect();
        if parts.len() < 2 {
            return None;
        }

        let step_name = parts[0];
        let field_path = parts[1];

        if let Some(step_data) = context.get(step_name) {
            if field_path == "rows_affected" {
                return step_data.get("rows_affected").map(|v| Self::value_to_string(v));
            }
            if field_path == "success" {
                return step_data.get("success").map(|v| Self::value_to_string(v));
            }
            if field_path.starts_with("result[") {
                // result[0].field
                if let Some(idx_end) = field_path.find(']') {
                    let idx_str = &field_path[7..idx_end];
                    if let Ok(_idx) = idx_str.parse::<usize>() {
                        let rest = if field_path.len() > idx_end + 1 {
                            &field_path[idx_end + 2..] // skip "]."
                        } else {
                            ""
                        };
                        if let Some(results) = step_data.get("output").and_then(|v| v.as_array()) {
                            if let Some(first) = results.first() {
                                if rest.is_empty() {
                                    return Some(Self::value_to_string(first));
                                }
                                if let Some(val) = first.get(rest) {
                                    return Some(Self::value_to_string(val));
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    /// 创建成功结果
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

    /// 创建失败结果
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

