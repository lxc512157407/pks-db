/// Pipeline 工作流编排模块
///
/// 职责：
/// 1. Pipeline 工作流编排（完整实现，含 ErrorPolicy/Retry/on_error）
/// 2. PipelineResult 数据转换

use super::super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::pipeline::{
    self as pipe, ErrorPolicy, PipelineExecutor, PipelineStatus, PipelineStepResult,
};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// Pipeline 工作流编排（完整实现，含 ErrorPolicy/Retry/on_error）
    pub fn execute_pipeline(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        // 支持串行(steps 数组)和并行(steps Map)两种模式
        let has_serial = !req.pipeline_steps.is_empty();
        let has_parallel = req.pipeline_steps_parallel.is_some();
        if !has_serial && !has_parallel && req.on_error.is_empty() {
            return Err(PksError::ValidationError("pipeline 步骤不能为空".into()));
        }

        // §10.3.4: 批量操作步数上限
        const MAX_BATCH_STEPS: usize = 20;
        let total_steps = req.pipeline_steps.len()
            + req.pipeline_steps_parallel.as_ref().map(|m| m.len()).unwrap_or(0);
        if total_steps > MAX_BATCH_STEPS {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "批量操作步数 {} 超过上限 {}",
                    total_steps, MAX_BATCH_STEPS
                )),
                error_code: Some(crate::protocol::DsqpErrorCode::BatchLimitExceeded),
                retryable: Some(false),
                ..Default::default()
            });
        }

        // 并行步骤：真正并行执行（std::thread::scope）
        if has_parallel {
            let parallel_steps: Vec<_> = req
                .pipeline_steps_parallel
                .as_ref()
                .map(|m| m.values().cloned().collect::<Vec<_>>())
                .unwrap_or_default();

            let policy = req
                .error_policy
                .as_deref()
                .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
                .unwrap_or(pipe::ErrorPolicy::FailFast);

            // 并行执行所有步骤
            let results: Vec<PipelineStepResult> = std::thread::scope(|s| {
                let handles: Vec<_> = parallel_steps
                    .iter()
                    .map(|step| {
                        s.spawn(move || {
                            // 条件检查（并行模式下 context 为空，不支持跨步骤条件依赖）
                            if let Some(ref cond) = step.when {
                                let empty_ctx = HashMap::new();
                                if !PipelineExecutor::evaluate_condition(cond, &empty_ctx) {
                                    return PipelineStepResult {
                                        name: step.name.clone(),
                                        success: false,
                                        skipped: true,
                                        rows_affected: 0,
                                        attempts: 0,
                                        error: None,
                                        output: vec![],
                                    };
                                }
                            }

                            let step_req = DsqpRequest {
                                operation: Self::parse_operation(&step.operation),
                                table: step.table.clone(),
                                data: serde_json::Value::Object(
                                    step.data.clone().into_iter().collect(),
                                ),
                                filters: step.filters.clone(),
                                ..Default::default()
                            };

                            let max_attempts =
                                step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
                            for attempt in 0..max_attempts {
                                match self.execute(&step_req) {
                                    Ok(resp) => {
                                        let output: Vec<serde_json::Value> =
                                            resp.data.iter().map(|row| json!(row)).collect();
                                        return PipelineStepResult {
                                            name: step.name.clone(),
                                            success: true,
                                            skipped: false,
                                            rows_affected: resp.total.unwrap_or(0),
                                            attempts: attempt + 1,
                                            error: None,
                                            output,
                                        };
                                    }
                                    Err(e) => {
                                        if attempt + 1 >= max_attempts {
                                            return PipelineStepResult {
                                                name: step.name.clone(),
                                                success: false,
                                                skipped: false,
                                                rows_affected: 0,
                                                attempts: attempt + 1,
                                                error: Some(e.to_string()),
                                                output: vec![],
                                            };
                                        }
                                    }
                                }
                            }
                            unreachable!()
                        })
                    })
                    .collect();

                handles
                    .into_iter()
                    .flat_map(|h| h.join().ok())
                    .collect()
            });

            // 检查并行结果
            let has_failure = results.iter().any(|r| !r.success && !r.skipped);
            let step_results = results;

            if has_failure && policy != ErrorPolicy::Continue {
                let failed: Vec<_> = step_results
                    .iter()
                    .filter(|r| !r.success && !r.skipped)
                    .collect();
                let failed_name = failed.first().map(|r| r.name.clone()).unwrap_or_default();
                let failed_error = failed
                    .first()
                    .and_then(|r| r.error.clone())
                    .unwrap_or_else(|| "parallel step failed".into());

                let result = PipelineExecutor::failure(
                    step_results,
                    failed_name,
                    failed_error,
                    false,
                );

                return Ok(DsqpResponse {
                    status: "error".into(),
                    data: vec![Self::pipeline_result_to_data(&result)],
                    total: Some(1),
                    operation: "pipeline".into(),
                    table: req.table.clone(),
                    error: result.error.clone(),
                    error_code: Some(DsqpErrorCode::TransactionConflict),
                    ..Default::default()
                });
            }

            let result = PipelineExecutor::success(step_results);
            return Ok(DsqpResponse {
                status: "success".into(),
                data: vec![Self::pipeline_result_to_data(&result)],
                total: Some(1),
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: None,
                error_code: None,
                ..Default::default()
            });
        }

        // 串行步骤
        let all_steps = req.pipeline_steps.clone();

        let policy = req
            .error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast);

        let mut step_results = Vec::new();
        let mut context: HashMap<String, serde_json::Value> = HashMap::new();
        // 追踪已成功执行的步骤（用于 Abort 回滚）
        let mut completed_steps: Vec<(usize, &pipe::PipelineStep)> = Vec::new();

        for (step_idx, step) in all_steps.iter().enumerate() {
            // 条件检查
            if let Some(ref cond) = step.when {
                if !PipelineExecutor::evaluate_condition(cond, &context) {
                    step_results.push(PipelineStepResult {
                        name: step.name.clone(),
                        success: false,
                        skipped: true,
                        rows_affected: 0,
                        attempts: 0,
                        error: None,
                        output: vec![],
                    });
                    continue;
                }
            }

            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            // 执行（含重试）
            let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
            let mut attempts = 0;
            let mut last_error = None;

            for _ in 0..max_attempts {
                attempts += 1;
                match self.execute(&step_req) {
                    Ok(resp) => {
                        let output: Vec<serde_json::Value> =
                            resp.data.iter().map(|row| json!(row)).collect();

                        let step_result = PipelineStepResult {
                            name: step.name.clone(),
                            success: true,
                            skipped: false,
                            rows_affected: resp.total.unwrap_or(0),
                            attempts,
                            error: None,
                            output: output.clone(),
                        };

                        context.insert(
                            step.name.clone(),
                            json!({
                                "success": true,
                                "rows_affected": resp.total.unwrap_or(0),
                                "output": output,
                            }),
                        );

                        step_results.push(step_result);
                        completed_steps.push((step_idx, step));
                        last_error = None;
                        break;
                    }
                    Err(e) => {
                        last_error = Some(e.to_string());
                    }
                }
            }

            // 检查是否失败
            if let Some(error) = last_error {
                let step_result = PipelineStepResult {
                    name: step.name.clone(),
                    success: false,
                    skipped: false,
                    rows_affected: 0,
                    attempts,
                    error: Some(error.clone()),
                    output: vec![],
                };

                context.insert(
                    step.name.clone(),
                    json!({
                        "success": false,
                        "error": error,
                    }),
                );

                step_results.push(step_result);

                if policy == ErrorPolicy::FailFast {
                    // 执行 on_error 处理器
                    let mut error_triggered = false;
                    for error_step in &req.on_error {
                        let error_req = DsqpRequest {
                            operation: Self::parse_operation(&error_step.operation),
                            table: error_step.table.clone(),
                            data: serde_json::Value::Object(
                                error_step.data.clone().into_iter().collect(),
                            ),
                            filters: error_step.filters.clone(),
                            ..Default::default()
                        };
                        if self.execute(&error_req).is_ok() {
                            error_triggered = true;
                        }
                    }

                    let result = PipelineExecutor::failure(
                        step_results,
                        step.name.clone(),
                        error,
                        error_triggered,
                    );

                    return Ok(DsqpResponse {
                        status: "error".into(),
                        data: vec![Self::pipeline_result_to_data(&result)],
                        total: Some(1),
                        operation: "pipeline".into(),
                        table: req.table.clone(),
                        error: result.error.clone(),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                        ..Default::default()
                    });
                }

                // Abort 策略：回滚已成功执行的步骤（逆序执行补偿操作）
                if policy == ErrorPolicy::Abort {
                    let mut rollback_results = Vec::new();
                    // 逆序回滚
                    for &(_, done_step) in completed_steps.iter().rev() {
                        let rollback_req = DsqpRequest {
                            operation: Self::reverse_operation(&done_step.operation),
                            table: done_step.table.clone(),
                            // 回滚时用步骤执行时的 filters 定位已写入的数据
                            filters: done_step.filters.clone(),
                            data: serde_json::Value::Object(
                                done_step.data.clone().into_iter().collect(),
                            ),
                            ..Default::default()
                        };
                        let rollback_ok = self.execute(&rollback_req).is_ok();
                        rollback_results.push(json!({
                            "step": done_step.name,
                            "operation": done_step.operation,
                            "rollback_success": rollback_ok,
                        }));
                    }

                    let result = PipelineExecutor::failure(
                        step_results,
                        step.name.clone(),
                        error,
                        false,
                    );

                    let mut data = Self::pipeline_result_to_data(&result);
                    data.insert("rollback".into(), json!(rollback_results));
                    data.insert("abort_reason".into(), json!("step_failed_rollback_executed"));

                    return Ok(DsqpResponse {
                        status: "aborted".into(),
                        data: vec![data],
                        total: Some(1),
                        operation: "pipeline".into(),
                        table: req.table.clone(),
                        error: result.error.clone(),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                        ..Default::default()
                    });
                }

                // Continue 策略：跳过失败步骤继续执行
            }
        }

        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            status: "success".into(),
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            ..Default::default()
        })
    }

    /// 将 PipelineResult 转换为 HashMap
    pub(crate) fn pipeline_result_to_data(
        result: &crate::storage::pipeline::PipelineResult,
    ) -> HashMap<String, serde_json::Value> {
        let mut data = HashMap::new();
        data.insert(
            "pipeline_status".into(),
            json!(match result.status {
                PipelineStatus::Completed => "completed",
                PipelineStatus::Failed => "failed",
                PipelineStatus::PartiallyCompleted => "partially_completed",
            }),
        );
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("failed_step".into(), json!(result.failed_step));
        data.insert("error".into(), json!(result.error));
        data.insert(
            "error_handler_triggered".into(),
            json!(result.error_handler_triggered),
        );
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );
        data
    }
}
