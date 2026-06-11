/// Pipeline/Saga 模块 - 负责处理工作流编排和事务编排
///
/// 职责：
/// 1. Saga：跨表事务编排，失败时自动补偿
/// 2. Pipeline：工作流编排，支持条件路由、重试、错误处理
use super::DsqpExecutor;
use crate::error::{PksError, PksResult};
use crate::protocol::{DsqpErrorCode, DsqpOperation, DsqpRequest, DsqpResponse};
use crate::storage::pipeline::{
    self as pipe, ErrorPolicy, PipelineExecutor, PipelineStatus, PipelineStepResult,
};
use crate::storage::saga::{SagaExecutor, SagaStepResult};
use serde_json::json;
use std::collections::HashMap;

impl DsqpExecutor {
    /// 将操作字符串解析为 DsqpOperation
    pub(crate) fn parse_operation(op: &str) -> DsqpOperation {
        match op.to_lowercase().as_str() {
            "select" => DsqpOperation::Select,
            "insert" => DsqpOperation::Insert,
            "update" => DsqpOperation::Update,
            "delete" => DsqpOperation::Delete,
            "aggregate" => DsqpOperation::Aggregate,
            "vectorsearch" | "vector_search" => DsqpOperation::VectorSearch,
            "textsearch" | "text_search" => DsqpOperation::TextSearch,
            "hybridsearch" | "hybrid_search" => DsqpOperation::HybridSearch,
            "observe" => DsqpOperation::Observe,
            "actuate" => DsqpOperation::Actuate,
            "subscribe" => DsqpOperation::Subscribe,
            "remember" => DsqpOperation::Remember,
            "recall" => DsqpOperation::Recall,
            "saga" => DsqpOperation::Saga,
            "pipeline" => DsqpOperation::Pipeline,
            "call" => DsqpOperation::Call,
            "begin" => DsqpOperation::Begin,
            "commit" => DsqpOperation::Commit,
            "rollback" => DsqpOperation::Rollback,
            _ => DsqpOperation::Select,
        }
    }

    /// Saga 跨表事务编排（完整实现，含 SagaStepResult 结构化结果）
    pub fn execute_saga(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.steps.is_empty() {
            return Err(PksError::ValidationError("saga 步骤不能为空".into()));
        }

        let mut step_results = Vec::new();
        let mut completed_names: Vec<String> = Vec::new();

        for step in &req.steps {
            let step_req = DsqpRequest {
                operation: Self::parse_operation(&step.operation),
                table: step.table.clone(),
                data: serde_json::Value::Object(step.data.clone().into_iter().collect()),
                filters: step.filters.clone(),
                ..Default::default()
            };

            match self.execute(&step_req) {
                Ok(resp) => {
                    let rows_affected = resp.total.unwrap_or(0);
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: true,
                        rows_affected,
                        error: None,
                    });
                    completed_names.push(step.name.clone());
                }
                Err(e) => {
                    let error_msg = e.to_string();
                    step_results.push(SagaStepResult {
                        name: step.name.clone(),
                        success: false,
                        rows_affected: 0,
                        error: Some(error_msg.clone()),
                    });

                    // 失败：逆序执行补偿
                    let mut compensation_results = Vec::new();
                    for comp_name in completed_names.iter().rev() {
                        if let Some(comp) = req.compensations.get(comp_name) {
                            let comp_req = DsqpRequest {
                                operation: Self::parse_operation(&comp.operation),
                                table: comp.table.clone(),
                                data: serde_json::Value::Object(
                                    comp.data.clone().into_iter().collect(),
                                ),
                                filters: comp.filters.clone(),
                                ..Default::default()
                            };
                            match self.execute(&comp_req) {
                                Ok(_) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: true,
                                        rows_affected: 1,
                                        error: None,
                                    });
                                }
                                Err(comp_err) => {
                                    compensation_results.push(SagaStepResult {
                                        name: format!("compensate_{}", comp_name),
                                        success: false,
                                        rows_affected: 0,
                                        error: Some(comp_err.to_string()),
                                    });
                                }
                            }
                        }
                    }

                    let result = SagaExecutor::failure_with_compensation(
                        step_results,
                        step.name.clone(),
                        error_msg,
                        compensation_results,
                    );

                    let mut data = HashMap::new();
                    data.insert("saga_status".into(), json!("compensated"));
                    data.insert("total_steps".into(), json!(result.total_steps));
                    data.insert("completed_steps".into(), json!(result.completed_steps));
                    data.insert("failed_step".into(), json!(result.failed_step));
                    data.insert("error".into(), json!(result.error));
                    data.insert("compensated".into(), json!(result.compensated));
                    data.insert(
                        "step_results".into(),
                        serde_json::to_value(&result.step_results).unwrap_or(json!([])),
                    );

                    return Ok(DsqpResponse {
                        data: vec![data],
                        total: Some(1),
                        operation: "saga".into(),
                        table: req.table.clone(),
                        error: Some(result.error.clone().unwrap_or_default()),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
            }
        }

        // 全部成功
        let result = SagaExecutor::success(step_results);

        let mut data = HashMap::new();
        data.insert("saga_status".into(), json!("completed"));
        data.insert("total_steps".into(), json!(result.total_steps));
        data.insert("completed_steps".into(), json!(result.completed_steps));
        data.insert("compensated".into(), json!(false));
        data.insert(
            "step_results".into(),
            serde_json::to_value(&result.step_results).unwrap_or(json!([])),
        );

        Ok(DsqpResponse {
            data: vec![data],
            total: Some(1),
            operation: "saga".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// Pipeline 工作流编排（完整实现，含 ErrorPolicy/Retry/on_error）
    pub fn execute_pipeline(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
        if req.pipeline_steps.is_empty() && req.on_error.is_empty() {
            return Err(PksError::ValidationError("pipeline 步骤不能为空".into()));
        }

        let policy = req
            .error_policy
            .as_deref()
            .and_then(|p| serde_json::from_value::<pipe::ErrorPolicy>(json!(p)).ok())
            .unwrap_or(pipe::ErrorPolicy::FailFast);

        let mut step_results = Vec::new();
        let mut context: HashMap<String, serde_json::Value> = HashMap::new();

        for step in &req.pipeline_steps {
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
                        data: vec![Self::pipeline_result_to_data(&result)],
                        total: Some(1),
                        operation: "pipeline".into(),
                        table: req.table.clone(),
                        error: result.error.clone(),
                        error_code: Some(DsqpErrorCode::TransactionConflict),
                    });
                }
                // Continue 策略：跳过失败步骤继续执行
            }
        }

        let result = PipelineExecutor::success(step_results);
        Ok(DsqpResponse {
            data: vec![Self::pipeline_result_to_data(&result)],
            total: Some(1),
            operation: "pipeline".into(),
            table: req.table.clone(),
            error: None,
            error_code: None,
        })
    }

    /// 将 PipelineResult 转换为 HashMap
    fn pipeline_result_to_data(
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
