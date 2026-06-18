//! Pipeline 串行执行模块
//!
//! 职责：
//! 1. 按顺序逐步执行 Pipeline 步骤
//! 2. 支持条件路由（when）、重试（retry）、错误处理（on_error）
//! 3. 支持三种错误策略：FailFast、Abort（逆序回滚）、Continue
//! 4. 维护执行上下文 context，支持跨步骤条件依赖

use super::super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse, DsqpWarning};
use crate::storage::pipeline::{self as pipe, ErrorPolicy, PipelineExecutor, PipelineStepResult};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 串行执行 Pipeline 步骤
    ///
    /// 按顺序执行每个步骤，维护上下文 context 以支持条件路由，
    /// 根据 ErrorPolicy 在失败时决定中止/回滚/继续。
    pub(crate) fn execute_pipeline_serial(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let all_steps = req.pipeline_steps.clone();

        // B21: Pipeline 步数上限（与 Saga 的 MAX_BATCH_STEPS 对齐）
        const MAX_PIPELINE_STEPS: usize = 100;
        if all_steps.len() > MAX_PIPELINE_STEPS {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "Pipeline 步数 {} 超过上限 {}",
                    all_steps.len(),
                    MAX_PIPELINE_STEPS
                )),
                error_code: Some(DsqpErrorCode::BatchLimitExceeded),
                retryable: Some(false),
                ..Default::default()
            });
        }

        let policy = req
            .error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast);

        let mut step_results = Vec::new();
        let mut context: HashMap<String, serde_json::Value> = HashMap::new();
        // 追踪已成功执行的步骤（用于 Abort 回滚）
        let mut completed_steps: Vec<(usize, &pipe::PipelineStep)> = Vec::new();
        // H10 修复：捕获每个成功步骤的响应，用于精确回滚（INSERT 需要知道生成的 key）
        let mut step_responses: Vec<Vec<HashMap<String, serde_json::Value>>> = Vec::new();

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
                operation: Self::parse_operation(&step.operation)?,
                table: step.table.clone(),
                data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            // 执行（含重试）
            let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
            // B11: 防御 max_attempts=0 导致的死循环/空执行
            let max_attempts = max_attempts.max(1);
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
                        step_responses.push(resp.data.clone()); // H10: 捕获响应用于回滚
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
                            operation: Self::parse_operation(&error_step.operation)?,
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
                    for (i, &(_, done_step)) in completed_steps.iter().rev().enumerate() {
                        let rev_idx = completed_steps.len() - 1 - i;
                        let resp_data = step_responses.get(rev_idx);

                        // H10 修复：对于 INSERT 操作，使用响应中生成的 key 精确定位回滚目标
                        let mut rollback_filters = done_step.filters.clone();
                        if done_step.operation.eq_ignore_ascii_case("insert") {
                            if let Some(data) = resp_data {
                                // 从响应中提取 id 字段作为精确过滤条件
                                let keys: Vec<serde_json::Value> = data.iter()
                                    .filter_map(|row| row.get("id").cloned())
                                    .collect();
                                if !keys.is_empty() {
                                    rollback_filters.insert(
                                        "id".into(),
                                        serde_json::json!({"$in": keys}),
                                    );
                                }
                            }
                        }

                        let rollback_req = DsqpRequest {
                            operation: Self::reverse_operation(&done_step.operation),
                            table: done_step.table.clone(),
                            filters: rollback_filters,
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

                    let result =
                        PipelineExecutor::failure(step_results, step.name.clone(), error, false);

                    let mut data = Self::pipeline_result_to_data(&result);
                    data.insert("rollback".into(), json!(rollback_results));
                    data.insert(
                        "abort_reason".into(),
                        json!("step_failed_rollback_executed"),
                    );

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

        // A38: Continue 模式下收集失败步骤，生成 warning（避免错误信息被静默丢弃）
        let failed_steps: Vec<&PipelineStepResult> = step_results
            .iter()
            .filter(|r| !r.success && !r.skipped)
            .collect();
        let warnings: Vec<DsqpWarning> =
            if policy == ErrorPolicy::Continue && !failed_steps.is_empty() {
                failed_steps
                    .iter()
                    .map(|r| DsqpWarning {
                        code: "PIPELINE_STEP_FAILED".into(),
                        message: format!(
                            "步骤 '{}' 失败（Continue 策略已跳过）: {}",
                            r.name,
                            r.error.as_deref().unwrap_or("未知错误")
                        ),
                        fields: Some(vec![r.name.clone()]),
                    })
                    .collect()
            } else {
                Vec::new()
            };

        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            status: if warnings.is_empty() {
                "success".into()
            } else {
                "partial_success".into()
            },
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
            warnings,
            ..Default::default()
        })
    }
}
