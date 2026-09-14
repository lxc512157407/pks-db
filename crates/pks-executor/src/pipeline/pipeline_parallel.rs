//! Pipeline 并行执行模块
//!
//! 职责：
//! 1. 使用 rayon 线程池真正并行执行所有步骤（复用全局工作线程，避免每步骤创建 OS 线程）
//! 2. 并行模式下不支持跨步骤条件依赖（context 为空）
//! 3. 根据 ErrorPolicy 处理失败（FailFast 返回错误，Continue 容忍失败）

use super::super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpErrorCode, DsqpRequest, DsqpResponse};
use crate::storage::pipeline::{self as pipe, ErrorPolicy, PipelineExecutor, PipelineStepResult};
use rayon::prelude::*;
use serde_json::json;
use std::panic;
use tracing::error;

impl DsqpExecutor {
    /// 并行执行 Pipeline 步骤
    ///
    /// 使用 std::thread::scope 实现真正并行，
    /// 根据错误策略决定是否在出现失败时中止。
    pub(crate) fn execute_pipeline_parallel(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        let parallel_steps: Vec<_> = req
            .pipeline_steps_parallel
            .as_ref()
            .map(|m| m.values().cloned().collect::<Vec<_>>())
            .unwrap_or_default();

        // B21: Pipeline 步数上限（与串行模式对齐）
        const MAX_PIPELINE_STEPS: usize = 100;
        if parallel_steps.len() > MAX_PIPELINE_STEPS {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "pipeline parallel step count {} exceeds limit {}",
                    parallel_steps.len(),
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

        if let Some(step) = parallel_steps.iter().find(|step| step.when.is_some()) {
            return Ok(DsqpResponse {
                status: "error".into(),
                data: vec![],
                total: None,
                operation: "pipeline".into(),
                table: req.table.clone(),
                error: Some(format!(
                    "parallel pipeline step {} contains a when condition; parallel mode does not support cross-step condition context, use a serial pipeline instead",
                    step.name
                )),
                error_code: Some(DsqpErrorCode::InvalidRequest),
                retryable: Some(false),
                ..Default::default()
            });
        }

        // 并行执行所有步骤
        // BATCH10-🟠-3: 使用 rayon::par_iter 替代 std::thread::scope，
        // 复用 rayon 全局工作线程池，避免为每个 Pipeline 步骤创建独立 OS 线程。
        // catch_unwind 保留原语义：单步 panic 不炸毁整批，转为失败结果。
        // task-local 身份不随 rayon 工作线程传播（par_iter 跑在线程池，无当前
        // task 上下文），闭包内 current() 得 None → 匿名 → fail-closed 拒绝。
        // spawn 前捕获快照，每步闭包内显式重建 scope（与 execute_async 的
        // spawn_blocking 同款修复——并行 Pipeline 此前对已认证用户全部
        // PermissionDenied，pipeline_boundary_tests_round16 抓到）。
        let (principal, auth) = crate::auth::principal_context::capture();
        let results: Vec<PipelineStepResult> = parallel_steps
            .par_iter()
            .map(|step| {
                let step_name = step.name.clone();
                let principal = principal.clone();
                let auth = auth.clone();
                let execute_result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                    // rayon 工作线程无 task-local：scope_with_auth_sync 重建身份
                    crate::auth::principal_context::scope_with_auth_sync(principal, auth, || {
                    let operation = match Self::parse_operation(&step.operation) {
                        Ok(op) => op,
                        Err(e) => {
                            return PipelineStepResult {
                                name: step.name.clone(),
                                success: false,
                                skipped: false,
                                rows_affected: 0,
                                attempts: 0,
                                error: Some(e.to_string()),
                                output: vec![],
                            };
                        }
                    };
                    let step_req = DsqpRequest {
                        operation,
                        table: step.table.clone(),
                        data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                        filters: step.filters.clone(),
                        // ADR-039 meta 透传：外层意图声明继承到内层（整链单确认）
                        meta: req.meta.clone(),
                        ..Default::default()
                    };

                    let max_attempts = step.retry.as_ref().map(|r| r.max_attempts).unwrap_or(1);
                    // B11: 防御 max_attempts=0 导致的 panic，至少执行 1 次
                    let max_attempts = max_attempts.max(1);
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
                }));
                match execute_result {
                    Ok(r) => r,
                    Err(panic_payload) => {
                        let msg = if let Some(s) = panic_payload.downcast_ref::<&str>() {
                            s.to_string()
                        } else if let Some(s) = panic_payload.downcast_ref::<String>() {
                            s.clone()
                        } else {
                            "<unknown panic>".to_string()
                        };
                        error!(
                            step = %step_name,
                            error = %msg,
                            "parallel pipeline step thread panicked"
                        );
                        PipelineStepResult {
                            name: step_name,
                            success: false,
                            skipped: false,
                            rows_affected: 0,
                            attempts: 1,
                            error: Some(format!("thread panic: {}", msg)),
                            output: vec![],
                        }
                    }
                }
            })
            .collect();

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

            let result = PipelineExecutor::failure(step_results, failed_name, failed_error, false);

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

        // A38: Continue 模式下如有失败步骤，标记 partial_success 并携带失败详情
        let (status, error_message, error_code) = if has_failure {
            let (failed_names, failed_errors) = Self::extract_failures(&step_results);
            (
                "partial_success".into(),
                Some(format!(
                    "{} steps failed: {} — {}",
                    failed_names.len(),
                    failed_names.join(", "),
                    failed_errors.join("; ")
                )),
                Some(DsqpErrorCode::TransactionConflict),
            )
        } else {
            ("success".into(), None, None)
        };
        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            status,
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: error_message,
            error_code,
            ..Default::default()
        })
    }

    /// 从步骤结果中提取失败步骤的名称和错误信息
    fn extract_failures(step_results: &[PipelineStepResult]) -> (Vec<String>, Vec<String>) {
        let failed: Vec<_> = step_results
            .iter()
            .filter(|r| !r.success && !r.skipped)
            .collect();
        let names = failed.iter().map(|r| r.name.clone()).collect();
        let errors = failed.iter().filter_map(|r| r.error.clone()).collect();
        (names, errors)
    }
}
