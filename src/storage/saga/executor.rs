//! Saga 执行器（编排器）
//!
//! 职责：
//!   1. 按顺序执行 steps 中的每个 DSQP 操作
//!   2. 记录每步的执行结果
//!   3. 某步失败时，逆序查找 compensations 并执行
//!   4. 返回完整的执行报告

use super::types::SagaStepResult;

/// Saga 执行器
pub struct SagaExecutor;

impl SagaExecutor {
    /// 创建 SagaResult（全部成功）
    pub fn success(step_results: Vec<SagaStepResult>) -> super::types::SagaResult {
        let total = step_results.len();
        super::types::SagaResult {
            total_steps: total,
            completed_steps: total,
            failed_step: None,
            error: None,
            compensated: false,
            step_results,
        }
    }

    /// 创建 SagaResult（失败 + 补偿）
    pub fn failure_with_compensation(
        step_results: Vec<SagaStepResult>,
        failed_name: String,
        error: String,
        compensation_results: Vec<SagaStepResult>,
    ) -> super::types::SagaResult {
        let completed = step_results.iter().filter(|r| r.success).count();
        let compensated = !compensation_results.is_empty();
        let mut all_results = step_results;
        all_results.extend(compensation_results);

        super::types::SagaResult {
            total_steps: all_results.len(),
            completed_steps: completed,
            failed_step: Some(failed_name),
            error: Some(error),
            compensated,
            step_results: all_results,
        }
    }
}
